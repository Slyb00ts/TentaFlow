// =============================================================================
// File: tests/process_three_node_bus_failover.rs
// Purpose: TentaBus M2 process-level chaos gate (SUM/tentabus/PLAN-M2.md
//          §1g / PLAN.md §5.2 P6-P9): 3 real OS processes, real iroh mesh +
//          pairing, real `BusService` + `ReplicationManager` over the real
//          ALPN_BUS wire protocol. `child.kill()` (SIGKILL) the leader mid
//          workload, measure P8 (last ACK before kill -> first ACK from the
//          promoted leader), assert zero loss of acked records at
//          `acks=quorum`, restart the killed node and byte-for-byte compare
//          logs up to min(hw) across all three nodes. A Z12 variant proves a
//          `node_environment = Test` node never joins the ISR of a Prod
//          topic and its accept is rejected on the real ALPN.
//
// Pattern: mirrors `tests/process_four_node_sync.rs` (parent spawns this same
// test binary as child processes, each with its own TENTAFLOW_HOME/db/
// ledger, real `IrohMeshManager` + `sync::runtime::init`, stdin-driven
// commands) with TentaBus-specific plumbing added on top:
//   - `bus::init` + `bus::replication::init` per child, mirroring
//     `tentaflow/src/main.rs`'s wiring order (mesh first, then bus, then
//     replication once the mesh manager and BusService both exist).
//   - A background "auto sync" task per child (push-if-pending, falling back
//     to a repair pull, every 150 ms, for every trusted peer, plus an inbox
//     drain every 150 ms) standing in for the real app's periodic outbox
//     drain (`mesh/pipeline.rs`'s on-connect push + retry loop) that this
//     lightweight harness does not otherwise run. Needed so leader election
//     itself (K-M2-3's LeoQuery + ledger-backed proposal +
//     `admitted_by_majority`, `election.rs`'s `MAJORITY_AWAIT_TIMEOUT` =
//     1.5 s) can complete autonomously after a `child.kill()` whose timing
//     the parent does not otherwise synchronize with.
//
// KNOWN GAP FOUND WHILE WRITING THIS TEST (documented in M2-WYNIKI.md):
// `BusService::create_topic`'s automatic replica-placement bootstrap
// (`bus/mod.rs`, the `if let Some(coordinator) = &coordinator { ... }`
// block right after `topics::create_topic`) can never fire on a genuinely
// fresh org/topic against the REAL `ReplicationManager`: it calls
// `coordinator.snapshot(org, None)` and looks for a node with `is_local:
// true` in the result, but `ReplicationManager::snapshot` derives its
// entire `nodes` list from partitions ALREADY in `self.registry` - which
// is itself only ever populated by `apply_assignment`, i.e. by an
// assignment this exact code path is supposed to be the one proposing.
// Empty registry -> empty snapshot -> `local_node_id` is never found ->
// `placement` stays `None` -> no assignment is ever proposed, regardless
// of whether `replication_factor` was explicit or auto-computed. This
// test therefore proposes the initial `PartitionAssignment` directly
// through `bus::replication::assignment::SqliteLedgerAssignmentStore`
// (real ledger capture, real materializer, real assignment-poll loop -
// everything DOWNSTREAM of `create_topic`'s broken bootstrap step is
// exercised for real) via the `ASSIGN` command below. This test also calls
// `CREATE_TOPIC` on all three nodes individually, which since 30.08 is
// belt-and-braces rather than the only way the row can exist: `create_topic`
// now mints a real `core.bus_topic` ledger op (`repository.rs`'s
// `CoreSyncResourceKind::BusTopic` capture, added under agent G2's extended
// wave-3 mandate - the receiving side `apply_bus_topic` had been wired and
// dead for two waves), so one node's topic row does reach the others. Two
// consequences, both measured in this file's runs and NEITHER fixed here:
//   * the "a replica has no local topic row" story behind an `isr=1` refusal
//     is now closed from the topic side, and
//   * a `test`-environment node that `CREATE_TOPIC`s the same topic name
//     makes the `prod` leader refuse its own publish with `TF3BUS ERR topic
//     environment test does not match node environment prod; fail-closed per
//     PLAN §4.4 (Z12)` (measured 30.08 18:47) - the fence working exactly as
//     designed against a harness that assumed topic rows never cross. The
//     Z12 scenario needs rethinking (create the topic on the same-environment
//     pair only, then assert the fenced node stays empty) and that belongs to
//     the wave owning the new capture, not to this file.
//
// DEFECTS FOUND WHILE RUNNING THIS TEST (statuses as of the 30.08 wave-3 close):
//
// (1) FIXED, by agent G2: `ReplicationManager::accept_stream` consumed the
// stream's ONE `ReplHello` frame itself, then handed the stream to
// `FollowerRunnerFactory::spawn` -> `follower::run_follower_stream`, which
// tried to read Hello AGAIN - so the follower never sent a `ReplAck` and
// every `acks=quorum` publish timed out with `acked=1, required=2`. The fix
// threads the already-read Hello through
// (`FollowerRunnerFactory::spawn(.., hello: ReplHello, ..)` /
// `run_follower_stream_with_hello`). VERIFIED FIXED by this test: after it
// landed, the followers do complete the handshake, reach
// `PartitionRole::Follower`, and appear in the leader's LIVE ISR.
//
// (2) WAS the wave's central blocker; FIXED by agent G2 on 30.08 (~17:26).
// `PartitionLeader::recompute_hw` sets hw = nth_largest(isr_leos, required)
// and `GlueLeaderFactory::spawn` puts the leader's own partition under
// `HwTracking::Manual`, while `leader::feed()` used to read batches through
// `fetch_raw_from_offset`, which bounds reads at `high_watermark`
// (`tentaflow-bus/src/partition.rs`). Followers start at leo 0, so
// required=2 of RF=3 gave hw=0, so the feed sent nothing, so the followers
// never advanced off leo 0, so hw stayed 0: a circular wait, reproducible
// with no iroh at all (`benches/bus_replication.rs` P6 and agent G2's
// `tests/bus_replication_three_node.rs` both hit it over an in-process
// duplex transport, so it was never a transport or harness artifact).
// `acks=leader` masked it completely (required=1 is satisfied by the leader's
// own leo, so hw == leo and the feed runs) - that is why the pre-existing
// green replication tests never caught it. `feed()` now reads through
// `PartitionReader::fetch_raw_to_end_of_log`, whose bound is
// `log_end_offset`, with an engine regression named
// `fetch_raw_to_end_of_log_feeds_what_the_high_watermark_bound_hides`.
// VERIFIED FIXED by this file: the chaos run at 18:15 reported
// `chaos: 6000 records acked before kill` - the first `acks=quorum` traffic
// this three-process harness has ever ACKed.
//
// (3) CLOSED by `1e99dcea1` (06.09.2026) - this was a test-harness defect,
// not a replication defect: the child served stdin SERIALLY at the 30 s
// production `publish_ack_timeout`, so one publish blocking on a quorum
// that never (yet) formed wedged the whole child for up to 30 s - it
// stopped answering ROLE/ISR/every later PUBLISH_BATCH - while the parent's
// 700 ms probe budget gave up long before that and left the reply sitting
// in the pipe, blocking the parent's next write once the child's stdin
// filled. That looked exactly like "neither survivor promotes", below, but
// was the harness discarding real (slow) replies, not a stuck election.
// With `publish_ack_timeout` lowered to 1,5 s (still comfortably above a
// healthy quorum's real ack latency) and the parent's probe budget raised
// above it (2 s), the SAME tree measures a real P8 of 3,59-6,21 s against
// the PLAN <=8 s gate, zero-loss check passing - this chaos test now
// produces a valid, passing P8 number when run explicitly (`--ignored`).
// The investigation below is kept as a historical record of what the
// wedged-harness symptom looked like; none of it should be read as a live
// defect in `src/bus/replication/**` unless reproduced again under the
// fixed harness.
//
// (3) [historical, see correction above] After `child.kill()` (SIGKILL) of
// the leader, NEITHER survivor became a working leader within 20 s
// (measured 30.08 18:15:54 -> 18:16:14).
// The 20 s split into two distinct phases, and only the first one is the
// "detection is slow" story this paragraph used to tell:
//   * 16:15:54,30 -> ~16:15:57 both followers answer `not the leader for this
//     partition (leader_node_id=Some(<killed id>), leader_epoch=1)` and keep
//     dialing the dead node.
//   * From 16:15:58,230 (node c) and 16:15:58,385 (node b) the refusals carry
//     `leader_epoch=2` - and the id each names is the OTHER survivor (c says
//     `b1261a46…` = b, b says `c385b83f…` = c). Those are the two children's
//     own `local iroh identity` ids from this run, so both nodes DID
//     self-elect at the same epoch, both rows reached the other node, and
//     each node then treats the peer's row as the authoritative one. Neither
//     ever publishes, because neither believes it is the leader.
//   * That state is stable: 104 further refusals from b and 105 from c until
//     the window closes at 16:16:14, no progress, no lease/election line at
//     INFO or WARN from either child (only QUIC path noise).
// So the detection budget is NOT the gate - ~3,9 s (c) / ~4,1 s (b) from kill
// to an epoch-2 view fits inside the 3 s lease + 0,5 s `check_leases` poll
// (`follower.rs`, `init.rs`, and `glue.rs` now flips `lease_expired` on a
// transport-error stream exit too). What is missing is conflict resolution
// between two same-epoch assignments: there is no tie-break and no
// reconciliation that would let either node conclude it holds the only valid
// claim. Promotion after a GRACEFUL leader stop is green in
// `tests/bus_replication_three_node.rs`; a peer that dies without closing its
// connection is precisely the case where both sides race to fill the vacuum.
// One wrinkle for whoever owns this, because it changes which file to open:
// `core_materializer::apply_bus_partition_assignment` ALREADY has a
// same-epoch tie-break (`core_materializer.rs:2805-2813`): admit only if
// `incoming.leader_epoch > stored` or (`==` and
// `incoming.leader_node_id < stored_leader`). Under that rule node b
// (`b1261a46…`) must REJECT c's same-epoch row (`c385b83f…`, higher) and keep
// itself as leader; the run shows the opposite on both nodes. So either the
// rule postdates this binary (mtimes cannot settle it - the file moved at
// 18:45:30 and 18:50:49, after the 18:12 build), or a self-election writes
// its own assignment through a path that does not go through that admission
// gate. "No tie-break exists" and "the tie-break is bypassed" are different
// fixes; this harness cannot tell them apart and deliberately does not guess.
// Reported rather than fixed: `src/bus/replication/**` (incl. `election.rs`)
// and `src/sync/**` are not this file's grant.
//
// [historical] P8 consequence noted at the time: the harness could not be
// blamed for the missing number, since `first_ack_at` never fired because
// there was no leader to ACK. That framing turned out to be the bug itself
// - `1e99dcea1` (see the correction above) found the wedged-harness cause,
// and the fixed harness now produces a passing P8 number on the first try.
//
// Second reproduction (run started 19:19 local, kill at 17:19:50,403Z, exe built
// 19:15:09) with the 60 s window shows the same stable epoch-2 draw for ~43 s and
// then a SECOND failure
// mode the 20 s window could not see: at 17:20:41 node b answers PUBLISH_BATCH as
// a leader (`not enough in-sync replicas: isr=1, required=2`), and node c answers
// its own probe as a leader too, 30,03 s after that probe, with `timed out
// waiting for replica acks: acked=1, required=2` - its full
// `DEFAULT_PUBLISH_ACK_TIMEOUT`. So promotion is not exclusive here either: both
// survivors reach Leader and neither can form an ISR, while both sit in a
// symmetric `leader follower-stream ended, reconnecting` loop whose Hello the
// peer refuses with `NotAReplica` - each dials the other as leader while
// rejecting the other's dial as a follower. [historical] At the time this was
// read as: a same-epoch tie-break alone cannot produce a P8 pass, because the
// node it promotes still has to (re)form the ISR, and the `NotAReplica`
// refusal is where that dies. `1e99dcea1`'s fix (see the correction at the
// top of this block) makes phase 4 wait for the survivors' live ISR to
// reform BEFORE producing through the new leader - exactly the gap this
// paragraph describes - and the chaos test now passes end to end, so this
// symmetric-refusal window is no longer reachable from a normal run.
//
// Timing provenance for any future P8 number from this file: until 30.08 19:45
// the parent-side probe consulted its deadline only BETWEEN blocking `read_line`
// calls, so a child that answered late stalled the loop (8,18 s on a 700 ms
// publish budget in the run above) and the late reply was then consumed as the
// answer to the NEXT command - the 17:20:33 -> 17:21:03 pair is that exact
// desync. `next_line` now waits on a channel with `recv_timeout`, `try_command`
// discards exactly one stale reply, and the `/bin/sh` tests below pin both
// behaviours plus EOF and the READY banner. Failover timings from before 19:45
// are suspect in this specific way and were never banked as measurements.
//
// A SETUP RACE this file used to lose, and which reads exactly like a
// replication defect: `ROLE` reports LOCAL intent (this node's registry
// entry), which converges strictly BEFORE the leader's live ISR does. An
// independent run of this file on 30.08 measured all three roles converged
// at 16:05:04.221156 and the publish issued 0.5 ms later was refused with
// `not enough in-sync replicas: isr=1, required=2` - the replicas had the
// assignment, the leader had not yet gotten a Hello accepted by them.
// `preflight`'s `NotEnoughReplicas` gate reads the LIVE set, so
// `assign_and_wait` now waits for `wait_live_isr` (the leader's
// `snapshot(...).isr`, live only when asked of the leader) in addition to
// the per-node roles, and the Z12 test waits for the healthy pair the same
// way.
//
// Every command/plumbing choice in this file (self-materializing `ASSIGN`
// instead of racing `apply_assignment`, the `sync_nodes`/`sync_policies`/
// environment-stamp seeding in `TRUST`/`CONNECT`, the ALPN_BUS contact-hint
// fix in `CONNECT`) was verified correct up to and including both followers
// reaching `PartitionRole::Follower` and joining the live ISR.
// =============================================================================

