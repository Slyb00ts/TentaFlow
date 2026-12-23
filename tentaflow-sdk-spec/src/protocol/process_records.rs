// ============ File: process_records.rs - records of an addon's `[[process_form]]` ============
//
// Core keeps the records and lets a process steer them. The addon hears the
// newest state of each record through its `on_process_record` export and may
// open a record for one of its own objects with `process_record_put_v1`.

use minicbor::{Decode, Encode};

use super::control::CborMap;

/// `on_process_record(in_ptr, in_len) -> i32`: 0 = taken; any other code asks
/// Core to bring the state again later.
pub const PROCESS_RECORD_EXPORT: &str = "on_process_record";

wire_enum! {
    /// `Plain`: no process is bound to the form. `Ready`: the process waits for
    /// its start. `Halted`: the case stopped on an error somebody has to look at.
    pub enum ProcessRecordState {
        Plain = 0 => "plain",
        Ready = 1 => "ready",
        Running = 2 => "running",
        Halted = 3 => "halted",
        Completed = 4 => "completed",
        Cancelled = 5 => "cancelled",
    }
}

/// The newest state of one record. States in between may never be delivered,
/// and the same state may come twice.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ProcessRecord {
    #[n(0)]
    pub form_id: String,
    #[n(1)]
    pub record_id: String,
    /// The addon's own key, when the addon opened the record.
    #[n(2)]
    pub external_key: Option<String>,
    #[n(3)]
    pub title: String,
    /// Every field of the form that has a value, by field id.
    #[n(4)]
    pub values: CborMap,
    #[n(5)]
    pub stage: Option<String>,
    #[n(6)]
    pub state: ProcessRecordState,
    /// User id of the author.
    #[n(7)]
    pub author: String,
    #[n(8)]
    pub revision: u64,
}

/// Input of `process_record_put_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ProcessRecordPutInput {
    #[n(0)]
    pub form_id: String,
    /// The addon's key of the object the record is about. While its record is
    /// open, a repeated call answers with that record and changes nothing; once
    /// the case ended, it opens a new one.
    #[n(1)]
    pub external_key: String,
    #[n(2)]
    pub values: CborMap,
}

/// Output of `process_record_put_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ProcessRecordPutOutput {
    #[n(0)]
    pub record_id: String,
}

/// Input of `process_record_get_v1`, answered with a [`ProcessRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ProcessRecordGetInput {
    #[n(0)]
    pub form_id: String,
    #[n(1)]
    pub external_key: String,
}
