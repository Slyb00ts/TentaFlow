// =============================================================================
// File: copies.rs - copies of the list of tables, and what they do not know.
//
//       The files in the store are tables only as long as the catalog's
//       database says which file is the present state of which table. A copy of
//       that database goes to the same bucket every day, into a folder the
//       programs' keys do not reach.
//
//       A copy is older than the tables. After it is put back a table shows
//       the state it had then, so the states in the store are compared with
//       the list: what was written later is named, and can be taken over.
//
//       Beside the copies lies the same list in words, for whoever reads the
//       tables with another program and without TentaFlow.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::Arc;

use bytes::Bytes;
use futures::{stream, StreamExt as _};
use serde::{Deserialize, Serialize};
use tentaflow_s3::store::engine::{GetParams, PutParams, SseRequest};
use tentaflow_s3::store::io::{BodyStream, BoxError};
use tentaflow_s3::store::list::{ListEntry, ListParams};
use tentaflow_s3::store::lock::LockRequest;
use tentaflow_s3::store::meta::{ObjectMeta, WriteCond};
use tentaflow_s3::store::Engine;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::catalog::{self, Dropped, Table};
use crate::trouble::{Because, Trouble};

/// The folder of the copies in the bucket of the tables.
pub const FOLDER: &str = "kopie-spisu";
/// The list in words, at the top of the bucket.
pub const WORDS: &str = "spis-tabel.json";
/// Which version of the catalog wrote the copy.
const MADE_BY: &str = "made-by";

/// The bucket of the tables, from inside.
#[derive(Clone)]
pub struct Bucket {
    pub engine: Arc<Engine>,
    pub name: String,
    /// Whose writes these are in the store's journal.
    pub owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    /// Its key in the bucket.
    pub id: String,
    pub made_ms: i64,
    pub bytes: u64,
}

/// A table whose files know more than the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newer {
    pub schema: String,
    pub name: String,
    pub why: Why,
    /// When its last state was written.
    pub written_ms: i64,
    /// When the state the list shows was written. Later than `written_ms`:
    /// people went on from the earlier state, and what they did since is not
    /// in the last one.
    pub shown_ms: Option<i64>,
    /// The file of that state.
    pub state: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The list shows an earlier state.
    Changed,
    /// The state in the list is no longer in the store: the table does not
    /// open.
    Broken,
    /// The list does not have the table.
    Missing,
}

impl Bucket {
    /// Every entry of a listing.
    async fn list(&self, prefix: &str, folders: bool) -> Result<Vec<ListEntry>, Trouble> {
        let mut all = Vec::new();
        let mut marker = None;
        loop {
            let params = ListParams {
                prefix: prefix.to_string(),
                delimiter: folders.then(|| "/".to_string()),
                marker: marker.take(),
                max_keys: 1000,
            };
            let listed = self.engine.list_objects(&self.name, params).await;
            let (_, page) = listed.because("store")?;
            all.extend(page.entries);
            match page.next_marker.filter(|_| page.truncated) {
                Some(next) => marker = Some(next),
                None => return Ok(all),
            }
        }
    }

    async fn folders(&self, prefix: &str) -> Result<Vec<String>, Trouble> {
        let entries = self.list(prefix, true).await?;
        let folder = |e| match e {
            ListEntry::CommonPrefix(p) => Some(p),
            ListEntry::Object(_) => None,
        };
        Ok(entries.into_iter().filter_map(folder).collect())
    }

    /// The copies, the newest first.
    pub async fn copies(&self) -> Result<Vec<Copy>, Trouble> {
        let copy = |e| match e {
            ListEntry::Object(o) => Some(Copy {
                id: o.key,
                made_ms: o.last_modified_ms,
                bytes: o.size,
            }),
            ListEntry::CommonPrefix(_) => None,
        };
        let entries = self.list(&format!("{FOLDER}/"), false).await?;
        let mut copies: Vec<Copy> = entries.into_iter().filter_map(copy).collect();
        copies.sort_by(|a, b| (b.made_ms, &b.id).cmp(&(a.made_ms, &a.id)));
        Ok(copies)
    }