use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use sha2::{Digest, Sha256};

use tentaflow_core::bus::replication::assignment::{
    PartitionAssignment, SqliteLedgerAssignmentStore,
};
use tentaflow_core::bus::replication::init::{init as replication_init, ReplicationInitConfig};
use tentaflow_core::bus::topics::{AckGuarantee, Acks, DurabilityClass, TopicOptions};
use tentaflow_core::bus::{
    self, BusAction, BusCallContext, BusInitConfig, BusServiceError, PublishBatch, PublishRecord,
};
use tentaflow_core::mesh::iroh_manager::{IrohMeshConfig, IrohMeshEvent, IrohMeshManager};
use tentaflow_core::mesh::security::MeshSecurity;
use tentaflow_protocol::environment::NodeEnvironment;

// "org-default": the seeded default org present in every fresh DB
// (`db::migrations`'s org-default seed step). A freshly-invented org id
// hits a foreign-key failure on `sync_policies.org_id` (no matching
// `organizations` row) - matching `tests/process_four_node_sync.rs`'s own
// choice of `"org-default"` for every `CoreWriteCapture`/`upsert_sync_policy`
// call in that file.
const ORG_ID: &str = "org-default";
const TOPIC: &str = "chaos.orders";
const PARTITION: u32 = 0;
const RECORD_BYTES: usize = 1024;
/// The term the harness's `ASSIGN` claims - see the child's `ASSIGN` arm
/// for why it must outrank the epoch-1 create-time placements.
const ASSIGN_EPOCH: u32 = 2;

/// Matches the tracing subscriber's own timestamp format (RFC3339 UTC) so
/// parent-side command logs can be correlated by eye against child-side
/// `tracing` output in `--nocapture` runs.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

// ===== Allow-all authorizer (identical shape to `tests/bus_demo_seed.rs`'s
// harness authorizer - RBAC is out of scope for a replication chaos test) ===

struct AllowAllAuthorizer;

impl bus::BusAuthorizer for AllowAllAuthorizer {
    fn authorize(
        &self,
        _ctx: &BusCallContext,
        _action: BusAction,
        _topic: &str,
    ) -> Result<(), BusServiceError> {
        Ok(())
    }

    fn authorize_group(
        &self,
        _ctx: &BusCallContext,
        _action: BusAction,
        _topic: &str,
        _group: &str,
    ) -> Result<(), BusServiceError> {
        Ok(())
    }

    fn generation(&self) -> u64 {
        0
    }
}

// =============================================================================
// Parent side
// =============================================================================

struct ChildNode {
    child: Child,
    stdin: ChildStdin,
    /// One line per child stdout line, fed by the pump thread started in
    /// `from_child`. Deliberately NOT a `BufReader<ChildStdout>` field: a
    /// blocking `read_line` cannot honour a deadline, and the P8 probe loop
    /// needs it to (see `try_command`).
    lines: Receiver<String>,
    /// Set when a command timed out while the child was still working. The
    /// protocol reply that eventually arrives belongs to THAT command, not to
    /// the next one, so `try_command` discards exactly one such line.
    stale_reply_pending: bool,
    stderr_lines: Arc<Mutex<Vec<String>>>,
    /// Every write the child's boot writer reported acknowledged, with when
    /// this process heard of it. Held here, in the parent, and fed by the
    /// pump thread: the register outlives a child killed right after an ack,
    /// as the HL7 sender that got the ACK does.
    acked: AckRegister,
    node_id: String,
    public_key: String,
    addr: SocketAddr,
    name: String,
}

/// The parent's register of acknowledged writes: payload and when the ack
/// reached the parent.
type AckRegister = Arc<Mutex<Vec<(String, Instant)>>>;

/// The prefix of the line a child's boot writer prints for each write the
/// engine acknowledged (`run_boot_writer`).
const ACKED_LINE: &str = "TF3BUS ACKED ";

impl ChildNode {
    fn from_child(mut child: Child, name: &str) -> Self {
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let stderr = child.stderr.take().expect("child stderr");
        let (tx, lines) = std::sync::mpsc::channel::<String>();
        let acked: AckRegister = Arc::new(Mutex::new(Vec::new()));
        {
            let acked = Arc::clone(&acked);
            std::thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(payload) = line.strip_prefix(ACKED_LINE) {
                        acked
                            .lock()
                            .unwrap()
                            .push((payload.trim().to_string(), Instant::now()));
                        continue;
                    }
                    if tx.send(line).is_err() {
                        continue;
                    }
                }
            });
        }
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));
        {
            let buf = Arc::clone(&stderr_lines);
            let tag = name.to_string();
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    eprintln!("TF3BUS[{tag}] {line}");
                    buf.lock().unwrap().push(line);
                }
            });
        }
        Self {
            child,
            stdin,
            lines,
            stale_reply_pending: false,
            stderr_lines,
            acked,
            node_id: String::new(),
            public_key: String::new(),
            addr: "127.0.0.1:0".parse().expect("addr"),
            name: name.to_string(),
        }
    }

    fn spawn(name: &str, home: PathBuf) -> Self {
        Self::spawn_with_env(name, home, &[])
    }

    fn spawn_with_env(name: &str, home: PathBuf, extra_env: &[(&str, &str)]) -> Self {
        let exe = std::env::current_exe().expect("current test exe");
        let mut cmd = Command::new(exe);
        cmd.arg("--exact")
            .arg("process_three_node_bus_child")
            .arg("--nocapture")
            .env("TENTAFLOW_BUS_CHAOS_CHILD", "1")
            .env("TENTAFLOW_BUS_CHAOS_HOME", &home)
            .env("TENTAFLOW_BUS_CHAOS_NAME", name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("spawn child node");
        let mut node = Self::from_child(child, name);
        let ready = node.read_prefixed_line("READY", Duration::from_secs(20));
        let parts = ready.split_whitespace().collect::<Vec<_>>();
        assert_eq!(
            parts.len(),
            5,
            "READY line must include node_id public_key addr, got: {ready}"
        );
        node.node_id = parts[2].to_string();
        node.public_key = parts[3].to_string();
        node.addr = parts[4].parse().expect("ready addr");
        node
    }

    fn command(&mut self, command: &str) -> String {
        self.command_timeout(command, Duration::from_secs(30))
    }

    fn command_timeout(&mut self, command: &str, timeout: Duration) -> String {
        match self.try_command(command, timeout) {
            Ok(line) => line,
            Err(e) => panic!("child command failed: {command}: {e}"),
        }
    }

    /// Outcome of waiting for the next line from the child's stdout.
    fn next_line(&self, deadline: Instant) -> Result<String, LineWait> {
        let remaining = match deadline.checked_duration_since(Instant::now()) {
            Some(r) if !r.is_zero() => r,
            _ => return Err(LineWait::Deadline),
        };
        match self.lines.recv_timeout(remaining) {
            Ok(line) => Ok(line),
            Err(RecvTimeoutError::Timeout) => Err(LineWait::Deadline),
            Err(RecvTimeoutError::Disconnected) => Err(LineWait::Eof),
        }
    }

    fn is_protocol_reply(line: &str) -> bool {
        line.starts_with("TF3BUS OK") || line.starts_with("TF3BUS ERR")
    }

    fn try_command(&mut self, command: &str, timeout: Duration) -> Result<String, String> {
        eprintln!(
            "TF3BUS {} parent -> {}: {command}",
            now_rfc3339(),
            self.name
        );
        writeln!(self.stdin, "{command}").map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + timeout;
        loop {
            let line = match self.next_line(deadline) {
                Ok(line) => line,
                Err(LineWait::Deadline) => {
                    self.stale_reply_pending = true;
                    return Err(format!("timeout waiting for response to {command}"));
                }
                Err(LineWait::Eof) => {
                    return Err(format!("child exited during command: {command}"))
                }
            };
            let trimmed = line.trim();
            if self.stale_reply_pending && Self::is_protocol_reply(trimmed) {
                self.stale_reply_pending = false;
                eprintln!(
                    "TF3BUS {} parent ~~ {}: {trimmed} (late reply to an already-timed-out command, discarded)",
                    now_rfc3339(),
                    self.name
                );
                continue;
            }
            if trimmed.starts_with("TF3BUS OK") {
                eprintln!(
                    "TF3BUS {} parent <- {}: {trimmed}",
                    now_rfc3339(),
                    self.name
                );
                return Ok(trimmed.to_string());
            }
            if trimmed.starts_with("TF3BUS ERR") {
                eprintln!(
                    "TF3BUS {} parent <- {}: {trimmed}",
                    now_rfc3339(),
                    self.name
                );
                return Err(trimmed.to_string());
            }
        }
    }

    fn read_prefixed_line(&mut self, prefix: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        let needle = format!("TF3BUS {prefix}");
        loop {
            let line = match self.next_line(deadline) {
                Ok(line) => line,
                Err(LineWait::Deadline) => panic!("timeout waiting for {prefix}"),
                Err(LineWait::Eof) => panic!("child exited before {prefix}"),
            };
            let trimmed = line.trim();
            if trimmed.starts_with(&needle) {
                return trimmed.to_string();
            }
        }
    }

    /// Whether the node dropped a mesh session it found dead on the arrival of
    /// a bus connection (the restart recovery): where nothing restarted it
    /// must not have.
    fn dropped_a_dead_session(&self) -> bool {
        self.stderr_contains("z martwej sesji mesh")
    }

    fn stderr_contains(&self, needle: &str) -> bool {
        self.stderr_lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains(needle))
    }

    /// SIGKILL - the whole point of this test (`Drop`ping a `BusService`
    /// cannot exercise `kill -9` semantics; see this file's module doc for
    /// why this test cannot be in-process).
    fn kill(&mut self) {
        self.child.kill().expect("SIGKILL leader");
        let _ = self.child.wait();
    }
}

/// Why a wait for the next child line ended. Kept separate from the command
/// result so both readers can share one timeout implementation.
enum LineWait {
    Deadline,
    Eof,
}

impl Drop for ChildNode {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "STOP");
        let _ = self.stdin.flush();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------
// Harness self-checks: the parent-side probe enforces its own deadline.
//
// These are not part of the three-node scenario. They exist because the probe
// loop used to check `Instant::now() > deadline` only *between* two blocking
// `read_line` calls, so a child that took 8,18 s to answer a 700 ms budget
// stalled the P8 test far past its window and made the measured failover time
// untrustworthy (M2-WYNIKI.md, "Defekt sondy"). A deadline is only real if it
// can interrupt the read, so `next_line` waits on a channel with a timeout and
// the tests below pin both that and the discard of the late reply.
// ---------------------------------------------------------------------------

fn connect_nodes(a: &mut ChildNode, b: &mut ChildNode) {
    a.command(&format!("TRUST {} {}", b.node_id, b.public_key));
    b.command(&format!("TRUST {} {}", a.node_id, a.public_key));
    a.command(&format!(
        "CONNECT {} {} {}",
        b.node_id, b.public_key, b.addr
    ));
    b.command(&format!(
        "CONNECT {} {} {}",
        a.node_id, a.public_key, a.addr
    ));
    // `sync::runtime::target_environment_allowed` (ROADMAP Z12 P2-2) fails
    // CLOSED - never a same-environment match - when a trusted peer's
    // environment is unstamped, so EVERY ledger op (including `core.
    // bus_partition_assignment`) silently never queues an outbox target for
    // a peer with no `trusted_nodes.environment` row, regardless of the
    // `sync_policies`/`sync_nodes` setup above being otherwise correct
    // (found the hard way - no warning surfaces anywhere above `debug!`).
    // Production stamps this at real PIN-pairing confirm time
    // (`MeshSecurity::confirm_pairing`); this harness pairs via `TRUST`/
    // `CONNECT` instead, so both directions are stamped `prod` (this
    // harness's default `NodeEnvironment`) here - the Z12 test overrides
    // this for its env-mismatched node afterward.
    a.command(&format!("SET_PEER_ENV {} prod", b.node_id));
    b.command(&format!("SET_PEER_ENV {} prod", a.node_id));
}

fn create_topic_on(node: &mut ChildNode, acks: &str, durability: &str) {
    node.command(&format!(
        "CREATE_TOPIC {ORG_ID} {TOPIC} 1 3 {acks} {durability}"
    ));
}

/// `TOPIC_STATE`'s incarnation of the topic row `node` holds, `None`
/// without a row.
fn topic_row_generation(node: &mut ChildNode) -> Option<u64> {
    let line = node.command(&format!("TOPIC_STATE {ORG_ID} {TOPIC}"));
    // "TF3BUS OK TOPIC_STATE <row 0/1> <assignment rows> <generation>"
    let parts: Vec<&str> = line.split_whitespace().collect();
    (parts.get(3) == Some(&"1")).then(|| parts.get(5).and_then(|g| g.parse().ok()))?
}

