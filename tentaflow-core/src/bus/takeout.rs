// ===== File: bus/takeout.rs - reads the partitions of this node for the takeout of the whole server =====

use super::{
    check_readable_role, fetched_record, map_engine_error, read_bound, read_stable, BusService,
    BusServiceError, FetchedRecordMeta,
};

pub struct Page {
    pub records: Vec<FetchedRecordMeta>,
    /// Where the next page starts.
    pub next: u64,
    /// The end of the partition when this page was read.
    pub end: u64,
}

impl BusService {
    /// The records of one partition from `from` on, or from its first one, in
    /// batches of about `max_bytes`.
    ///
    /// Only the takeout of the whole server calls this, and only an
    /// administrator starts one. It takes all data, so unlike `peek` no rule
    /// hides fields, and one audit entry speaks of the whole takeout instead of
    /// one for every page.
    pub(crate) fn page_for_takeout(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        from: Option<u64>,
        max_bytes: usize,
    ) -> Result<Page, BusServiceError> {
        let cfg = self.topic_config(org_id, topic)?;
        let served_by = check_readable_role(&self.replication_state(), org_id, topic, partition)?;
        let part = self.partition_handle(org_id, topic, partition, &cfg)?;
        read_stable(&part, served_by, || {
            let reader = part.open_reader();
            let end = read_bound(&part, &reader, served_by);
            // Older records may be gone since the page before.
            let earliest = reader.earliest_offset();
            let from = from.unwrap_or(earliest).max(earliest);
            let mut page = Page {
                records: Vec::new(),
                next: from,
                end,
            };
            if from >= end {
                return Ok(page);
            }
            let batches = reader
                .fetch_from_offset(from, max_bytes)
                .map_err(|e| map_engine_error(e, topic, partition))?;
            for view in &batches {
                for record in view.records_from(from) {
                    let record = fetched_record(topic, partition, view, record?);
                    if record.offset >= end {
                        page.next = end;
                        return Ok(page);
                    }
                    page.records.push(record);
                }
                page.next = view.header().next_offset().min(end);
            }
            if batches.is_empty() {
                page.next = end;
            }
            Ok(page)
        })
    }
}