    /// Stores what `dump` writes, if it ends well, and leaves the last `keep`
    /// copies.
    pub async fn store_copy(
        &self,
        dump: Command,
        made_by: &str,
        keep: usize,
    ) -> Result<Copy, Trouble> {
        let now = OffsetDateTime::now_utc();
        let stamp = now.replace_nanosecond(0).unwrap_or(now).format(&Rfc3339);
        let id = format!(
            "{FOLDER}/{}.dump",
            stamp.because("store")?.replace(':', "-")
        );
        let params = self.new_file(ObjectMeta {
            content_type: Some("application/octet-stream".into()),
            user_meta: vec![(MADE_BY.into(), made_by.into())],
            ..Default::default()
        });
        let body = output_of(dump)?;
        let stored = self.engine.put_object(&self.name, &id, body, params).await;
        let stored = stored.because("copy")?;
        for old in self.copies().await?.into_iter().skip(keep.max(1)) {
            let gone = self
                .engine
                .delete_object(&self.name, &old.id, None, false, None);
            if let Err(e) = gone.await {
                tracing::warn!("tables: the old copy {} stays: {e}", old.id);
            }
        }
        Ok(Copy {
            id,
            made_ms: stored.last_modified_ms,
            bytes: stored.size,
        })
    }

    fn new_file(&self, meta: ObjectMeta) -> PutParams {
        PutParams {
            content_length: None,
            content_md5: None,
            checksum: Default::default(),
            meta,
            cond: WriteCond::None,
            lock: LockRequest::default(),
            tags: Vec::new(),
            actor: Some(self.owner.clone()),
            sse: SseRequest::Default,
        }
    }

    /// Writes [`WORDS`]: what the files alone do not say. A renamed table keeps
    /// the folder with its first name, and the files of a dropped one are there
    /// until it can no longer be taken back.
    pub async fn write_words(&self, list: &[Table], dropped: &[Dropped]) -> Result<(), Trouble> {
        let mut tables = Vec::new();
        for table in list {
            // Empty for a table whose files are gone: it stands in the list,
            // and says so.
            let state = catalog::key_of(&table.state, &self.name).ok();
            let folder = state.and_then(folder_of);
            let written = match folder {
                Some(folder) => self.states(folder).await?,
                None => Vec::new(),
            };
            let written = written.iter().find(|s| Some(s.key.as_str()) == state);
            tables.push(InWords {
                collection: &table.schema,
                table: &table.name,
                folder: folder.map(str::to_string),
                last_state: state,
                written_at: written.map(|s| moment(s.written_ms)).transpose()?,
                deleted_at: None,
            });
        }
        let mut folders = HashMap::new();
        if !dropped.is_empty() {
            for t in self.unlisted(list).await? {
                folders.extend(t.id.map(|id| (id, t.folder)));
            }
        }
        let deleted = dropped.iter().map(|d| InWords {
            collection: &d.schema,
            table: &d.name,
            folder: folders.remove(&d.id),
            last_state: None,
            written_at: None,
            deleted_at: Some(&d.at),
        });
        let words = serde_json::json!({
            "about": "Tables in the Apache Iceberg format. last_state is the metadata file \
                      to register or open; the paths are names of files in this bucket.",
            "written_at": moment(OffsetDateTime::now_utc().unix_timestamp() * 1000)?,
            "tables": tables,
            "deleted": deleted.collect::<Vec<_>>(),
        });
        let text = serde_json::to_vec_pretty(&words).because("copy")?;
        let params = self.new_file(ObjectMeta {
            content_type: Some("application/json".into()),
            ..Default::default()
        });
        let body: BodyStream = Box::pin(stream::iter([Ok::<_, BoxError>(Bytes::from(text))]));
        let stored = self.engine.put_object(&self.name, WORDS, body, params);
        stored.await.because("copy").map(|_| ())
    }

    /// Feeds the copy to `restore`.
    pub async fn read_copy(&self, id: &str, mut restore: Command) -> Result<(), Trouble> {
        if !id.starts_with(&format!("{FOLDER}/")) {
            return Err(Trouble::new("no_copy", id));
        }
        let got = self.engine.get_object(&self.name, id, GetParams::default());
        let body = got.await.because("no_copy")?.body;
        let mut body = body.ok_or_else(|| Trouble::new("no_copy", id))?;
        restore
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = restore.spawn().because("docker")?;
        let mut to = child.stdin.take();
        let feed = async move {
            while let (Some(part), Some(to)) = (body.next().await, to.as_mut()) {
                let part = part.map_err(|e| Trouble::new("store", e))?;
                // The program says itself why it stopped reading.
                if to.write_all(&part).await.is_err() {
                    break;
                }
            }
            drop(to);
            Ok::<_, Trouble>(())
        };
        let (fed, ended) = tokio::join!(feed, child.wait_with_output());
        fed?;
        crate::stack::said(&ended.because("docker")?).map(|_| ())
    }