/// Creates the topic ONCE, on `creator`, and waits until every node in
/// `others` holds the same row. A topic is one incarnation replicated to
/// its replicas; creating it on every node instead made one incarnation
/// per node, which the ledger then resolves to whichever create sorts last
/// - dropping every placement proposed for the others.
fn create_topic_everywhere(creator: &mut ChildNode, others: &mut [&mut ChildNode]) {
    create_topic_on(creator, "quorum", "standard");
    let generation = topic_row_generation(creator).expect("creator holds its own topic row");
    let deadline = Instant::now() + Duration::from_secs(30);
    for node in others.iter_mut() {
        loop {
            let seen = topic_row_generation(node);
            if seen == Some(generation) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{}: the topic row never arrived (holds {seen:?}, creator {generation})",
                node.name
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn role_of(node: &mut ChildNode) -> String {
    node.command(&format!("ROLE {ORG_ID} {TOPIC} {PARTITION}"))
}

/// Whether `node` has a role in the harness partition and its log a term.
fn holds_a_term(node: &mut ChildNode) -> bool {
    role_of(node).contains("epoch: ")
        && !node
            .command(&format!("LOG_EPOCH {ORG_ID} {TOPIC} {PARTITION}"))
            .ends_with("LOG_EPOCH 0")
}

/// The live in-sync replica set for the harness partition, read from `node`
/// (only the leader's answer is a convergence signal - a non-leader reports
/// the last materialized `assignment.isr`, not what the leader currently
/// holds).
fn live_isr(node: &mut ChildNode) -> Vec<String> {
    let line = node.command(&format!("ISR {ORG_ID} {TOPIC} {PARTITION}"));
    // "TF3BUS OK ISR <count> [<member>,<member>…]" - same fixed-index shape as
    // the other child replies in this file.
    let parts: Vec<&str> = line.split_whitespace().collect();
    let count: usize = parts.get(3).and_then(|s| s.parse().ok()).unwrap_or(0);
    match parts.get(4) {
        Some(members) if count > 0 => members.split(',').map(|s| s.to_string()).collect(),
        _ => Vec::new(),
    }
}

/// Blocks until the leader's live ISR covers every id in `want` AND the
/// leader would admit a quorum publish, or the timeout is spent.
///
/// The ISR alone is not that gate. While a same-node epoch bump swaps the
/// leader handle, the entry already reads `Leader` at the new epoch but has
/// no handle yet: `ISR` falls back to the assignment's static set (every
/// replica), while `preflight` refuses publishes as `NotLeader { None, epoch
/// }` - measured: the smoke test's first publish refused exactly so, with
/// the roles and the ISR both converged, when the whole file ran at once.
/// The swap is bounded (the old handle's `stop()` plus one spawn), so
/// waiting it out is the harness's job, not a replication defect.
fn wait_live_isr(node: &mut ChildNode, want: &[String], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let isr = live_isr(node);
        let admits = if want.iter().all(|n| isr.contains(n)) {
            let line = node.command(&format!("PREFLIGHT {ORG_ID} {TOPIC} {PARTITION}"));
            if line.ends_with("PREFLIGHT OK") {
                return;
            }
            line
        } else {
            String::new()
        };
        assert!(
            Instant::now() < deadline,
            "live ISR never covered {want:?} with a publish-ready leader \
             (last seen {isr:?}, {admits}) within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn hash_log(node: &mut ChildNode, upto_offset: u64) -> (String, u64) {
    let line = node.command(&format!(
        "HASH_LOG {ORG_ID} {TOPIC} {PARTITION} {upto_offset}"
    ));
    // "TF3BUS OK HASH_LOG <sha256hex> <count>"
    let parts: Vec<&str> = line.split_whitespace().collect();
    (parts[3].to_string(), parts[4].parse().expect("count"))
}

fn partition_stats(node: &mut ChildNode) -> (u64, u64, u64) {
    // `ChildNode::command` hands back the WHOLE reply line, so the token
    // layout is "TF3BUS OK STATS <earliest> <hw> <leo>" - index 3 is the
    // first field, same convention as `publish_batch` and `hash_log`. This
    // helper only runs after a publish succeeds, which is why the offset
    // stayed hidden while every wave of this file died at the publish step:
    // parsed at index 2 it hands back "STATS" and panics in `parse`.
    let line = node.command(&format!("STATS {ORG_ID} {TOPIC} {PARTITION}"));
    let parts: Vec<&str> = line.split_whitespace().collect();
    (
        parts[3].parse().expect("earliest"),
        parts[4].parse().expect("hw"),
        parts[5].parse().expect("leo"),
    )
}

/// Proposes the initial `PartitionAssignment` through the real ledger (see
/// the module doc's "KNOWN GAP" section for why this cannot go through
/// `create_topic` itself), then waits until every node in `replicas`
/// reports the expected role via `ROLE`.
fn assign_and_wait(
    proposer: &mut ChildNode,
    others: &mut [&mut ChildNode],
    leader_node_id: &str,
    replicas: &[String],
    timeout: Duration,
) {
    // From three copies on, the node a row names leads only once a majority
    // votes for it, and an empty log that has not taken over the term of the
    // create-time leader loses to one that has. A copy takes it over with the
    // leader's first heartbeat, half a second after the topic was created.
    let deadline = Instant::now() + timeout;
    for node in std::iter::once(&mut *proposer).chain(others.iter_mut().map(|n| &mut **n)) {
        while replicas.contains(&node.node_id) && !holds_a_term(node) {
            assert!(
                Instant::now() < deadline,
                "{}: the log never took over the create-time leader's term",
                node.name
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    proposer.command(&format!(
        "ASSIGN {ORG_ID} {TOPIC} {PARTITION} {leader_node_id} {}",
        replicas.join(",")
    ));
    let deadline = Instant::now() + timeout;
    let expect = |n: &mut ChildNode| -> bool {
        if !replicas.contains(&n.node_id) {
            return true;
        }
        // The role alone is not convergence: the creator's epoch-1
        // create-time placement already shows the same Leader/Follower
        // picture the ASSIGN produces, one term early. When the gate
        // accepted it, the ASSIGN's own term landed during the steady-state
        // phase and rebuilt every replica under a live publish (measured:
        // `ROLE Leader { epoch: 1 }` accepted, then `acked=1, required=2`
        // mid-phase-1). Wait for the assigned term.
        let want_leader = n.node_id == leader_node_id;
        let line = role_of(n);
        let term = format!("epoch: {ASSIGN_EPOCH}");
        let role_ok = if want_leader {
            line.contains("Leader")
        } else {
            line.contains("Follower") && line.contains(leader_node_id)
        };
        role_ok && line.contains(&term)
    };
    loop {
        let mut ok = expect(proposer);
        for n in others.iter_mut() {
            ok &= expect(n);
        }
        if ok {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "assignment did not converge within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    // Local role convergence is NOT the gate a publish is checked against.
    // `preflight` refuses on the leader's LIVE ISR, which only fills in as
    // the leader's dial reaches each replica and its Hello is accepted -
    // measurably ~0.5 ms later than the last `ROLE Follower` in a low-load
    // run (observed in an independent run of this file: all three roles
    // converged at 16:05:04,221156 and the publish 0.5 ms later was refused
    // with `isr=1, required=2`). Without this second wait the test races
    // its own setup and the failure looks like a replication defect.
    wait_live_isr(proposer, replicas, timeout);
}

// ===== Smoke test (non-ignored, CI-safe, <= 90s) =============================
//
// Boots 3 nodes, pairs them, creates an RF=3 topic (acks=quorum, class
// standard), and verifies 100 records replicate to all 3 nodes' logs
// (byte-for-byte, via HASH_LOG) with no leader kill - the fast, always-run
// half of PLAN-M2 §1g's "two levels" split.
#[test]
fn process_three_node_bus_failover_smoke() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    let start = Instant::now();
    let root = tempfile::tempdir().expect("root");

    let mut a = ChildNode::spawn("a", root.path().join("a"));
    let mut b = ChildNode::spawn("b", root.path().join("b"));
    let mut c = ChildNode::spawn("c", root.path().join("c"));

    connect_nodes(&mut a, &mut b);
    connect_nodes(&mut a, &mut c);
    connect_nodes(&mut b, &mut c);

    create_topic_everywhere(&mut a, &mut [&mut b, &mut c]);

    let leader_id = a.node_id.clone();
    let replicas = vec![a.node_id.clone(), b.node_id.clone(), c.node_id.clone()];
    assign_and_wait(
        &mut a,
        &mut [&mut b, &mut c],
        &leader_id,
        &replicas,
        Duration::from_secs(30),
    );

    // Only 100 records for the smoke test (task spec: "100 records"),
    // sent as a single `PUBLISH_BATCH` (this harness's unit is 1000
    // records; a smaller batch just uses fewer per-record bytes so the
    // total stays close to the spec - the important gate here is
    // replication correctness, not throughput).
    let line = a
        .try_command(
            &format!("PUBLISH_BATCH {ORG_ID} {TOPIC} 100 {RECORD_BYTES}"),
            Duration::from_secs(10),
        )
        .expect("publish on leader");
    let parts: Vec<&str> = line.split_whitespace().collect();
    let base_offset: u64 = parts[3].parse().unwrap();
    let accepted: u32 = parts[4].parse().unwrap();
    let hw: u64 = parts[5].parse().unwrap();
    assert_eq!(accepted, 100);
    assert!(hw >= base_offset + accepted as u64);
    let total = base_offset + accepted as u64;

    for node in [&mut b, &mut c] {
        loop {
            let (_, hw, _) = partition_stats(node);
            if hw >= total {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{} did not reach hw={total} within 60s (smoke test budget)",
                node.name
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    let (hash_a, count_a) = hash_log(&mut a, total);
    let (hash_b, count_b) = hash_log(&mut b, total);
    let (hash_c, count_c) = hash_log(&mut c, total);
    assert_eq!(count_a, total, "leader record count mismatch");
    assert_eq!(count_a, count_b, "leader/follower-b record count mismatch");
    assert_eq!(count_a, count_c, "leader/follower-c record count mismatch");
    assert_eq!(hash_a, hash_b, "leader/follower-b log hash mismatch");
    assert_eq!(hash_a, hash_c, "leader/follower-c log hash mismatch");

    for node in [&a, &b, &c] {
        assert!(
            !node.dropped_a_dead_session(),
            "a live peer's session was dropped as dead"
        );
    }
    eprintln!(
        "process_three_node_bus_failover_smoke: OK in {:?} ({total} records replicated to 3/3 nodes, hashes equal)",
        start.elapsed()
    );
    assert!(
        start.elapsed() < Duration::from_secs(90),
        "smoke test exceeded its 90s budget: {:?}",
        start.elapsed()
    );
}

// ===== The topic goes back to its preferred node (K6) ======================

/// Two nodes, RF=2, eight partitions led by one of them, PRODUCTION election
/// settings (probe, grace, lease): the leader is killed and every partition is
/// taken over by the survivor within 15 s. The elections of one dead leader's
/// partitions run together; sitting out a silent dial one partition at a time
/// would take minutes.
#[test]
fn process_two_node_bus_eight_partitions_of_a_killed_leader_move_within_fifteen_seconds() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    const EIGHT: &str = "chaos.eight";
    const PARTITIONS: u32 = 8;
    let root = tempfile::tempdir().expect("root");
    let mut a = ChildNode::spawn("a", root.path().join("a"));
    let mut b = ChildNode::spawn("b", root.path().join("b"));
    connect_nodes(&mut a, &mut b);
    a.command(&format!(
        "CREATE_TOPIC {ORG_ID} {EIGHT} {PARTITIONS} 2 quorum standard"
    ));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let line = b.command(&format!("TOPIC_STATE {ORG_ID} {EIGHT}"));
        if line.split_whitespace().nth(3) == Some("1") {
            break;
        }
        assert!(Instant::now() < deadline, "the topic row never reached b");
        std::thread::sleep(Duration::from_millis(100));
    }
    let replicas = format!("{},{}", a.node_id, b.node_id);
    for p in 0..PARTITIONS {
        a.command(&format!(
            "ASSIGN {ORG_ID} {EIGHT} {p} {} {replicas}",
            a.node_id
        ));
    }
    let term = format!("epoch: {ASSIGN_EPOCH}");
    let deadline = Instant::now() + Duration::from_secs(60);
    'settled: loop {
        let mut all = true;
        for p in 0..PARTITIONS {
            let on_b = b.command(&format!("ROLE {ORG_ID} {EIGHT} {p}"));
            let on_a = a.command(&format!("ROLE {ORG_ID} {EIGHT} {p}"));
            let isr = a.command(&format!("ISR {ORG_ID} {EIGHT} {p}"));
            all &= on_b.contains("Follower")
                && on_b.contains(&term)
                && on_a.contains("Leader")
                && isr.contains(&b.node_id);
        }
        if all {
            break 'settled;
        }
        assert!(
            Instant::now() < deadline,
            "the eight partitions never settled on a"
        );
        std::thread::sleep(Duration::from_millis(200));
    }

    // The survivor stands only once it has caught up with a leader since it
    // started, which a heartbeat (500 ms) tells it; a leader killed in the
    // instant the replica joined the in-sync set leaves the partition waiting.
    std::thread::sleep(Duration::from_millis(1500));
    a.kill();
    let killed = Instant::now();
    drop(a);
    let deadline = killed + Duration::from_secs(15);
    loop {
        let mut moved = 0;
        for p in 0..PARTITIONS {
            if b.command(&format!("ROLE {ORG_ID} {EIGHT} {p}"))
                .contains("Leader {")
            {
                moved += 1;
            }
        }
        if moved == PARTITIONS {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "only {moved} of {PARTITIONS} partitions moved to the survivor within 15 s"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !b.dropped_a_dead_session(),
        "no restart happened, yet the survivor dropped a session as dead"
    );
    eprintln!(
        "failover: all {PARTITIONS} partitions led by the survivor {:?} after the kill",
        killed.elapsed()
    );
}

// ===== O-4: leaders restarted under boot-time writers ======================

/// A child whose writer publishes to the harness topic from the moment its
/// engine starts; `bind` is the address of the process it replaces, `None`
/// for a first start.
fn spawn_with_boot_writer(name: &str, home: PathBuf, bind: Option<SocketAddr>) -> ChildNode {
    let bind = bind.map_or_else(|| "127.0.0.1:0".to_string(), |addr| addr.to_string());
    ChildNode::spawn_with_env(
        name,
        home,
        &[
            ("TENTAFLOW_BUS_CHAOS_BOOT_WRITER", TOPIC),
            ("TENTAFLOW_BUS_CHAOS_BIND", bind.as_str()),
        ],
    )
}

/// A restarted process finds its peer's key in its database, but not the
/// peers it syncs with (held in memory) nor where the peer is.
fn reconnect(restarted: &mut ChildNode, peer: &mut ChildNode) {
    restarted.command(&format!("TRUST {} {}", peer.node_id, peer.public_key));
    restarted.command(&format!("SET_PEER_ENV {} prod", peer.node_id));
    restarted.command(&format!(
        "CONNECT {} {} {}",
        peer.node_id, peer.public_key, peer.addr
    ));
    peer.command(&format!(
        "CONNECT {} {} {}",
        restarted.node_id, restarted.public_key, restarted.addr
    ));
}

fn wait_leader(node: &mut ChildNode, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !role_of(node).contains("Leader {") {
        assert!(
            Instant::now() < deadline,
            "{} never took the partition over",
            node.name
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_in_isr(leader: &mut ChildNode, follower_id: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !live_isr(leader).iter().any(|n| n == follower_id) {
        assert!(
            Instant::now() < deadline,
            "{follower_id} never joined the in-sync set of {}",
            leader.name
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What a child's boot writer has done so far: acknowledged writes, refused
/// ones, and the refused ones its engine refused while awaiting replication.
fn writer_state(node: &mut ChildNode) -> (u64, u64, u64) {
    let line = node.command("WRITER_STATE");
    // "TF3BUS OK WRITER_STATE <acked> <refused> <refused while awaiting>"
    let parts: Vec<&str> = line.split_whitespace().collect();
    (
        parts[3].parse().expect("acked"),
        parts[4].parse().expect("refused"),
        parts[5].parse().expect("refused while awaiting"),
    )
}

/// The committed offset, high watermark and end of `node`'s own copy.
fn committed_stats(node: &mut ChildNode) -> (u64, u64, u64) {
    let line = node.command(&format!("COMMITTED {ORG_ID} {TOPIC} {PARTITION}"));
    // "TF3BUS OK COMMITTED <committed> <hw> <leo>"
    let parts: Vec<&str> = line.split_whitespace().collect();
    (
        parts[3].parse().expect("committed"),
        parts[4].parse().expect("hw"),
        parts[5].parse().expect("leo"),
    )
}

/// The epoch history of `node`'s own copy, `<epoch>@<first offset>` per run.
fn epoch_history(node: &mut ChildNode) -> String {
    let line = node.command(&format!("EPOCHS {ORG_ID} {TOPIC} {PARTITION}"));
    line.split_whitespace()
        .nth(3)
        .expect("epoch runs")
        .to_string()
}

/// `hash_log` over every field of every record below `upto_offset`.
fn full_hash(node: &mut ChildNode, upto_offset: u64) -> (String, u64) {
    let line = node.command(&format!(
        "HASH_FULL {ORG_ID} {TOPIC} {PARTITION} {upto_offset}"
    ));
    // "TF3BUS OK HASH_FULL <sha256hex> <count>"
    let parts: Vec<&str> = line.split_whitespace().collect();
    (parts[3].to_string(), parts[4].parse().expect("count"))
}

/// The writes `register` heard acknowledged between `from` and `to`.
fn acked_between(register: &AckRegister, from: Instant, to: Instant) -> Vec<String> {
    register
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, at)| *at >= from && *at <= to)
        .map(|(payload, _)| payload.clone())
        .collect()
}

/// A stretch during which one node led the partition with its only peer
/// gone: under the default guarantee its writer must get no write
/// acknowledged there.
struct LoneLeader {
    name: &'static str,
    register: AckRegister,
    from: Instant,
    to: Instant,
}

/// Waits until `node` leads the partition after its peer went away, then
/// keeps it leading alone for two seconds under its writer.
fn lead_alone(node: &mut ChildNode, name: &'static str) -> LoneLeader {
    wait_leader(node, Duration::from_secs(20));
    // A write the peer acknowledged just before it went may still come back
    // in these first moments.
    std::thread::sleep(Duration::from_millis(200));
    let from = Instant::now();
    std::thread::sleep(Duration::from_secs(2));
    LoneLeader {
        name,
        register: Arc::clone(&node.acked),
        from,
        to: Instant::now(),
    }
}

/// A restarted node's writer must have been refused while its engine awaited
/// replication: the child wires replication only after such a refusal.
fn assert_refused_while_awaiting(node: &mut ChildNode) {
    let (_, _, refused_awaiting) = writer_state(node);
    assert!(
        refused_awaiting >= 1,
        "{}'s writer was never refused while its replication was awaited",
        node.name
    );
}

/// O-4 on real processes. RF=2, one partition, and on both nodes a writer
/// that publishes from the moment the engine starts, as the TB-05 ack relay
/// did. The leader is killed (SIGKILL) under the writers and comes back with
/// its writer publishing before its mesh is up; then the new leader is
/// stopped normally and comes back the same way. A write taken into a copy
/// before its replication was wired used to count as committed there: that
/// copy then refused the leader's `Truncate` for good and never caught up, or
/// kept a record the leader never had.
///
/// Checked here (PRZEGLAD W4): each restarted writer is seen refused while
/// its replication was awaited (a barrier in the child, not the scheduler);
/// the register of acknowledged writes is kept by this process, outside the
/// killed one; the normal stop handed the partition over instead of leaving
/// it to an election; while one node led with its peer gone, it got no write
/// acknowledged (the majority of the configured copies, R3); both copies end
/// with committed = high watermark = end, the same records in every field,
/// the same epoch history, and every acknowledged write.
fn restarted_leaders_under_boot_writers(acks: &str) {
    const TRUNCATE_REFUSED: &str =
        "refused a leader Truncate below this replica's committed offset";
    let root = tempfile::tempdir().expect("root");
    let home_a = root.path().join("a");
    let home_b = root.path().join("b");
    let mut a = spawn_with_boot_writer("a", home_a.clone(), None);
    let mut b = spawn_with_boot_writer("b", home_b.clone(), None);
    let mut registers: Vec<AckRegister> = vec![Arc::clone(&a.acked), Arc::clone(&b.acked)];
    let mut stopped_stderr: Vec<Arc<Mutex<Vec<String>>>> = Vec::new();
    let mut lone: Vec<LoneLeader> = Vec::new();
    connect_nodes(&mut a, &mut b);
    a.command(&format!(
        "CREATE_TOPIC {ORG_ID} {TOPIC} 1 2 {acks} standard"
    ));
    let generation = topic_row_generation(&mut a).expect("a holds its own topic row");
    let deadline = Instant::now() + Duration::from_secs(30);
    while topic_row_generation(&mut b) != Some(generation) {
        assert!(Instant::now() < deadline, "the topic row never reached b");
        std::thread::sleep(Duration::from_millis(100));
    }
    let leader = a.node_id.clone();
    let replicas = vec![a.node_id.clone(), b.node_id.clone()];
    assign_and_wait(
        &mut a,
        &mut [&mut b],
        &leader,
        &replicas,
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_secs(4));

    // The leader is killed under the writers and restarted.
    let a_addr = a.addr;
    a.kill();
    stopped_stderr.push(Arc::clone(&a.stderr_lines));
    drop(a);
    lone.push(lead_alone(&mut b, "b"));
    let mut a = spawn_with_boot_writer("a", home_a.clone(), Some(a_addr));
    registers.push(Arc::clone(&a.acked));
    assert_refused_while_awaiting(&mut a);
    reconnect(&mut a, &mut b);
    wait_in_isr(&mut b, &a.node_id, Duration::from_secs(60));
    std::thread::sleep(Duration::from_secs(4));

    // The new leader is stopped normally and restarted.
    let b_addr = b.addr;
    let reply = b.command_timeout("SHUTDOWN", Duration::from_secs(30));
    let moved: usize = reply
        .split_whitespace()
        .nth(3)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert_eq!(
        moved, 1,
        "b's normal stop did not hand its partition to a: {reply}"
    );
    let _ = b.child.wait();
    stopped_stderr.push(Arc::clone(&b.stderr_lines));
    drop(b);
    lone.push(lead_alone(&mut a, "a"));
    let mut b = spawn_with_boot_writer("b", home_b.clone(), Some(b_addr));
    registers.push(Arc::clone(&b.acked));
    assert_refused_while_awaiting(&mut b);
    reconnect(&mut b, &mut a);
    wait_in_isr(&mut a, &b.node_id, Duration::from_secs(60));
    std::thread::sleep(Duration::from_secs(4));

    // The writers stop; both copies must reach the same end, all committed.
    for node in [&mut a, &mut b] {
        node.command("WRITER_STOP");
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let end = loop {
        let (committed_a, hw_a, leo_a) = committed_stats(&mut a);
        let (committed_b, hw_b, leo_b) = committed_stats(&mut b);
        if leo_a == leo_b
            && [committed_a, hw_a, committed_b, hw_b]
                .iter()
                .all(|v| *v == leo_a)
        {
            break leo_a;
        }
        assert!(
            Instant::now() < deadline,
            "the copies never settled: a committed {committed_a} hw {hw_a} leo {leo_a}, \
             b committed {committed_b} hw {hw_b} leo {leo_b}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        full_hash(&mut a, end),
        full_hash(&mut b, end),
        "the two copies hold different records"
    );
    let epochs_a = epoch_history(&mut a);
    let epochs_b = epoch_history(&mut b);
    assert_eq!(
        epochs_a, epochs_b,
        "the two copies tell different epoch histories"
    );

    let dump = root.path().join("final.log");
    a.command(&format!(
        "DUMP_LOG {ORG_ID} {TOPIC} {PARTITION} {}",
        dump.display()
    ));
    let held: std::collections::HashSet<String> = std::fs::read_to_string(&dump)
        .expect("read the dump")
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, payload)| payload.to_string()))
        .collect();
    let acked: Vec<String> = registers
        .iter()
        .flat_map(|register| {
            register
                .lock()
                .unwrap()
                .iter()
                .map(|(payload, _)| payload.clone())
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        acked.len() >= 200,
        "too few acknowledged writes for the run to say anything: {}",
        acked.len()
    );
    let lost: Vec<&String> = acked.iter().filter(|p| !held.contains(*p)).collect();
    assert!(
        lost.is_empty(),
        "{} of {} acknowledged writes are gone, among them {:?}",
        lost.len(),
        acked.len(),
        &lost[..lost.len().min(5)]
    );
    for alone in &lone {
        let acked_alone = acked_between(&alone.register, alone.from, alone.to);
        assert!(
            acked_alone.is_empty(),
            "{} had {} writes acknowledged while it led with its peer gone, among them {:?}",
            alone.name,
            acked_alone.len(),
            &acked_alone[..acked_alone.len().min(5)]
        );
    }
    for stderr in stopped_stderr
        .iter()
        .chain([&a.stderr_lines, &b.stderr_lines])
    {
        assert!(
            !stderr
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains(TRUNCATE_REFUSED)),
            "a copy refused its leader's Truncate"
        );
    }
    eprintln!(
        "restarts under boot-time writers (acks={acks}): {} acknowledged writes, all held; \
         both copies end at {end}, committed, epochs {epochs_a}",
        acked.len()
    );
}

#[test]
fn process_two_node_restarted_leaders_with_boot_time_writers_converge_and_lose_no_acked_write() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    restarted_leaders_under_boot_writers("quorum");
}

/// The same with acks=all, where a leader whose in-sync set shrank to itself
/// used to acknowledge alone: under the default guarantee it may not.
#[test]
fn process_two_node_lone_leader_with_acks_all_acknowledges_nothing_and_restarts_converge() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    restarted_leaders_under_boot_writers("all");
}

// ===== W2: partitions left without an assignment ===========================

/// W2: a partition that has no assignment on a node whose replication starts
/// (added or created while the engine waited for its assignment store, or
/// whose proposal failed) is placed from its topic's other partitions once
/// the store and the coordinator are installed, without any change of the
/// topic. Here one node, a topic of two partitions, and the assignment row of
/// partition 1 forgotten before a restart.
#[test]
fn process_one_node_partition_without_an_assignment_is_placed_when_replication_starts() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    const TWO: &str = "chaos.two";
    let root = tempfile::tempdir().expect("root");
    let home = root.path().join("a");
    let mut a = ChildNode::spawn("a", home.clone());
    a.command(&format!("CREATE_TOPIC {ORG_ID} {TWO} 2 1 quorum standard"));
    let leads = |node: &mut ChildNode, partition: u32| {
        node.command(&format!("ROLE {ORG_ID} {TWO} {partition}"))
            .contains("Leader {")
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(leads(&mut a, 0) && leads(&mut a, 1)) {
        assert!(Instant::now() < deadline, "the topic was never placed");
        std::thread::sleep(Duration::from_millis(100));
    }
    let dropped = a.command(&format!("DROP_ASSIGNMENT {ORG_ID} {TWO} 1"));
    assert!(dropped.ends_with("DROP_ASSIGNMENT 1"), "{dropped}");
    a.command_timeout("SHUTDOWN", Duration::from_secs(30));
    let _ = a.child.wait();
    drop(a);

    let mut a = ChildNode::spawn("a", home);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(leads(&mut a, 0) && leads(&mut a, 1)) {
        assert!(
            Instant::now() < deadline,
            "partition 1 never got an assignment again: {}",
            a.command(&format!("ROLE {ORG_ID} {TWO} 1"))
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = a.command(&format!("TOPIC_STATE {ORG_ID} {TWO}"));
    // "TF3BUS OK TOPIC_STATE <has row> <assignment rows> <generation>"
    assert_eq!(state.split_whitespace().nth(4), Some("2"), "{state}");
}

// ===== B4 / R3: a network split between two processes ======================

/// The nftables table `split_between` adds and `heal_split` removes.
const SPLIT_TABLE: &str = "tf_bus_split";

fn nft(args: &[&str]) {
    let out = Command::new("nft").args(args).output().expect("run nft");
    assert!(
        out.status.success(),
        "nft {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Drops every UDP datagram between the QUIC endpoints at `a` and `b`, both
/// ways: mesh, ledger sync and replication all stop between them, while the
/// parent still drives both over their stdin. Needs a network namespace this
/// process administers (`unshare -Urn`).
fn split_between(a: SocketAddr, b: SocketAddr) {
    nft(&["add", "table", "inet", SPLIT_TABLE]);
    nft(&[
        "add",
        "chain",
        "inet",
        SPLIT_TABLE,
        "out",
        "{ type filter hook output priority 0 ; }",
    ]);
    for (from, to) in [(a.port(), b.port()), (b.port(), a.port())] {
        let (from, to) = (from.to_string(), to.to_string());
        nft(&[
            "add",
            "rule",
            "inet",
            SPLIT_TABLE,
            "out",
            "udp",
            "sport",
            from.as_str(),
            "udp",
            "dport",
            to.as_str(),
            "drop",
        ]);
    }
}

fn heal_split() {
    nft(&["delete", "table", "inet", SPLIT_TABLE]);
}

/// B4 / R3 on real processes: two nodes, RF 2, `acks=all`, a writer on each
/// from the start, and a network split between them long enough for the
/// follower to take the partition over, so that both sides lead. Under the
/// default write guarantee neither side gets a write acknowledged while
/// split; once the split heals one chain remains, both copies are identical
/// and committed, and every write a writer had acknowledged is in it.
///
/// `TENTAFLOW_BUS_SPLIT_GUARANTEE=available` runs the same with the earlier
/// rule, under which each leader acknowledges alone once its follower has
/// been out of reach for the alone interval, and the run fails.
#[test]
#[ignore = "needs nftables in a network namespace of its own: run under `unshare -Urn` with the loopback up"]
fn process_two_node_network_split_with_writers_on_both_sides_loses_no_acknowledged_write() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_some() {
        return;
    }
    let guarantee =
        std::env::var("TENTAFLOW_BUS_SPLIT_GUARANTEE").unwrap_or_else(|_| "majority".to_string());
    let root = tempfile::tempdir().expect("root");
    let mut a = spawn_with_boot_writer("a", root.path().join("a"), None);
    let mut b = spawn_with_boot_writer("b", root.path().join("b"), None);
    connect_nodes(&mut a, &mut b);
    a.command(&format!(
        "CREATE_TOPIC {ORG_ID} {TOPIC} 1 2 all standard {guarantee}"
    ));
    let generation = topic_row_generation(&mut a).expect("a holds its own topic row");
    let deadline = Instant::now() + Duration::from_secs(30);
    while topic_row_generation(&mut b) != Some(generation) {
        assert!(Instant::now() < deadline, "the topic row never reached b");
        std::thread::sleep(Duration::from_millis(100));
    }
    let leader = a.node_id.clone();
    let replicas = vec![a.node_id.clone(), b.node_id.clone()];
    assign_and_wait(
        &mut a,
        &mut [&mut b],
        &leader,
        &replicas,
        Duration::from_secs(30),
    );
    std::thread::sleep(Duration::from_secs(4));
    let acked_before_split = a.acked.lock().unwrap().len() + b.acked.lock().unwrap().len();
    assert!(
        acked_before_split > 0,
        "nothing was acknowledged before the split"
    );

    split_between(a.addr, b.addr);
    let split_at = Instant::now();
    let (_, refused_a_at_split, _) = writer_state(&mut a);
    let (_, refused_b_at_split, _) = writer_state(&mut b);
    // The follower's lease on its leader runs out and it takes the partition
    // over; the old leader does not hear of it.
    wait_leader(&mut b, Duration::from_secs(60));
    let a_role_while_split = role_of(&mut a);
    std::thread::sleep(Duration::from_secs(5));
    let (_, refused_a_at_heal, _) = writer_state(&mut a);
    let (_, refused_b_at_heal, _) = writer_state(&mut b);
    let heal_at = Instant::now();
    heal_split();
    eprintln!(
        "split for {:?}: a {a_role_while_split}; refused while split: a {}, b {}",
        heal_at - split_at,
        refused_a_at_heal - refused_a_at_split,
        refused_b_at_heal - refused_b_at_split
    );

    // One leader again, the other copy back in its in-sync set.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let on_a = role_of(&mut a);
        let on_b = role_of(&mut b);
        let settled = match (on_a.contains("Leader {"), on_b.contains("Leader {")) {
            (true, false) => live_isr(&mut a).contains(&b.node_id),
            (false, true) => live_isr(&mut b).contains(&a.node_id),
            _ => false,
        };
        if settled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the split never healed onto one leader: a {on_a}, b {on_b}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(4));
    for node in [&mut a, &mut b] {
        node.command("WRITER_STOP");
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let end = loop {
        let (committed_a, hw_a, leo_a) = committed_stats(&mut a);
        let (committed_b, hw_b, leo_b) = committed_stats(&mut b);
        if leo_a == leo_b
            && [committed_a, hw_a, committed_b, hw_b]
                .iter()
                .all(|v| *v == leo_a)
        {
            break leo_a;
        }
        assert!(
            Instant::now() < deadline,
            "the copies never settled: a committed {committed_a} hw {hw_a} leo {leo_a}, \
             b committed {committed_b} hw {hw_b} leo {leo_b}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };

    let dump = root.path().join("final.log");
    a.command(&format!(
        "DUMP_LOG {ORG_ID} {TOPIC} {PARTITION} {}",
        dump.display()
    ));
    let held: std::collections::HashSet<String> = std::fs::read_to_string(&dump)
        .expect("read the dump")
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, payload)| payload.to_string()))
        .collect();
    let acked: Vec<String> = [&a.acked, &b.acked]
        .iter()
        .flat_map(|register| {
            register
                .lock()
                .unwrap()
                .iter()
                .map(|(payload, _)| payload.clone())
                .collect::<Vec<_>>()
        })
        .collect();
    let lost: Vec<&String> = acked.iter().filter(|p| !held.contains(*p)).collect();
    assert!(
        lost.is_empty(),
        "{} of {} acknowledged writes are gone after the split healed, among them {:?}",
        lost.len(),
        acked.len(),
        &lost[..lost.len().min(5)]
    );
    // A write still in flight when the split began may come back acknowledged
    // in its first moments; none can after that.
    let window_from = split_at + Duration::from_millis(300);
    for (name, register) in [("a", &a.acked), ("b", &b.acked)] {
        let acked_split = acked_between(register, window_from, heal_at);
        assert!(
            acked_split.is_empty(),
            "{name} had {} writes acknowledged while split, among them {:?}",
            acked_split.len(),
            &acked_split[..acked_split.len().min(5)]
        );
    }
    assert!(
        refused_a_at_heal > refused_a_at_split && refused_b_at_heal > refused_b_at_split,
        "a writer did not write while split: refused a {refused_a_at_split}->{refused_a_at_heal}, \
         b {refused_b_at_split}->{refused_b_at_heal}"
    );
    assert_eq!(
        full_hash(&mut a, end),
        full_hash(&mut b, end),
        "the two copies hold different records"
    );
    let epochs_a = epoch_history(&mut a);
    assert_eq!(
        epochs_a,
        epoch_history(&mut b),
        "the two copies tell different epoch histories"
    );
    eprintln!(
        "network split (guarantee {guarantee}): {} acknowledged writes, all held; both copies \
         end at {end}, committed, epochs {epochs_a}",
        acked.len()
    );
}

// =============================================================================
// Child side
// =============================================================================

#[test]
fn process_three_node_bus_child() {
    if std::env::var_os("TENTAFLOW_BUS_CHAOS_CHILD").is_none() {
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        // Honours `RUST_LOG` (inherited from the parent's environment) so a
        // failing run can be re-run at a higher level without editing this
        // file; the hard-coded string stays the default when it is unset.
        // The mesh manager's info lines are forced on whatever `RUST_LOG` says:
        // tests grep them (`ChildNode::dropped_a_dead_session`).
        .with_env_filter(tracing_subscriber::EnvFilter::new(format!(
            "{},tentaflow_core::mesh::iroh_manager=info",
            std::env::var("RUST_LOG").unwrap_or_else(|_| {
                "info,tentaflow_core::bus=debug,tentaflow_core::sync=debug".to_string()
            })
        )))
        .try_init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("child tokio runtime");
    runtime.block_on(child_main());
}

async fn child_main() {
    let home = PathBuf::from(std::env::var("TENTAFLOW_BUS_CHAOS_HOME").expect("child home env"));
    std::fs::create_dir_all(home.join("data")).expect("home data");
    unsafe {
        std::env::set_var("TENTAFLOW_HOME", &home);
        std::env::set_var("HOME", &home);
    }

    let db = tentaflow_core::db::init(&home.join("data").join("tentaflow.db")).expect("db");
    let cipher = Arc::new(tentaflow_core::crypto::SettingsCipher::new(&[0x53; 32]));
    let security = Arc::new(MeshSecurity::new(db.clone(), cipher.clone()).expect("security"));

    // Z12 harness knob. This MUST happen before `sync::runtime::init`, for two
    // independent reasons that both bite:
    //   * `replication::init` reads `services::environment::get_node_environment`
    //     once at call time (mirrors `tentaflow/src/main.rs`'s own read); and
    //   * `sync::runtime::init` is the ONLY place that resyncs the ledger's
    //     environment cache from the settings row
    //     (`runtime.rs`, end of `init`: "Without this, a settings row written
    //     outside `switch_node_environment` … would leave admission/outbox
    //     decisions serving a stale cached environment forever"). The cache is
    //     what stamps the `environment` field of every OUTGOING op
    //     (`runtime.rs:3084` -> `FjallSyncLedgerStore::current_environment`,
    //     `fjall_store.rs:1005`), and it defaults to `Prod` when the Fjall meta
    //     key is absent. Setting the knob after `init` therefore left this
    //     node's own ops stamped `Prod` while its payload said `test` - which
    //     is how a `test` node's topic row got past a `prod` node's envelope
    //     admission and made that node fence its own publish (measured 30.08
    //     18:47; agent G2 traced the mechanism, this line is the fix).
    // Deliberately NOT `switch_node_environment`: its `perform_environment_change`
    // wipes and reseeds core state, and that reseed does not cover
    // `BusTopic`/`BusPartitionAssignment` (G2's known deferred item), so it
    // would eat this node's own bus metadata instead of declaring an env.
    let local_env = match std::env::var("TENTAFLOW_BUS_CHAOS_ENV").ok().as_deref() {
        Some("test") => NodeEnvironment::Test,
        Some("dev") => NodeEnvironment::Dev,
        _ => NodeEnvironment::Prod,
    };
    tentaflow_core::services::environment::set_node_environment(&db, local_env)
        .expect("set node environment");

    let _runtime =
        tentaflow_core::sync::runtime::init(db.clone(), security.clone()).expect("runtime");
    let local_node_id = security.ed25519_public_key_hex();

    // A child started with a boot writer boots the way a TentaFlow node with
    // a mesh does (`bootstrap.rs`): the mesh is said to be coming before the
    // engine starts, and a writer - a flow such as the TB-05 ack relay -
    // publishes from the moment the engine runs, before the mesh and the
    // replication coordinator are up.
    let boot_writer_topic = std::env::var("TENTAFLOW_BUS_CHAOS_BOOT_WRITER").ok();
    if boot_writer_topic.is_some() {
        tentaflow_core::bus::replication::router::set_mesh_expected(true);
    }
    // TentaBus M1/M2 service + replication - mirrors `tentaflow/src/
    // main.rs`'s wiring order: the engine first (with an allow-all authorizer
    // instead of `RbacBusAuthorizer`), before the mesh exists, then
    // replication once the mesh manager does.
    let bus_dir = home.join("bus");
    let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
    tentaflow_core::bus::db::migrate(&local_conn).expect("migrate local db");
    let local_db: tentaflow_core::db::DbPool =
        Arc::new(tentaflow_core::db::Db::from_connection(local_conn));
    // Parsed once and reused for both `BusInitConfig::instance_id` and
    // `ReplicationInitConfig::instance_id` below (review finding D1): the
    // two must name the SAME engine, exactly what `replication::init` now
    // checks (`cfg.provider.instance_id()` vs `cfg.instance_id`) and
    // resolves through `bus::instance(&id)` rather than `bus::global()`.
    let instance_id = tentaflow_core::bus::instance::BusInstanceId::parse("tentabus-00000001")
        .expect("valid instance id");
    // The instance is an installed app on every node, as in production. The
    // bus materializers refuse ops for an instance a node does not host
    // (`core_materializer::bus_instance_is_local`, `R4-9e-ledger-leak`), and
    // without this row every bus op from a PEER was dropped there: topic
    // rows, placements and deletes converged only through replication
    // Hellos, never through the ledger this harness is meant to exercise
    // (found reproducing topic re-creation - the delete never landed on the
    // other nodes). `OR IGNORE`: a restarted child reopens the same home.
    db.write()
        .expect("db lock")
        .execute(
            "INSERT OR IGNORE INTO addons (addon_id, name, version, package_id, is_enabled) \
             VALUES (?1, ?1, '1.0.0', ?2, 1)",
            rusqlite::params![
                instance_id.as_str(),
                tentaflow_core::bus::instance::BusInstanceId::PACKAGE_ID
            ],
        )
        .expect("register the tentabus instance as installed");
    let svc = bus::init(BusInitConfig {
        instance_id: instance_id.clone(),
        local_db,
        bus_dir,
        db: db.clone(),
        authorizer: Arc::new(AllowAllAuthorizer),
        retention_interval: None,
        dedup_expected_rate_per_sec: 10_000,
        // NOT the 30 s production default: `handle_child_command` serves
        // stdin SERIALLY, so one publish blocking on a quorum that never
        // forms wedges the whole child for 30 s - it stops answering ROLE,
        // ISR and every later PUBLISH_BATCH, and the parent's 700 ms probe
        // budget leaves it permanently behind. The failure then looks like
        // "the new leader never replied" instead of naming itself. At
        // 500 ms a missing quorum comes back as `AckTimeout { acked,
        // required }` - the number this harness actually needs - and the
        // child is responsive again seconds later instead of half a minute.
        // 1,5 s, not tighter: a healthy quorum acks in milliseconds, but
        // this harness runs three processes on one host and 500 ms was
        // already too tight for the very first steady-state publish under
        // load (`acked=1, required=2` before the kill). The P8 probe's own
        // per-attempt budget below MUST stay above this value - a probe
        // that gives up before the child answers leaves the reply in the
        // pipe, blocks the parent's next write once the child's stdin
        // fills, and turns a diagnosable `AckTimeout { acked, required }`
        // into "the new leader never replied".
        publish_ack_timeout: Duration::from_millis(1500),
        partition_handle_lru: None,
        settings_cipher: Some(Arc::new(tentaflow_core::crypto::SettingsCipher::new(
            &[7u8; 32],
        ))),
    })
    .expect("bus init");

    let boot_writer = Arc::new(BootWriter::default());
    // A restarted node holds its topic already: its writer must be seen
    // refused while the coordinator is awaited before replication is wired
    // (the barrier before `replication_init` below).
    let mut await_a_refusal = false;
    if let Some(topic) = boot_writer_topic {
        await_a_refusal =
            tentaflow_core::db::repository::bus_topic_get(&db, svc.instance_id(), ORG_ID, &topic)
                .expect("read the topic row")
                .is_some();
        let svc = Arc::clone(&svc);
        let writer = Arc::clone(&boot_writer);
        let name = std::env::var("TENTAFLOW_BUS_CHAOS_NAME").unwrap_or_default();
        tokio::spawn(run_boot_writer(svc, topic, name, writer));
    }

    let mesh = IrohMeshManager::new(
        IrohMeshConfig {
            node_id: String::new(),
            // A fixed address lets a restarted node come back where it was.
            bind_addr: std::env::var("TENTAFLOW_BUS_CHAOS_BIND")
                .map(|addr| {
                    addr.parse()
                        .expect("TENTAFLOW_BUS_CHAOS_BIND is an address")
                })
                .unwrap_or_else(|_| "127.0.0.1:0".parse().expect("bind")),
            relay_url: std::env::var("TENTAFLOW_BUS_CHAOS_RELAY").ok().map(|url| {
                url.parse()
                    .expect("TENTAFLOW_BUS_CHAOS_RELAY is a relay url")
            }),
            enable_lan_discovery: false,
            enable_dht_discovery: false,
            addr_filter: None,
            disable_portmapper: false,
            static_peers: Vec::new(),
        },
        security.clone(),
    )
    .await
    .expect("mesh");
    let _mesh_task = mesh.start();

    // What the production heartbeat sender does, reduced to what the mesh
    // manager reads from it: a heartbeat on every session every 500 ms, which
    // carries the process's incarnation. No `Hello` is sent: in production one
    // goes out only on an offline-to-online transition, so a session that
    // replaces another learns the incarnation from the heartbeat or not at all.
    #[derive(serde::Serialize)]
    struct HeartbeatBody {
        incarnation: u64,
    }
    let heartbeat_mesh = mesh.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            if let Ok(body) = tentaflow_protocol::cbor::encode(&HeartbeatBody {
                incarnation: heartbeat_mesh.incarnation(),
            }) {
                // Each peer's send bounded on its own, as the tick must not
                // wait on one that is stuck.
                let peers = heartbeat_mesh.connected_peer_ids().await;
                futures::future::join_all(peers.iter().map(|peer| {
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        heartbeat_mesh.send_heartbeat_to_peer(peer, &body),
                    )
                }))
                .await;
            }
        }
    });

    // Generic ledger sync event plumbing - mirrors `tests/
    // process_four_node_sync.rs`'s `child_main` (Push/Ack/Pull/PullResponse/
    // SnapshotPull/SnapshotResponse), trimmed to only what a bus-replication
    // chaos test needs (no storage-proxy/services-registry/robot dispatch).
    let mut events = mesh.subscribe();
    let mesh_for_events = mesh.clone();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(IrohMeshEvent::SyncPushReceived { from_node_id, data }) => {
                    let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncPushPayload,
                    >(&data) else {
                        continue;
                    };
                    match tentaflow_core::sync::runtime::handle_push_payload(&from_node_id, payload)
                    {
                        Ok(Some(ack)) => {
                            if let Ok(bytes) = tentaflow_protocol::cbor::encode(&ack) {
                                let _ = mesh_for_events.send_sync_ack(&from_node_id, &bytes).await;
                            }
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("bus-chaos child sync push error: {e}"),
                    }
                }
                Ok(IrohMeshEvent::SyncAckReceived { from_node_id, data }) => {
                    if let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncAckPayload,
                    >(&data)
                    {
                        let _ = tentaflow_core::sync::runtime::handle_ack_payload(
                            &from_node_id,
                            payload,
                        );
                    }
                }
                Ok(IrohMeshEvent::SyncPullReceived { from_node_id, data }) => {
                    let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncPullPayload,
                    >(&data) else {
                        continue;
                    };
                    let Ok(Some(result)) =
                        tentaflow_core::sync::runtime::handle_pull_payload(&from_node_id, payload)
                    else {
                        continue;
                    };
                    let _ = match result {
                        tentaflow_core::sync::runtime::MeshSyncPullResult::Operations(response) => {
                            match tentaflow_protocol::cbor::encode(&response) {
                                Ok(bytes) => {
                                    mesh_for_events
                                        .send_sync_pull_response(&from_node_id, &bytes)
                                        .await
                                }
                                Err(_) => Ok(()),
                            }
                        }
                        tentaflow_core::sync::runtime::MeshSyncPullResult::Snapshot(response) => {
                            match tentaflow_protocol::cbor::encode(&response) {
                                Ok(bytes) => {
                                    mesh_for_events
                                        .send_sync_snapshot_response(&from_node_id, &bytes)
                                        .await
                                }
                                Err(_) => Ok(()),
                            }
                        }
                    };
                }
                Ok(IrohMeshEvent::SyncPullResponseReceived { from_node_id, data }) => {
                    let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncPullResponsePayload,
                    >(&data) else {
                        continue;
                    };
                    if let Ok(Some(ack)) =
                        tentaflow_core::sync::runtime::handle_pull_response_payload(
                            &from_node_id,
                            payload,
                        )
                    {
                        if let Ok(bytes) = tentaflow_protocol::cbor::encode(&ack) {
                            let _ = mesh_for_events.send_sync_ack(&from_node_id, &bytes).await;
                        }
                    }
                }
                Ok(IrohMeshEvent::SyncSnapshotPullReceived { from_node_id, data }) => {
                    let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncSnapshotPullPayload,
                    >(&data) else {
                        continue;
                    };
                    if let Ok(Some(response)) =
                        tentaflow_core::sync::runtime::handle_snapshot_pull_payload(
                            &from_node_id,
                            payload,
                        )
                    {
                        if let Ok(bytes) = tentaflow_protocol::cbor::encode(&response) {
                            let _ = mesh_for_events
                                .send_sync_snapshot_response(&from_node_id, &bytes)
                                .await;
                        }
                    }
                }
                Ok(IrohMeshEvent::SyncSnapshotResponseReceived { from_node_id, data }) => {
                    let Ok(payload) = tentaflow_protocol::cbor::decode::<
                        tentaflow_protocol::mesh::MeshSyncSnapshotResponsePayload,
                    >(&data) else {
                        continue;
                    };
                    if let Ok(Some(ack)) =
                        tentaflow_core::sync::runtime::handle_snapshot_response_payload(
                            &from_node_id,
                            payload,
                        )
                    {
                        if let Ok(bytes) = tentaflow_protocol::cbor::encode(&ack) {
                            let _ = mesh_for_events.send_sync_ack(&from_node_id, &bytes).await;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });

    let provider: Arc<dyn tentaflow_core::bus::replication::glue::PartitionProvider> = svc.clone();
    let repl_cfg = ReplicationInitConfig {
        db: db.clone(),
        mesh: mesh.clone(),
        instance_id,
        local_node_id: local_node_id.clone(),
        local_env,
        provider,
        lease_check_interval: ReplicationInitConfig::DEFAULT_LEASE_CHECK_INTERVAL,
    };
    // The barrier: replication is wired only once the writer's write was
    // refused while it was awaited, so the run does not depend on whether the
    // scheduler ran the writer before the install. The parent checks the
    // count (`WRITER_STATE`); a writer that never got refused fails it there.
    if await_a_refusal {
        let deadline = Instant::now() + Duration::from_secs(15);
        while boot_writer
            .refused_awaiting
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let manager = replication_init(repl_cfg).await.expect("replication init");
    // K6: a test that waits for a topic to go back to its preferred node
    // cannot wait the five minutes of production.
    if let Some(stable) = std::env::var("TENTAFLOW_BUS_RETURN_STABLE_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        svc.set_leader_return_timing(tentaflow_core::bus::leader_return::LeaderReturnTiming {
            stable_for: Duration::from_secs(stable),
            decision_interval: Duration::from_secs(1),
            sample_interval: Duration::from_millis(500),
            idle_interval: Duration::from_millis(500),
        });
    } else {
        // The rule gathers a topic led by several nodes at once, and the tests
        // that build such a topic on purpose (the restart tests of a split
        // topic) are about the mesh, not about the rule. Only a test that sets
        // the stable time above runs it. The switch is per instance: the key is
        // built from the id of the engine this child runs, so it cannot name
        // another one.
        tentaflow_core::db::repository::set_setting(
            &db,
            &tentaflow_core::bus::leader_return::leader_return_setting_key(svc.instance_id()),
            "off",
        )
        .expect("switch the leader return off");
    }

    let assignment_store = SqliteLedgerAssignmentStore::new(db.clone());

    // Background auto-sync (module doc): push-if-pending, fall back to a
    // repair pull, then drain the inbox - every 150 ms, for every peer
    // this node has been told (via `TRUST`) to expect ledger traffic from.
    let trusted_peers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let mesh = mesh.clone();
        let trusted_peers = trusted_peers.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(150));
            loop {
                ticker.tick().await;
                let peers = trusted_peers.lock().unwrap().clone();
                for peer in &peers {
                    match tentaflow_core::sync::runtime::build_push_payload_for_target(peer, 256) {
                        Ok(Some(payload)) => {
                            let op_count = payload.operations.len();
                            match tentaflow_protocol::cbor::encode(&payload) {
                                Ok(bytes) => {
                                    if let Err(e) = mesh.send_sync_push(peer, &bytes).await {
                                        eprintln!("TF3BUS auto-sync: send_sync_push to {peer} failed ({op_count} ops): {e}");
                                    }
                                }
                                Err(e) => {
                                    eprintln!("TF3BUS auto-sync: encode push to {peer} failed: {e}")
                                }
                            }
                        }
                        Ok(None) => {
                            match tentaflow_core::sync::runtime::build_repair_pull_payloads_for_peer(
                                peer, 16, 256,
                            ) {
                                Ok(payloads) => {
                                    for payload in payloads {
                                        if let Ok(bytes) =
                                            tentaflow_protocol::cbor::encode(&payload)
                                        {
                                            if let Err(e) = mesh.send_sync_pull(peer, &bytes).await
                                            {
                                                eprintln!("TF3BUS auto-sync: send_sync_pull to {peer} failed: {e}");
                                            }
                                        }
                                    }
                                }
                                Err(e) => eprintln!(
                                    "TF3BUS auto-sync: repair pull build for {peer} failed: {e}"
                                ),
                            }
                        }
                        Err(e) => eprintln!(
                            "TF3BUS auto-sync: build_push_payload_for_target({peer}) failed: {e}"
                        ),
                    }
                }
                if let Err(e) = tentaflow_core::sync::runtime::apply_unapplied_inbox(256) {
                    eprintln!("TF3BUS auto-sync: apply_unapplied_inbox failed: {e}");
                }
            }
        });
    }

    let addr = mesh
        .endpoint()
        .bound_sockets()
        .into_iter()
        .find(|addr| addr.is_ipv4())
        .expect("ipv4 bound socket");
    println!(
        "TF3BUS READY {} {} {}",
        local_node_id,
        security.public_key_hex(),
        addr
    );
    std::io::stdout().flush().expect("ready flush");

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.expect("stdin line");
        if line == "STOP" {
            mesh.shutdown().await;
            println!("TF3BUS OK STOP");
            break;
        }
        if line == "WRITER_STOP" {
            boot_writer
                .stop
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(10);
            while boot_writer
                .running
                .load(std::sync::atomic::Ordering::SeqCst)
                && Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            println!(
                "TF3BUS OK WRITER_STOP {} {}",
                boot_writer.acked.load(std::sync::atomic::Ordering::SeqCst),
                boot_writer
                    .refused
                    .load(std::sync::atomic::Ordering::SeqCst)
            );
            std::io::stdout().flush().expect("command flush");
            continue;
        }
        if line == "WRITER_STATE" {
            use std::sync::atomic::Ordering;
            println!(
                "TF3BUS OK WRITER_STATE {} {} {}",
                boot_writer.acked.load(Ordering::SeqCst),
                boot_writer.refused.load(Ordering::SeqCst),
                boot_writer.refused_awaiting.load(Ordering::SeqCst)
            );
            std::io::stdout().flush().expect("command flush");
            continue;
        }
        if line == "SHUTDOWN" {
            // A node's normal stop (`bootstrap.rs`): the partitions it leads go
            // to a caught-up replica, the leaders it follows are told it is
            // leaving, then replication and the engine stop. The writer keeps
            // publishing meanwhile, as a flow does until the process ends. The
            // reply names how many partitions moved: a stop that handed its
            // leaders over, not one a later election repaired.
            let moved = manager.hand_over_leaders(Duration::from_secs(5)).await;
            manager.announce_leaving(Duration::from_secs(2)).await;
            tentaflow_core::bus::replication::init::stop(&manager);
            svc.shutdown();
            mesh.shutdown().await;
            println!("TF3BUS OK SHUTDOWN {moved}");
            std::io::stdout().flush().expect("command flush");
            break;
        }
        match handle_child_command(
            &line,
            &db,
            &security,
            &mesh,
            &svc,
            &assignment_store,
            &manager,
            &trusted_peers,
        )
        .await
        {
            Ok(response) => println!("TF3BUS OK {response}"),
            Err(error) => println!("TF3BUS ERR {error}"),
        }
        std::io::stdout().flush().expect("command flush");
    }
}

/// The writer a child runs from the moment its engine starts
/// (`TENTAFLOW_BUS_CHAOS_BOOT_WRITER`).
#[derive(Default)]
struct BootWriter {
    stop: std::sync::atomic::AtomicBool,
    running: std::sync::atomic::AtomicBool,
    acked: std::sync::atomic::AtomicU64,
    refused: std::sync::atomic::AtomicU64,
    /// Writes refused because the engine still awaited its coordinator
    /// (`NotLeader` with no leader, the engine awaiting before and after):
    /// proof the writer really tried before replication was wired.
    refused_awaiting: std::sync::atomic::AtomicU64,
}

/// Publishes one record every 20 ms to partition 0 of `topic` until told to
/// stop, each with its own payload `<name>-<pid>-<seq>`, and reports the
/// payload of every acknowledged one on stdout (`ACKED_LINE`), as the TB-05
/// relay sends its ACK to the sender: the parent keeps the register of the
/// records the topic must never lose, outside this process. A refused or
/// unanswered write is counted and not retried, so no payload is written
/// twice.
async fn run_boot_writer(
    svc: Arc<tentaflow_core::bus::BusService>,
    topic: String,
    name: String,
    writer: Arc<BootWriter>,
) {
    use std::sync::atomic::Ordering;
    writer.running.store(true, Ordering::SeqCst);
    let pid = std::process::id();
    let mut seq: u64 = 0;
    while !writer.stop.load(Ordering::SeqCst) {
        let payload = format!("{name}-{pid}-{seq}");
        let batch = PublishBatch {
            partition: Some(PARTITION),
            producer: None,
            records: vec![PublishRecord {
                key: None,
                headers: Vec::new(),
                payload: Bytes::from(payload.clone()),
                timestamp_ms: now_ms(),
                schema_id: 0,
                seq: None,
            }],
        };
        let awaiting_before = svc.awaits_replication();
        match svc
            .publish_async(&harness_ctx(&svc, ORG_ID), &topic, batch)
            .await
        {
            Ok(_) => {
                // One line per record, flushed at its end (stdout is line
                // buffered), and only after the engine acknowledged it.
                println!("{ACKED_LINE}{payload}");
                writer.acked.fetch_add(1, Ordering::SeqCst);
            }
            Err(e) => {
                let while_awaiting = awaiting_before
                    && svc.awaits_replication()
                    && matches!(
                        e,
                        tentaflow_core::bus::BusServiceError::NotLeader {
                            leader_node_id: None,
                            ..
                        }
                    );
                if while_awaiting {
                    writer.refused_awaiting.fetch_add(1, Ordering::SeqCst);
                }
                let refused = writer.refused.fetch_add(1, Ordering::SeqCst);
                if refused % 100 == 0 {
                    eprintln!("TF3BUS boot writer: refused ({} so far): {e}", refused + 1);
                }
            }
        }
        seq += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    writer.running.store(false, Ordering::SeqCst);
}

fn harness_ctx(svc: &tentaflow_core::bus::BusService, org: &str) -> BusCallContext {
    BusCallContext {
        instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(svc.instance_id())
            .expect("BusService::instance_id() is always a valid BusInstanceId"),
        org_id: org.to_string(),
        actor: Some("chaos-harness".to_string()),
        actor_kind: tentaflow_core::auth::actor::ActorKind::User,
        correlation_id: None,
        origin: "process_three_node_bus_failover".to_string(),
    }
}

async fn handle_child_command(
    line: &str,
    db: &tentaflow_core::db::DbPool,
    security: &MeshSecurity,
    mesh: &IrohMeshManager,
    svc: &Arc<tentaflow_core::bus::BusService>,
    assignment_store: &SqliteLedgerAssignmentStore,
    _manager: &Arc<tentaflow_core::bus::replication::manager::ReplicationManager>,
    trusted_peers: &Arc<Mutex<Vec<String>>>,
) -> anyhow::Result<String> {
    let parts = line.split_whitespace().collect::<Vec<_>>();
    match parts.as_slice() {
        ["TRUST", node_id, public_key] => {
            security.add_trusted_key(node_id, public_key, "bus-chaos-e2e", None)?;
            trusted_peers.lock().unwrap().push(node_id.to_string());
            // `MeshSecurity::add_trusted_key` only populates `trusted_nodes`
            // (the MESH-level trust table `is_trusted`/env-fencing reads).
            // Ledger sync targeting reads a SEPARATE table (`sync_nodes`,
            // `repository::list_sync_targets_for_resource` ->
            // `list_permission_filtered_sync_targets_with_conn`) plus a
            // `sync_policies` row for this org/addon - without both, `core.
            // bus_partition_assignment`/`core.bus_topic` ops never queue any
            // outbox targets at all, REGARDLESS of `CoreSyncScope::
            // Organization` (found the hard way: `queue_core_targets` ->
            // `list_sync_targets_for_resource` returns empty without an
            // enabled policy row, mirroring `tests/process_four_node_sync.
            // rs`'s own `SEED_SOURCE`/`SEED_RECEIVER` commands). `sync_profile
            // = "standard"` and `mode = "replicated_by_permission"` are
            // exactly what makes `is_default_core_sync_resource`'s blanket
            // "Organization + Durable -> every trusted sync_node" rule fire
            // for both bus resource kinds, without a per-resource ACL grant.
            tentaflow_core::db::repository::upsert_sync_node_identity(
                db, node_id, public_key, "ed25519", node_id, "server", "trusted", None, "standard",
            )?;
            tentaflow_core::db::repository::upsert_sync_policy(
                db,
                "bus-chaos-core-sync",
                ORG_ID,
                tentaflow_core::sync::core_registry::CORE_SYNC_ADDON_ID,
                None,
                None,
                "replicated_by_permission",
                None,
                None,
                true,
            )?;
            Ok("TRUST".to_string())
        }
        ["CONNECT", node_id, public_key, addr] => {
            let socket_addr = addr.parse::<SocketAddr>()?;
            // Hints first, dial second. `mesh.connect_to_peer_direct`
            // establishes the GENERAL mesh QUIC connection (used for ledger
            // sync push/ack/pull) but does NOT persist an address hint for
            // `IrohMeshManager::connect_bus` (M2's SEPARATE ALPN_BUS dial
            // path, `net/iroh/pairing.rs`'s `load_trusted_contact_hints`) -
            // without this, a leader's `Transport::open_stream(peer)` fails
            // with "brak hintow dla {peer}" even though the general mesh
            // connection is up and `is_trusted` passes. Production populates
            // this table via the real pairing PIN flow
            // (`MeshSecurity::confirm_pairing` writes both); this harness
            // pairs via `TRUST`/`CONNECT` instead, so it stores the hint
            // directly. Storing it BEFORE dialing matters when the peer has
            // just restarted: the dial can legitimately fail while the
            // address it carries is the only correct one anybody has, and
            // the bus reconnect loop needs it either way.
            tentaflow_core::net::iroh::pairing::store_trusted_contact_hints(
                db,
                node_id,
                &tentaflow_core::net::iroh::pairing::PairingContactHints {
                    node_id: node_id.to_string(),
                    public_key_hex: public_key.to_string(),
                    hostname: String::new(),
                    addresses: vec![addr.to_string()],
                    relay_url: String::new(),
                },
            )?;
            mesh.connect_to_peer_direct(node_id, socket_addr).await?;
            wait_connected(mesh, node_id).await?;
            Ok("CONNECT".to_string())
        }
        ["SET_PEER_ENV", node_id, env] => {
            let env = NodeEnvironment::parse(env)
                .ok_or_else(|| anyhow::anyhow!("unknown environment: {env}"))?;
            tentaflow_core::db::repository::set_trusted_node_environment(db, node_id, env)?;
            Ok("SET_PEER_ENV".to_string())
        }
        // An optional last word sets the write guarantee (`majority` or
        // `available`); without it the topic gets the default.
        ["CREATE_TOPIC", org, topic, partitions, rf, acks, durability, guarantee @ ..]
            if guarantee.len() <= 1 =>
        {
            let ctx = harness_ctx(svc, org);
            let ack_guarantee = match guarantee.first() {
                Some(g) => Some(
                    AckGuarantee::parse(g).ok_or_else(|| anyhow::anyhow!("bad guarantee: {g}"))?,
                ),
                None => None,
            };
            let opts = TopicOptions {
                partitions: Some(partitions.parse()?),
                replication_factor: Some(rf.parse()?),
                acks: Some(Acks::parse(acks).ok_or_else(|| anyhow::anyhow!("bad acks: {acks}"))?),
                durability_class: Some(
                    DurabilityClass::parse(durability)
                        .ok_or_else(|| anyhow::anyhow!("bad durability: {durability}"))?,
                ),
                ack_guarantee,
                ..Default::default()
            };
            match svc.create_topic(&ctx, topic, opts) {
                Ok(_) => Ok("CREATE_TOPIC".to_string()),
                Err(tentaflow_core::bus::BusServiceError::TopicAlreadyExists { .. }) => {
                    Ok("CREATE_TOPIC exists".to_string())
                }
                Err(e) => Err(anyhow::anyhow!("create_topic: {e}")),
            }
        }
        ["TOPIC_STATE", org, topic] => {
            let repo =
                tentaflow_core::db::repository::bus_topic_get(db, svc.instance_id(), org, topic)?;
            let rows = tentaflow_core::db::repository::bus_assignment_list_for_topic(
                db,
                svc.instance_id(),
                org,
                topic,
            )?;
            // The incarnation of the row this node holds, `0` without one.
            let generation = repo.as_ref().map_or(0, |row| row.generation);
            Ok(format!(
                "TOPIC_STATE {} {} {generation}",
                u8::from(repo.is_some()),
                rows.len()
            ))
        }
        ["DELETE_TOPIC", org, topic] => {
            svc.delete_topic(&harness_ctx(svc, org), topic, None)
                .map_err(|e| anyhow::anyhow!("delete_topic: {e}"))?;
            Ok("DELETE_TOPIC".to_string())
        }
        ["ASSIGN", org, topic, partition, leader_node_id, replica_csv] => {
            let replicas: Vec<String> = replica_csv.split(',').map(|s| s.to_string()).collect();
            let assignment = PartitionAssignment {
                instance_id: svc.instance_id().to_string(),
                org_id: org.to_string(),
                topic: topic.to_string(),
                partition: partition.parse()?,
                leader_node_id: leader_node_id.to_string(),
                isr: replicas.clone(),
                replicas,
                // Epoch 2, not 1: `BusService::create_topic` already placed
                // the topic at epoch 1 with its creator leading, and
                // `core_materializer::apply_bus_partition_assignment` admits
                // an incoming row only on a strictly higher epoch, or an
                // equal epoch with a lexicographically lower leader id. This
                // is an administrative reassignment on top of create-time
                // placement, so it outranks it by epoch - the same thing a
                // real `transfer_leader` would do.
                leader_epoch: ASSIGN_EPOCH,
                updated_at_ms: now_ms(),
                // The topic's current incarnation, as every real proposer
                // stamps it (`PartitionAssignment::topic_generation`).
                topic_generation: tentaflow_core::db::repository::bus_topic_get(
                    db,
                    svc.instance_id(),
                    org,
                    topic,
                )?
                .ok_or_else(|| anyhow::anyhow!("ASSIGN: topic {topic} not here"))?
                .generation,
                epoch_slots: Default::default(),
            };
            let op_id = assignment_store.propose(&assignment)?;
            // `propose` only appends to the ledger + queues this node's
            // OUTBOX for the OTHER replicas (`queue_core_targets` explicitly
            // skips `target.node_id == self.local_node_id` - a node is
            // never its own sync target). Nothing else applies a locally-
            // authored op back to THIS node's own materialized state: the
            // inbox/materializer path only runs for operations arriving FROM
            // another node - confirmed against `sync/runtime.rs`'s own test
            // helper `author_shared_secret`'s comment ("a real authoring
            // node also materializes its own write"), which calls
            // `core_materializer::apply_core_operation` by hand for exactly
            // this reason. Mirrored here: fetch the operation this node just
            // authored and materialize it locally the SAME way an inbound
            // push would, rather than calling `manager.apply_assignment`
            // directly - a direct call here would make the PROPOSER become
            // Leader (and start dialing followers) immediately, while the
            // other two replicas only discover the assignment up to 1s later
            // via their own poll loop, which was observed to lose the
            // resulting race: the leader's very first Hello to each follower
            // arrives before that follower's registry has the assignment at
            // all (`follower rejected Hello: TopicUnknown`), and the
            // supervisor's reconnect backoff (500 ms doubling to 5 s) can
            // then leave a follower stream down well past a single
            // `publish`'s ack-wait window. Self-materializing (not
            // self-applying) keeps entirely to the SAME 1 s poll-loop
            // cadence for all three nodes, so leader and followers converge
            // together instead of the leader racing ahead.
            let operation = tentaflow_core::sync::runtime::get_operation(op_id)?
                .ok_or_else(|| anyhow::anyhow!("just-authored operation not found in ledger"))?;
            tentaflow_core::sync::core_materializer::apply_core_operation(db, &operation)?;
            Ok("ASSIGN".to_string())
        }
        ["ROLE", org, topic, partition] => {
            let partition: u32 = partition.parse()?;
            let role = svc
                .replication()
                .map(|c| c.role(org, topic, partition))
                .ok_or_else(|| anyhow::anyhow!("no coordinator installed"))?;
            Ok(format!("ROLE {role:?}"))
        }
        // Live in-sync replica set as the LEADER sees it. `ROLE` above only
        // proves a node materialized the assignment locally; membership in
        // the leader's ISR is a later, separate fact (the leader dials each
        // replica and `register_follower` on an accepted Hello moves it in),
        // and `preflight`'s `NotEnoughReplicas` gate reads exactly this set.
        ["ISR", org, topic, partition] => {
            let partition: u32 = partition.parse()?;
            let coordinator = svc
                .replication()
                .ok_or_else(|| anyhow::anyhow!("no coordinator installed"))?;
            match coordinator
                .snapshot(org, Some(topic))
                .partitions
                .into_iter()
                .find(|p| p.topic == *topic && p.partition == partition)
            {
                Some(p) if !p.isr.is_empty() => {
                    Ok(format!("ISR {} {}", p.isr.len(), p.isr.join(",")))
                }
                Some(_) => Ok("ISR 0".to_string()),
                None => Ok("ISR 0".to_string()),
            }
        }
        // The exact gate a quorum publish passes on this node (`preflight`),
        // without writing anything.
        ["PREFLIGHT", org, topic, partition] => {
            let partition: u32 = partition.parse()?;
            let coordinator = svc
                .replication()
                .ok_or_else(|| anyhow::anyhow!("no coordinator installed"))?;
            Ok(
                match coordinator.preflight(org, topic, partition, Acks::Quorum) {
                    Ok(_) => "PREFLIGHT OK".to_string(),
                    Err(e) => format!("PREFLIGHT REFUSED {e}"),
                },
            )
        }
        ["PUBLISH_BATCH", org, topic, n_records, record_bytes] => {
            let n_records: usize = n_records.parse()?;
            let record_bytes: usize = record_bytes.parse()?;
            let ctx = BusCallContext {
                instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(svc.instance_id())
                    .expect("BusService::instance_id() is always a valid BusInstanceId"),
                org_id: org.to_string(),
                actor: Some("chaos-harness".to_string()),
                actor_kind: tentaflow_core::auth::actor::ActorKind::User,
                correlation_id: None,
                origin: "process_three_node_bus_failover".to_string(),
            };
            let records = (0..n_records)
                .map(|_| PublishRecord {
                    key: None,
                    headers: Vec::new(),
                    payload: Bytes::from(vec![0xABu8; record_bytes]),
                    timestamp_ms: now_ms(),
                    schema_id: 0,
                    seq: None,
                })
                .collect();
            let batch = PublishBatch {
                partition: Some(PARTITION),
                producer: None,
                records,
            };
            let started = std::time::Instant::now();
            // `publish` (sync) blocks the calling thread on the partition
            // writer's response (`Partition::append_batch`'s
            // `resp_rx.blocking_recv()`) - fatal when called from a Tokio
            // worker thread ("Cannot block the current thread from within a
            // runtime"), since this handler runs inside the child's async
            // stdin command loop. `publish_async` is the documented async
            // twin for exactly this caller shape.
            let result = svc.publish_async(&ctx, topic, batch).await?;
            let elapsed_us = started.elapsed().as_micros();
            let ack = result
                .partitions
                .first()
                .ok_or_else(|| anyhow::anyhow!("publish returned no partition ack"))?;
            let stats = svc.partition_stats(&ctx, topic, ack.partition)?;
            Ok(format!(
                "PUBLISH_BATCH {} {} {} {}",
                ack.base_offset, ack.accepted, stats.high_watermark, elapsed_us
            ))
        }
        ["STATS", org, topic, partition] => {
            let ctx = BusCallContext {
                instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(svc.instance_id())
                    .expect("BusService::instance_id() is always a valid BusInstanceId"),
                org_id: org.to_string(),
                actor: Some("chaos-harness".to_string()),
                actor_kind: tentaflow_core::auth::actor::ActorKind::User,
                correlation_id: None,
                origin: "process_three_node_bus_failover".to_string(),
            };
            let stats = svc.partition_stats(&ctx, topic, partition.parse()?)?;
            Ok(format!(
                "STATS {} {} {}",
                stats.earliest_offset, stats.high_watermark, stats.log_end_offset
            ))
        }
        ["HASH_LOG", org, topic, partition, upto_offset] => {
            let partition: u32 = partition.parse()?;
            let upto_offset: u64 = upto_offset.parse()?;
            // Read-only: this node's own handle, whatever its role - never
            // the replication provider, which may purge and restamp.
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            let reader = part.open_reader();
            let mut hasher = Sha256::new();
            let mut count: u64 = 0;
            let mut cursor: u64 = 0;
            'outer: loop {
                if cursor >= upto_offset {
                    break;
                }
                let batches = reader
                    .fetch_from_offset(cursor, 4 * 1024 * 1024)
                    .map_err(|e| anyhow::anyhow!("fetch_from_offset: {e}"))?;
                if batches.is_empty() {
                    break;
                }
                let mut advanced = false;
                for view in &batches {
                    for rv in view.records_from(cursor) {
                        let rv = rv.map_err(|e| anyhow::anyhow!("decode record: {e}"))?;
                        let abs_offset = view.header().base_offset + rv.offset_delta as u64;
                        if abs_offset >= upto_offset {
                            break 'outer;
                        }
                        hasher.update(abs_offset.to_le_bytes());
                        if let Some(k) = &rv.key {
                            hasher.update(k);
                        }
                        hasher.update(&rv.payload);
                        count += 1;
                        cursor = abs_offset + 1;
                        advanced = true;
                    }
                }
                if !advanced {
                    break;
                }
            }
            let digest = hasher.finalize();
            Ok(format!("HASH_LOG {} {count}", hex_encode(&digest)))
        }
        // Forgets this node's assignment row of one partition, as if the
        // partition had been added while no assignment store was installed.
        // The ledger keeps the operation; nothing applies it again.
        ["DROP_ASSIGNMENT", org, topic, partition] => {
            let partition: u32 = partition.parse()?;
            let removed = db.write().expect("db lock").execute(
                "DELETE FROM bus_partition_assignments \
                 WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND partition = ?4",
                rusqlite::params![svc.instance_id(), org, topic, partition],
            )?;
            Ok(format!("DROP_ASSIGNMENT {removed}"))
        }
        // This copy's own committed offset next to its high watermark and
        // end: a copy is settled when all three agree.
        ["COMMITTED", org, topic, partition] => {
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition.parse()?)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            Ok(format!(
                "COMMITTED {} {} {}",
                part.committed_offset(),
                part.high_watermark(),
                part.log_end_offset()
            ))
        }
        // The epoch this copy's log ends in, what an election ranks it by.
        ["LOG_EPOCH", org, topic, partition] => {
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition.parse()?)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            Ok(format!("LOG_EPOCH {}", part.log_epoch()))
        }
        // The epoch history of this copy: `<epoch>@<first offset>` for every
        // run of records written in one epoch, in log order.
        ["EPOCHS", org, topic, partition] => {
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition.parse()?)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            let mut runs: Vec<String> = Vec::new();
            let mut current: Option<u32> = None;
            for offset in 0..part.log_end_offset() {
                let epoch = part.epoch_at(offset);
                if current != Some(epoch) {
                    runs.push(format!("{epoch}@{offset}"));
                    current = Some(epoch);
                }
            }
            let runs = if runs.is_empty() {
                "-".to_string()
            } else {
                runs.join(",")
            };
            Ok(format!("EPOCHS {runs}"))
        }
        // `HASH_LOG` over every field of a record: offset, the epoch it was
        // written in, its timestamp, schema, external flag, key, headers and
        // payload, each length-prefixed.
        ["HASH_FULL", org, topic, partition, upto_offset] => {
            let upto_offset: u64 = upto_offset.parse()?;
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition.parse()?)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            let reader = part.open_reader();
            let mut hasher = Sha256::new();
            let mut count: u64 = 0;
            let mut cursor: u64 = 0;
            let field = |hasher: &mut Sha256, bytes: &[u8]| {
                hasher.update((bytes.len() as u64).to_le_bytes());
                hasher.update(bytes);
            };
            'records: while cursor < upto_offset {
                let batches = reader
                    .fetch_from_offset(cursor, 4 * 1024 * 1024)
                    .map_err(|e| anyhow::anyhow!("fetch_from_offset: {e}"))?;
                let mut advanced = false;
                for view in &batches {
                    let header = view.header();
                    for rv in view.records_from(cursor) {
                        let rv = rv.map_err(|e| anyhow::anyhow!("decode record: {e}"))?;
                        let offset = header.base_offset + rv.offset_delta as u64;
                        if offset >= upto_offset {
                            break 'records;
                        }
                        hasher.update(offset.to_le_bytes());
                        hasher.update(part.epoch_at(offset).to_le_bytes());
                        hasher.update(
                            (header.base_timestamp_ms + i64::from(rv.ts_delta_ms)).to_le_bytes(),
                        );
                        hasher.update(rv.schema_id.to_le_bytes());
                        hasher.update([u8::from(rv.external)]);
                        match &rv.key {
                            Some(key) => {
                                hasher.update([1u8]);
                                field(&mut hasher, key);
                            }
                            None => hasher.update([0u8]),
                        }
                        hasher.update((rv.headers.len() as u64).to_le_bytes());
                        for (name, value) in &rv.headers {
                            field(&mut hasher, name);
                            field(&mut hasher, value);
                        }
                        field(&mut hasher, &rv.payload);
                        count += 1;
                        cursor = offset + 1;
                        advanced = true;
                    }
                }
                if !advanced {
                    break;
                }
            }
            Ok(format!(
                "HASH_FULL {} {count}",
                hex_encode(&hasher.finalize())
            ))
        }
        ["DUMP_LOG", org, topic, partition, path] => {
            // Every record of this node's own copy, `<offset> <payload>` per
            // line, whatever its role.
            let part = svc
                .local_partition(&harness_ctx(svc, org), topic, partition.parse()?)
                .map_err(|e| anyhow::anyhow!("partition: {e:?}"))?;
            let reader = part.open_reader();
            let mut out = String::new();
            let mut count: u64 = 0;
            let mut cursor: u64 = 0;
            loop {
                let batches = reader
                    .fetch_from_offset(cursor, 4 * 1024 * 1024)
                    .map_err(|e| anyhow::anyhow!("fetch_from_offset: {e}"))?;
                let mut advanced = false;
                for view in &batches {
                    for rv in view.records_from(cursor) {
                        let rv = rv.map_err(|e| anyhow::anyhow!("decode record: {e}"))?;
                        let offset = view.header().base_offset + rv.offset_delta as u64;
                        out.push_str(&format!(
                            "{offset} {}\n",
                            String::from_utf8_lossy(&rv.payload)
                        ));
                        count += 1;
                        cursor = offset + 1;
                        advanced = true;
                    }
                }
                if !advanced {
                    break;
                }
            }
            std::fs::write(path, out)?;
            Ok(format!("DUMP_LOG {count}"))
        }
        _ => anyhow::bail!("unknown command: {line}"),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

async fn wait_connected(mesh: &IrohMeshManager, node_id: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if mesh.is_connected(node_id).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    anyhow::bail!("mesh peer not connected: {node_id}")
}
