// ============ File: evidence.rs - Tie the records a flow run was given to an immutable version in the data catalogue. ============

use super::{
    privacy::{self, Extent},
    ConsumerHandle, FetchedRecordMeta,
};
use crate::compliance::{
    governance::{
        catalog::{self, Source},
        discovery,
        jobs::Trace,
        policy, Error, Result,
    },
    privacy::installed_detector,
};
use crate::db::DbPool;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tentaflow_protocol::compliance::{MessageRange, MessagesRead, TaskInput};

/// Apart from `bus_input`, the messages as they came in before the anonymization of a protected
/// topic: a flow reads what the topic holds, through the field rules of its service account.
pub(crate) const KIND: &str = "bus_records";
const CONTENT: Extent = Extent {
    whole: "full_text",
    part: "text_size_limit",
};
/// Partitions named by the evidence of one use, whose size the catalogue bounds. The manifest of
/// the version names every one.
const SELECTED_RANGES: usize = 32;
const MAX_SOURCE_VERSION: usize = 1024;

/// The records one flow run was given. Only the reactor makes it, from the consumer that fetched
/// them: `envelope.meta` names them too, but every node of the run can write there.
#[derive(Clone)]
pub struct Records(Arc<Batch>);

struct Batch {
    org: String,
    instance: String,
    topic: String,
    /// `None` when the consumer does not hold the partition the records name.
    topic_created_at_ms: Option<i64>,
    group: String,
    /// In partition and offset order, so a repeated delivery is the same version whichever
    /// partition the fetch began with.
    records: Vec<FetchedRecordMeta>,
    /// Every model call of the run asks for the same version.
    registered: parking_lot::Mutex<Option<TaskInput>>,
}

