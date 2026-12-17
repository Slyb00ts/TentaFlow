// ===== File: metrics/traffic/mod.rs - calls, sizes and durations per key, mergeable across nodes =====
//
// What the TentaBus statistics screen shows: how many calls, how many bytes and
// how long, per topic, subscription, flow, flow step and bridge route. Hot paths
// record into lock-free cells (`recorder`); the histograms (`hist`) are what makes
// a percentile of several nodes and several minutes computable. `service` dumps
// the counters once a minute into the node's own file (`store`), `query` answers
// from it, and `settings` says where the history goes and how long it is kept.
// With the history in PostgreSQL `ship` moves the file's rows to the shared
// tables of `pg`, and `status` says how that goes.

pub mod cluster;
pub mod hist;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod pg;
pub mod query;
pub mod recorder;
pub mod service;
pub mod settings;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod ship;
pub mod status;
pub mod store;

pub use query::{
    Totals, TrafficFilter, TrafficPoint, TrafficQuery, TrafficResult, TrafficRow, TrafficSource,
};
pub use recorder::{enabled, recorder, set_enabled, SizeTally, StatsCell, TrafficKind};
pub use settings::{PgBridgeRef, StatsStorage, TrafficSettings};
pub use status::{ShipAlarm, ShipState, ShipStatus};
pub use store::StatsStore;

/// Separates the parts of a statistics subject (`topic`, `group`; `flow_id`,
/// `node_id`; `bridge_id`, `route_id`). A unit separator cannot occur in an id,
/// unlike `/`, so a subject always splits back into the parts it was built from.
pub const SUBJECT_SEP: char = '\u{1f}';

/// Builds a subject from its parts. A separator inside a part is replaced, so
/// the result cannot be misread.
pub fn subject(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push(SUBJECT_SEP);
        }
        out.extend(part.chars().map(|c| if c == SUBJECT_SEP { '?' } else { c }));
    }
    out
}

/// [`subject`] of parts that are already owned strings.
pub fn join_subject(parts: &[String]) -> String {
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    subject(&parts)
}

/// The parts of a subject built by [`subject`].
pub fn split_subject(subject: &str) -> Vec<String> {
    subject.split(SUBJECT_SEP).map(str::to_string).collect()
}

/// The most bytes a flow binding takes: the subject is part of the primary key
/// of the shared history, whose index entries PostgreSQL limits to about 2.7
/// KB. A flow whose bus topics do not fit is counted with an empty binding,
/// which shows its rows like rows counted before flows were bound: to an org
/// admin who reads every topic only.
const MAX_BINDING_BYTES: usize = 1536;

/// What a flow or step measurement is bound to: the topics of the bus nodes of
/// the definition that ran, per instance, as JSON (`{"instance":["topic",
/// ...]}`, sorted, each once). It is the third part of the subject of the flow
/// and step keys, so who may see a measurement is decided by the topics the
/// run read, not by what the flow reads now. JSON escapes control characters,
/// so the binding never holds [`SUBJECT_SEP`].
pub fn flow_binding<'a>(refs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut topics: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for (instance, topic) in refs {
        topics.entry(instance).or_default().insert(topic);
    }
    match serde_json::to_string(&topics) {
        Ok(json) if json.len() <= MAX_BINDING_BYTES => json,
        _ => String::new(),
    }
}

/// The `(instance, topic)` pairs of a binding made by [`flow_binding`];
/// `None` for anything else (a row counted before flows were bound, a flow
/// whose topics did not fit).
pub fn binding_refs(binding: &str) -> Option<Vec<(String, String)>> {
    let topics: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(binding).ok()?;
    Some(
        topics
            .into_iter()
            .flat_map(|(instance, topics)| {
                topics
                    .into_iter()
                    .map(move |topic| (instance.clone(), topic))
            })
            .collect(),
    )
}

