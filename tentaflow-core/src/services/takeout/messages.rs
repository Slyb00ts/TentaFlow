// ===== File: services/takeout/messages.rs - the step that takes the messages of one topic =====
//
// A partition goes into files of a limited size. Each one starts where the one
// before ended, so an interrupted takeout goes on from the last whole file.

use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::run::{Rest, Run};
use super::state::Lost;
use super::tables::Group;
use crate::bus::instance::BusInstanceId;
use crate::bus::{self, BusService, BusServiceError, FetchedRecordMeta};

const PAGE: usize = 4 << 20;
/// A file is closed once it holds this much.
const FILE: u64 = 256 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub instance: String,
    pub org: String,
    pub topic: String,
    /// The ones this server keeps.
    pub partitions: Vec<u32>,
    /// Where they lie, only to know how much there is.
    pub log: PathBuf,
    /// Folder of the topic inside `messages`.
    pub under: String,
}

impl Source {
    pub fn place(&self) -> String {
        format!("{}/{}", Group::Messages.folder(), self.under)
    }
}

/// What the description says about one file with messages.
#[derive(Debug, Serialize, Deserialize)]
struct Part {
    topic: String,
    partition: u32,
    /// Numbers of the first message and of the one after the last.
    first: u64,
    next: u64,
    messages: u64,
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    let place = source.place();
    let service = match BusInstanceId::parse(&source.instance) {
        Ok(id) => run.started(|| bus::instance(&id))?,
        Err(_) => None,
    };
    match service {
        Some(service) => {
            for &partition in &source.partitions {
                one(run, step, source, &place, &service, partition)?;
            }
        }
        None => run.state.miss(step, &place, Lost::NotRunning)?,
    }
    let mut messages = 0;
    run.state.each_file(Some(step), 0, |_, file| {
        messages += serde_json::from_str::<Part>(&file.about)?.messages;
        Ok(())
    })?;
    Ok(json!({
        "folder": place,
        "about": format!("Messages of the topic {}", source.topic),
        "messages": messages,
        // A topic may be kept on several servers at once.
        "repeats": true,
    }))
}

fn one(
    run: &mut Run,
    step: i64,
    of: &Source,
    place: &str,
    service: &BusService,
    partition: u32,
) -> Result<()> {
    let mut pace = run.pace(Rest::Long, None);
    let start = format!("{place}/{partition}-");
    let missing = format!("{place}/{partition}");
    let mut at = match run.state.last_about(&start)? {
        Some(about) => Some(serde_json::from_str::<Part>(&about)?.next),
        None => None,
    };
    let read = |at| {
        service
            .page_for_takeout(&of.org, &of.topic, partition, at, PAGE)
            .map_err(|e| {
                tracing::warn!(topic = of.topic, partition, "takeout: {e}");
                match e {
                    BusServiceError::TopicNotFound { .. } => Lost::Gone,
                    _ => Lost::Unreadable,
                }
            })
    };
    // New messages keep coming; the takeout ends where the topic did when it
    // was reached.
    let mut until = None;
    loop {
        let mut page = match read(at) {
            Ok(page) => page,
            Err(why) => return run.state.miss(step, &missing, why),
        };
        let end = *until.get_or_insert(page.end);
        let first = page.records.first().map_or(page.next, |r| r.offset);
        if first >= end {
            return Ok(());
        }
        let path = format!("{start}{first:020}.jsonl");
        run.show(Group::Messages, &path);
        let mut draft = run.draft()?;
        let mut part = Part {
            topic: of.topic.clone(),
            partition,
            first,
            next: first,
            messages: 0,
        };
        let mut unread = None;
        loop {
            for record in page.records.iter().filter(|record| record.offset < end) {
                let line = line(record)?;
                draft.write_all(&line).map_err(|e| run.blocked(&e))?;
                part.messages += 1;
                pace.beat(line.len())?;
            }
            part.next = page.next.min(end);
            if part.next >= end || draft.size() >= FILE {
                break;
            }
            page = match read(Some(part.next)) {
                Ok(page) => page,
                Err(why) => {
                    unread = Some(why);
                    break;
                }
            };
        }
        at = Some(part.next);
        if part.messages > 0 {
            run.keep(step, Group::Messages, &path, &path, draft, &part)?;
        }
        if let Some(why) = unread {
            return run.state.miss(step, &missing, why);
        }
    }
}

/// One message in one line. Its content is written as JSON when it is JSON, as
/// text when it is text, and as Base64 when it is neither.
fn line(record: &FetchedRecordMeta) -> Result<Vec<u8>> {
    let mut head = Map::new();
    head.insert("number".into(), record.offset.into());
    let time = chrono::DateTime::from_timestamp_millis(record.timestamp_ms).unwrap_or_default();
    let time = time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    head.insert("time".into(), time.into());
    if let Some(key) = &record.key {
        head.insert("key".into(), text(key));
    }
    if !record.headers.is_empty() {
        let headers = record.headers.iter();
        let headers = headers.map(|(name, value)| json!([text(name), text(value)]));
        head.insert("headers".into(), headers.collect());
    }
    if record.schema_id != 0 {
        head.insert("schema".into(), record.schema_id.into());
    }
    let mut line = serde_json::to_vec(&head)?;
    line.pop();
    if serde_json::from_slice::<serde::de::IgnoredAny>(&record.payload).is_ok() {
        // As it was written: a number too long for a program stays whole. Line
        // breaks can only be between its parts.
        line.extend_from_slice(b",\"content\":");
        let breaks = |byte: &u8| {
            if matches!(byte, b'\n' | b'\r') {
                b' '
            } else {
                *byte
            }
        };
        line.extend(record.payload.iter().map(breaks));
    } else if let Ok(text) = std::str::from_utf8(&record.payload) {
        line.extend_from_slice(b",\"text\":");
        serde_json::to_writer(&mut line, text)?;
    } else {
        line.extend_from_slice(b",\"base64\":\"");
        line.extend_from_slice(BASE64.encode(&record.payload).as_bytes());
        line.push(b'"');
    }
    line.extend_from_slice(b"}\n");
    Ok(line)
}

fn text(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => json!({ "base64": BASE64.encode(bytes) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn written(payload: &'static [u8]) -> Value {
        let record = FetchedRecordMeta {
            topic: "wyniki".into(),
            partition: 0,
            offset: 7,
            timestamp_ms: 0,
            key: Some(Bytes::from_static(b"p-1")),
            headers: vec![(Bytes::from_static(b"typ"), Bytes::from_static(b"\xff"))],
            payload: Bytes::from_static(payload),
            schema_id: 0,
        };
        let line = line(&record).unwrap();
        assert_eq!(line.iter().filter(|byte| **byte == b'\n').count(), 1);
        serde_json::from_slice(&line).unwrap()
    }

    #[test]
    fn every_kind_of_message_is_one_line() {
        let json = written(b"{\n  \"wynik\": 12345678901234567890123,\r\n \"opis\": \"a\\nb\"\n}");
        assert_eq!(json["content"]["opis"], "a\nb");
        assert_eq!(json["number"], 7);
        assert_eq!(json["headers"][0][1]["base64"], "/w==");
        assert_eq!(
            written("zwykły tekst\nw dwóch".as_bytes())["text"],
            "zwykły tekst\nw dwóch"
        );
        assert_eq!(written(b"\x00\xff")["base64"], "AP8=");
        assert_eq!(written(b"")["text"], "");
    }
}