/// Lineage is printed in debug output, and the records are message content.
impl std::fmt::Debug for Records {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Records")
            .field("topic", &self.0.topic)
            .field("count", &self.0.records.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for Records {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Records {}

impl Records {
    /// `group` is the name the flow's author gave, without the namespace of the service account.
    pub(super) fn read(
        handle: &ConsumerHandle,
        topic: &str,
        group: &str,
        records: &[FetchedRecordMeta],
    ) -> Self {
        let mut records = records.to_vec();
        records.sort_by_key(|r| (r.partition, r.offset));
        let topic_created_at_ms = records.first().and_then(|first| {
            handle
                .partitions
                .iter()
                .find(|p| p.topic == first.topic && p.partition == first.partition)
                .map(|p| p.topic_created_at_ms)
        });
        Self(Arc::new(Batch {
            org: handle.org_id.clone(),
            instance: handle.instance_id.clone(),
            topic: topic.to_owned(),
            topic_created_at_ms,
            group: group.to_owned(),
            records,
            registered: parking_lot::Mutex::new(None),
        }))
    }

    /// The catalogue version of these records, entered on the first model call of the run: a run
    /// that calls no model leaves no trace of what it read. A repeated delivery finds the version
    /// of the first one.
    pub(crate) fn register(&self, db: &DbPool, trace: &Trace) -> Result<TaskInput> {
        let batch = &*self.0;
        if trace.org != batch.org {
            return Err(Error::Denied);
        }
        // Held over the check, so parallel branches of the run wait for it instead of repeating it.
        let mut registered = batch.registered.lock();
        let mut input = match registered.take() {
            Some(known) => known,
            None => batch.enter(db)?,
        };
        if input.assessment_id.is_none() {
            batch.assess(db, trace, &input)?;
        }
        // A person may have decided since the previous call.
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        input = catalog::input(
            &conn,
            &batch.org,
            &input.asset_id,
            &input.version_id,
            &input.selection,
        )?;
        *registered = Some(input.clone());
        Ok(input)
    }
}

/// Offsets one partition gave: the first, the last and how many.
type Range = (u32, u64, u64, u64);

/// What a list says of a selection made by [`Batch::enter`]. The consumer group and the digest in
/// it are for the evidence of one task only.
pub(crate) fn messages(selection: &str) -> Option<MessagesRead> {
    #[derive(serde::Deserialize)]
    struct Selection {
        records: u64,
        partitions: usize,
        ranges: Vec<Range>,
    }
    let read: Selection = serde_json::from_str(selection).ok()?;
    let range = match read.ranges[..] {
        [(partition, first, last, count)]
            if read.partitions == 1
                && last
                    .checked_sub(first)
                    .is_some_and(|gap| Some(gap) == count.checked_sub(1)) =>
        {
            Some(MessageRange {
                partition,
                first,
                last,
            })
        }
        _ => None,
    };
    Some(MessagesRead {
        count: read.records,
        range,
    })
}

/// All that somebody without the right to the catalogue is told of such a selection: that messages
/// were read. How many, which ones and by whom is kept back here as it is in every list. `None`
/// for a selection of another kind.
pub(crate) fn closed(selection: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Selection {
        kind: String,
    }
    let read: Selection = serde_json::from_str(selection).ok()?;
    (read.kind == KIND).then(|| serde_json::json!({ "kind": KIND }).to_string())
}

impl Batch {
    fn ranges(&self) -> Vec<Range> {
        let mut ranges: Vec<Range> = Vec::new();
        for r in &self.records {
            match ranges.last_mut() {
                Some((partition, _, last, count)) if *partition == r.partition => {
                    *last = r.offset;
                    *count += 1;
                }
                _ => ranges.push((r.partition, r.offset, r.offset, 1)),
            }
        }
        ranges
    }

    /// Covers what a run can read of a record. Headers are left out: no run is given them.
    fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for r in &self.records {
            hash.update(r.partition.to_le_bytes());
            hash.update(r.offset.to_le_bytes());
            hash.update(r.timestamp_ms.to_le_bytes());
            hash.update(r.schema_id.to_le_bytes());
            hash.update([u8::from(r.key.is_some())]);
            for part in [r.key.as_ref(), Some(&r.payload)].into_iter().flatten() {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part);
            }
        }
        hex::encode(hash.finalize())
    }

    fn enter(&self, db: &DbPool) -> Result<TaskInput> {
        // A topic made again under the same name starts its offsets anew.
        let created = self.topic_created_at_ms.ok_or(Error::Missing)?;
        let ranges = self.ranges();
        let digest = self.digest();
        let mut place = ranges
            .iter()
            .map(|(partition, first, last, _)| format!("{partition}:{first}-{last}"))
            .collect::<Vec<_>>()
            .join(",");
        if place.len() > MAX_SOURCE_VERSION {
            place.clone_from(&digest);
        }
        let mut input = catalog::register(
            db,
            &self.org,
            Source {
                kind: KIND,
                namespace: &self.instance,
                native_id: &format!("{}@{created}", self.topic),
                name: &self.topic,
                owner: None,
                source_version: &place,
                digest: &digest,
                manifest: &serde_json::json!({"records":self.records.len(),"partitions":ranges}),
            },
        )?;
        let named = &ranges[..ranges.len().min(SELECTED_RANGES)];
        input.selection = serde_json::json!({
            "kind":KIND,
            "group":self.group,
            "records":self.records.len(),
            "partitions":ranges.len(),
            "ranges":named,
            "sha256":digest,
        })
        .to_string();
        Ok(input)
    }

    /// Without a decision about what was read, every job of the flow stays "unknown" however clean
    /// its messages are. The policy that has every model call checked has these read as well.
    fn assess(&self, db: &DbPool, trace: &Trace, input: &TaskInput) -> Result<()> {
        let mode = {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            policy::current(&conn, &trace.org)?.0
        };
        if !policy::examines(&mode, true) || installed_detector().is_none() {
            return Ok(());
        }
        let mut text = String::new();
        for r in &self.records {
            if let Some(key) = &r.key {
                let key = String::from_utf8_lossy(key);
                if !privacy::random_uuid(&key) {
                    text.push_str(&key);
                    text.push('\n');
                }
            }
            // Escapes hide letters from the detector, and the flow gets the decoded values.
            match serde_json::from_slice::<serde_json::Value>(&r.payload) {
                Ok(value) => text.push_str(&value.to_string()),
                Err(_) => text.push_str(&String::from_utf8_lossy(&r.payload)),
            }
            text.push('\n');
        }
        let end = text.floor_char_boundary(discovery::MAX_TEXT);
        let whole = end == text.len();
        let checked =
            privacy::examined(db, trace, "privacy.input", input, &CONTENT, whole, |scan| {
                for window in discovery::windows(&text[..end]) {
                    scan.scan(window)?;
                }
                Ok(())
            });
        match checked {
            Err(error @ (Error::Unavailable | Error::Invalid(_))) => {
                tracing::warn!(topic = %self.topic, %error, "the records read by a flow stay unassessed");
                Ok(())
            }
            other => other,
        }
    }
}