    /// The tables of `list` whose last state in the store is another one, and
    /// the ones the list does not have. `dropped`: ids of tables somebody
    /// dropped on purpose.
    pub async fn newer(
        &self,
        list: &[Table],
        dropped: &HashSet<String>,
    ) -> Result<Vec<Newer>, Trouble> {
        let mut newer = Vec::new();
        for table in list {
            let now = catalog::key_of(&table.state, &self.name).ok();
            let Some(folder) = now.and_then(folder_of) else {
                continue;
            };
            let states = self.states(folder).await?;
            let Some(last) = states.iter().max() else {
                continue;
            };
            let mine = states.iter().find(|s| Some(s.key.as_str()) == now);
            let why = match mine {
                Some(mine) if mine.number >= last.number => continue,
                Some(_) => Why::Changed,
                None => Why::Broken,
            };
            newer.push(Newer {
                shown_ms: mine.map(|s| s.written_ms),
                ..self.entry(&table.schema, &table.name, why, last)
            });
        }
        for t in self.unlisted(list).await? {
            if !t.id.is_some_and(|id| dropped.contains(&id)) {
                newer.push(self.entry(&t.schema, &t.name, Why::Missing, &t.last));
            }
        }
        Ok(newer)
    }

    /// The tables in the store that `list` does not have.
    async fn unlisted(&self, list: &[Table]) -> Result<Vec<Unlisted>, Trouble> {
        let folder = |t: &'_ Table| {
            let key = catalog::key_of(&t.state, &self.name).ok()?;
            folder_of(key).map(str::to_string)
        };
        let listed: HashSet<String> = list.iter().filter_map(folder).collect();
        let mut unlisted = Vec::new();
        for schema in self.folders(&format!("{}/", catalog::FOLDER)).await? {
            for folder in self.folders(&schema).await? {
                let (Some(schema), Some(name)) = (name_in(&schema), name_in(&folder)) else {
                    continue;
                };
                let folder = folder.trim_end_matches('/');
                if listed.contains(folder) {
                    continue;
                }
                if let Some(last) = self.states(folder).await?.into_iter().max() {
                    unlisted.push(Unlisted {
                        id: self.table_id(&last.key).await,
                        folder: folder.to_string(),
                        schema,
                        name,
                        last,
                    });
                }
            }
        }
        Ok(unlisted)
    }

    /// The id in a state of a table, which is the one the catalog has. The
    /// folder does not tell it: Trino gives its folders numbers of its own.
    async fn table_id(&self, state: &str) -> Option<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct State {
            table_uuid: String,
        }
        let got = self
            .engine
            .get_object(&self.name, state, GetParams::default());
        let mut body = got.await.ok()?.body?;
        let mut file = Vec::new();
        while let Some(part) = body.next().await {
            file.extend_from_slice(&part.ok()?);
        }
        let read: State = if file.starts_with(&[0x1f, 0x8b]) {
            serde_json::from_reader(flate2::read::GzDecoder::new(&file[..])).ok()?
        } else {
            serde_json::from_slice(&file).ok()?
        };
        Some(read.table_uuid)
    }

    fn entry(&self, schema: &str, name: &str, why: Why, last: &State) -> Newer {
        Newer {
            schema: schema.to_string(),
            name: name.to_string(),
            why,
            written_ms: last.written_ms,
            shown_ms: None,
            state: format!("s3://{}/{}", self.name, last.key),
        }
    }

    async fn states(&self, folder: &str) -> Result<Vec<State>, Trouble> {
        let state = |e| match e {
            ListEntry::Object(o) => State::read(o.key, o.last_modified_ms),
            ListEntry::CommonPrefix(_) => None,
        };
        let entries = self.list(&format!("{folder}/metadata/"), true).await?;
        Ok(entries.into_iter().filter_map(state).collect())
    }
}