/// The subject of a flow or step key without its binding: its first two
/// parts, which is what the console shows a row and asks a series by.
/// `None` for the other kinds and for a subject that has no binding.
pub fn without_binding(kind: TrafficKind, subject: &str) -> Option<&str> {
    if !matches!(kind, TrafficKind::Flow | TrafficKind::Step) {
        return None;
    }
    let (second, _) = subject.match_indices(SUBJECT_SEP).nth(1)?;
    Some(&subject[..second])
}

/// Microseconds since `since`, saturating.
#[inline]
pub fn elapsed_us(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Whether a pull read got as far as its topic: it worked, or it failed for a
/// reason that only a read of an existing topic by a caller let in can have.
/// Everything else (no such topic, no right, a malformed group name, a limit)
/// is counted under `__other`, so nobody can fill the recorder with names of
/// their own choosing.
fn reached_its_topic(error: &crate::bus::BusServiceError) -> bool {
    use crate::bus::BusServiceError as E;
    matches!(
        error,
        E::OffsetOutOfRange { .. }
            | E::GroupPaused { .. }
            | E::NotLeader { .. }
            | E::PartitionUnavailable { .. }
            | E::PartitionPoisoned { .. }
            | E::ForwardOutcomeUnknown { .. }
            | E::KeyNeedsTopicWideRule { .. }
            | E::FieldPolicyChanged { .. }
            | E::FieldPolicyPayloadMalformed { .. }
    )
}

/// The cell of a pull read: its own (`topic`, `group`) when the read named a
/// topic it reached, `__other` otherwise.
fn fetch_cell(
    instance_id: &str,
    org_id: &str,
    topic: Option<&str>,
    group: &str,
) -> std::sync::Arc<StatsCell> {
    match topic {
        Some(topic) => recorder().cell(
            TrafficKind::Fetch,
            instance_id,
            org_id,
            &subject(&[topic, group]),
        ),
        None => recorder().other_cell(TrafficKind::Fetch, instance_id, org_id),
    }
}

/// Records one pull read (REST, addon) of `topic` by `group`. `work_us` is the
/// time the read took without the time it waited for data (see
/// [`measure_pull`]); `None` when that cannot be told. `sizes` are the payloads
/// of the records it returned, or the error that failed it. `topic` is `None`
/// for a read that names no single topic.
pub fn record_pull(
    instance_id: &str,
    org_id: &str,
    topic: Option<&str>,
    group: &str,
    work_us: Option<u64>,
    sizes: Result<impl Iterator<Item = u64>, &crate::bus::BusServiceError>,
) {
    if !enabled() {
        return;
    }
    let topic = topic.filter(|_| {
        sizes
            .as_ref()
            .map_or_else(|e| reached_its_topic(e), |_| true)
    });
    let cell = fetch_cell(instance_id, org_id, topic, group);
    match sizes {
        Ok(sizes) => {
            let mut pulled = PulledTopic::default();
            sizes.for_each(|size| pulled.add(size));
            cell.record_sizes(&pulled.sizes);
            cell.record_call(pulled.records, pulled.bytes, work_us, false);
        }
        Err(_) => cell.record_call(0, 0, work_us, true),
    }
}

/// What one fetch returned from one topic.
#[derive(Default)]
pub struct PulledTopic {
    sizes: SizeTally,
    records: u64,
    bytes: u64,
}

impl PulledTopic {
    pub fn add(&mut self, size: u64) {
        self.sizes.add(size);
        self.records += 1;
        self.bytes += size;
    }
}

/// Records one fetch that returned records of several topics. It is one call
/// with one duration, counted under the topic with the most records; the other
/// topics get only their records, bytes and sizes.
pub fn record_pull_topics(
    instance_id: &str,
    org_id: &str,
    group: &str,
    work_us: Option<u64>,
    topics: &[(&str, PulledTopic)],
) {
    if !enabled() {
        return;
    }
    let primary = (0..topics.len()).max_by_key(|i| topics[*i].1.records);
    for (i, (topic, pulled)) in topics.iter().enumerate() {
        let cell = fetch_cell(instance_id, org_id, Some(topic), group);
        cell.record_sizes(&pulled.sizes);
        if Some(i) == primary {
            cell.record_call(pulled.records, pulled.bytes, work_us, false);
        } else {
            cell.record_records(pulled.records, pulled.bytes);
        }
    }
}

thread_local! {
    /// What the pull read running on this thread has waited for data so far, and
    /// whether part of its wait happened out of sight (on another node).
    static PULL_WAIT: std::cell::Cell<(u64, bool)> = const { std::cell::Cell::new((0, false)) };
}

/// A read that polls for data calls this for every pause it makes.
pub fn note_pull_wait(waited: std::time::Duration) {
    let micros = u64::try_from(waited.as_micros()).unwrap_or(u64::MAX);
    PULL_WAIT.with(|wait| {
        let (sum, hidden) = wait.get();
        wait.set((sum.saturating_add(micros), hidden));
    });
}

/// A read that handed the waiting to another node calls this: its time has a
/// wait in it that this node cannot measure.
pub fn note_pull_wait_hidden() {
    PULL_WAIT.with(|wait| wait.set((wait.get().0, true)));
}

/// Runs a pull read and returns how long it took without the time it waited
/// for data to arrive: the work, which is what the statistics show. `None` when
/// the read waited somewhere that was not seen. The read must run on this
/// thread (`block_in_place`, not `spawn_blocking`).
pub fn measure_pull<T>(read: impl FnOnce() -> T) -> (T, Option<u64>) {
    PULL_WAIT.with(|wait| wait.set((0, false)));
    let started = std::time::Instant::now();
    let out = read();
    let total = elapsed_us(started);
    let (waited, hidden) = PULL_WAIT.with(|wait| wait.replace((0, false)));
    (out, (!hidden).then(|| total.saturating_sub(waited)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A binding names each topic once, in one order whatever the order of the
    /// nodes, reads back as the pairs it was made of, and never holds the
    /// separator of the subject; one too long for the key is empty.
    #[test]
    fn a_flow_binding_is_canonical_and_reads_back() {
        let one = flow_binding([("inst", "b"), ("inst", "a"), ("inst", "b")]);
        let other = flow_binding([("inst", "a"), ("inst", "b")]);
        assert_eq!(one, other);
        assert_eq!(
            binding_refs(&one).unwrap(),
            [
                ("inst".to_string(), "a".to_string()),
                ("inst".to_string(), "b".to_string())
            ]
        );
        assert!(binding_refs(&flow_binding([])).unwrap().is_empty());
        let odd = flow_binding([("inst", "with\u{1f}separator")]);
        assert!(!odd.contains(SUBJECT_SEP));
        assert_eq!(binding_refs(&odd).unwrap()[0].1, "with\u{1f}separator");
        let many: Vec<String> = (0..200).map(|n| format!("topic-{n:04}")).collect();
        assert_eq!(flow_binding(many.iter().map(|t| ("inst", t.as_str()))), "");
        assert_eq!(binding_refs(""), None);
        assert_eq!(binding_refs("manual"), None);
    }

    /// The console shows a flow or a step by its first two parts.
    #[test]
    fn a_subject_without_its_binding_is_its_first_two_parts() {
        let bound = subject(&["flow-1", "manual", "{\"inst\":[\"a\"]}"]);
        assert_eq!(
            without_binding(TrafficKind::Flow, &bound),
            Some(subject(&["flow-1", "manual"]).as_str())
        );
        assert_eq!(
            without_binding(TrafficKind::Step, &bound),
            Some(subject(&["flow-1", "manual"]).as_str())
        );
        assert_eq!(
            without_binding(TrafficKind::Flow, &subject(&["flow-1", "manual"])),
            None
        );
        assert_eq!(without_binding(TrafficKind::BridgeOut, &bound), None);
    }
}