/// A table whose files are there and which the list does not have.
struct Unlisted {
    schema: String,
    /// The one its folder has; it may have been renamed since.
    name: String,
    /// Unknown when its last state does not read.
    id: Option<String>,
    folder: String,
    last: State,
}

/// A table in [`WORDS`].
#[derive(Serialize)]
struct InWords<'a> {
    collection: &'a str,
    /// Its present name; its folder may have an earlier one.
    table: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_state: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    written_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deleted_at: Option<&'a str>,
}

fn moment(ms: i64) -> Result<String, Trouble> {
    let at = OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000));
    at.because("copy")?.format(&Rfc3339).because("copy")
}

/// A file with a state of a table: `<folder>/metadata/00012-<uuid>.metadata.json`,
/// or `.gz.metadata.json`. Two with the same number are two writes that met,
/// and the catalog took one of them; which one, only a later state tells.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    number: u64,
    written_ms: i64,
    key: String,
}

impl State {
    fn read(key: String, written_ms: i64) -> Option<Self> {
        let name = key.rsplit('/').next()?;
        name.strip_suffix(".metadata.json")?;
        let number = name.split_once('-')?.0.parse().ok()?;
        Some(Self {
            number,
            written_ms,
            key,
        })
    }
}

/// The folder of the table whose state is the file `key`.
fn folder_of(key: &str) -> Option<&str> {
    let (folder, _) = key.split_once("/metadata/")?;
    Some(folder)
}

/// The name in the last folder of a path, `tabele/onkologia-<number>/`. Trino
/// writes the number without dashes.
fn name_in(folder: &str) -> Option<String> {
    let last = folder.trim_end_matches('/').rsplit('/').next()?;
    let name = [36, 32].into_iter().find_map(|length| {
        let (name, number) = last.split_at_checked(last.len().checked_sub(length)?)?;
        let whole = number.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        let plain = number.replace('-', "").len() == 32;
        name.strip_suffix('-')
            .filter(|n| whole && plain && !n.is_empty())
    })?;
    Some(urlencoding::decode(name).ok()?.into_owned())
}

/// What a program writes, as the body of an upload. A program that fails fails
/// the upload, so nothing cut short is stored.
fn output_of(mut c: Command) -> Result<BodyStream, Trouble> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = c.spawn().because("docker")?;
    let mut out = child.stdout.take();
    let (to, mut from) = tokio::sync::mpsc::channel::<Result<Bytes, BoxError>>(8);
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 256 * 1024];
        while let Some(out) = out.as_mut() {
            match out.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => {
                    if to
                        .send(Ok(Bytes::copy_from_slice(&buffer[..n])))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    let _ = to.send(Err(e.into())).await;
                    return;
                }
            }
        }
        let ended = match child.wait_with_output().await {
            Ok(ended) => crate::stack::said(&ended),
            Err(e) => Err(Trouble::new("docker", e)),
        };
        if let Err(t) = ended {
            let _ = to.send(Err(t.into())).await;
        }
    });
    Ok(Box::pin(stream::poll_fn(move |cx| from.poll_recv(cx))))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;
    use tentaflow_s3::store::EngineConfig;
    use tentaflow_s3::{Principal, StaticPlatform};

    const BUCKET: &str = "tables";
    const SCHEMA: &str = "tabele/onkologia-0190b9b0-0000-7000-8000-000000000001";

    async fn bucket(dir: &std::path::Path) -> Bucket {
        let keys: [(String, String); 0] = [];
        let platform = StaticPlatform::new(keys, None).unwrap();
        let engine = Engine::open(EngineConfig::new(dir), Arc::new(platform)).unwrap();
        let owner = Principal {
            owner_id: "tables-owner".into(),
            ..Default::default()
        };
        engine.create_bucket(BUCKET, &owner, false).await.unwrap();
        Bucket {
            engine,
            name: BUCKET.into(),
            owner: "tables-owner".into(),
        }
    }

    /// The folder Trino gives to a table.
    fn folder(name: &str) -> String {
        format!("{SCHEMA}/{name}-4dd85b6c88e64b1cb5bb9ce204b40240")
    }

    /// A state of the table `id`, packed as the catalog writes it.
    async fn put(bucket: &Bucket, folder: &str, number: u32, id: &str) -> String {
        let key = format!("{folder}/metadata/{number:05}-a.gz.metadata.json");
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        write!(packed, r#"{{"format-version":2,"table-uuid":"{id}"}}"#).unwrap();
        let file = Bytes::from(packed.finish().unwrap());
        let body: BodyStream = Box::pin(stream::iter([Ok::<_, BoxError>(file)]));
        let params = bucket.new_file(ObjectMeta::default());
        let stored = bucket.engine.put_object(BUCKET, &key, body, params).await;
        stored.unwrap();
        key
    }

    fn table(name: &str, state: &str) -> Table {
        Table {
            schema: "onkologia".into(),
            name: name.into(),
            state: format!("s3://{BUCKET}/{state}"),
        }
    }

    async fn words(bucket: &Bucket) -> serde_json::Value {
        let got = bucket
            .engine
            .get_object(BUCKET, WORDS, GetParams::default());
        let mut body = got.await.unwrap().body.unwrap();
        let mut text = Vec::new();
        while let Some(part) = body.next().await {
            text.extend_from_slice(&part.unwrap());
        }
        serde_json::from_slice(&text).unwrap()
    }

    /// Somebody with the files alone finds every table, under its present
    /// name, and does not take a dropped one for one that is there.
    #[tokio::test]
    async fn the_list_in_words_names_the_last_state_of_every_table() {
        let dir = tempfile::tempdir().unwrap();
        let bucket = bucket(&dir.path().canonicalize().unwrap()).await;
        let (renamed, dropped) = (folder("pomiary"), folder("stara"));
        put(&bucket, &renamed, 0, "id-1").await;
        let last = put(&bucket, &renamed, 1, "id-1").await;
        put(&bucket, &dropped, 0, "id-2").await;

        let list = [table("wyniki", &last), table("zepsuta", "")];
        let gone = Dropped {
            id: "id-2".into(),
            schema: "onkologia".into(),
            name: "stara".into(),
            at: "2026-12-23T10:00:00Z".into(),
        };
        bucket.write_words(&list, &[gone]).await.unwrap();

        let told = words(&bucket).await;
        let first = &told["tables"][0];
        assert_eq!(first["table"], "wyniki");
        assert_eq!(first["folder"], renamed.as_str());
        assert_eq!(first["last_state"], last.as_str());
        assert!(first["written_at"].is_string());
        assert_eq!(told["tables"][1]["table"], "zepsuta");
        assert!(told["tables"][1].get("last_state").is_none());
        assert_eq!(told["tables"].as_array().unwrap().len(), 2);
        assert_eq!(told["deleted"][0]["folder"], dropped.as_str());
        assert_eq!(told["deleted"][0]["deleted_at"], "2026-12-23T10:00:00Z");
    }
    /// After an older copy is put back: who wrote since, and what appeared
    /// since. What somebody dropped on purpose does not come back by itself.
    #[tokio::test]
    async fn the_store_tells_what_an_older_list_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let bucket = bucket(&dir.path().canonicalize().unwrap()).await;
        let mut old = Vec::new();
        for (n, name) in ["ta-sama", "zmieniona"].into_iter().enumerate() {
            old.push(put(&bucket, &folder(name), 0, &format!("id-{n}")).await);
        }
        put(&bucket, &folder("zmieniona"), 1, "id-1").await;
        put(&bucket, &folder("nowa"), 0, "id-2").await;
        put(&bucket, &folder("usunieta"), 3, "id-3").await;
        // From Spark, which leaves the folder to the catalog.
        let spark = format!("{SCHEMA}/z%20sparka-0190b9b0-0000-7000-8000-00000000000a");
        put(&bucket, &spark, 0, "id-4").await;

        let list = [table("ta-sama", &old[0]), table("zmieniona", &old[1])];
        let dropped = HashSet::from(["id-3".to_string()]);
        let found = bucket.newer(&list, &dropped).await.unwrap();
        let mut found: Vec<_> = found.iter().map(|n| (n.name.as_str(), n.why)).collect();
        found.sort_by_key(|f| f.0);
        let wanted = [
            ("nowa", Why::Missing),
            ("z sparka", Why::Missing),
            ("zmieniona", Why::Changed),
        ];
        assert_eq!(found, wanted);
    }
}
