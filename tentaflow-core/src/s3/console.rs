// =============================================================================
// File: s3/console.rs - a person at the console as a client of the S3 API.
//
//       Whatever the console does with files is an S3 request of the person
//       who asked, signed with a key of theirs and served on the bucket's
//       home node by the service every client gets. So the rights, policies,
//       locks, quotas, events and the access log are the same as for a
//       program with that person's key, and there is one rule to keep right.
//
//       The key has the kind `console`. It is made when first needed, has the
//       person's own rights and nothing more, is replaced every month, never
//       leaves the nodes of the instance and is not shown as one of the
//       person's keys. The links the console gives out are signed with it as
//       well: a link stops working with the rights of the person who made it,
//       with their account, and after seven days at the latest.
// =============================================================================

use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use futures::{StreamExt as _, TryStreamExt as _};
use http_body_util::BodyExt as _;
use parking_lot::Mutex;
use quick_xml::events::Event;
use tentaflow_protocol::s3::S3NodeSettings;
use tentaflow_s3::authz::Question;
use tentaflow_s3::local::{Answer, Expected, LocalClient};
use tentaflow_s3::policy::Facts;
use tentaflow_s3::search::{self, Query};
use tentaflow_s3::sign::{Unsigned, MAX_LINK_SECS};
use tentaflow_s3::store::fields::Described;
use tentaflow_s3::store::keeping::Kept;
use tentaflow_s3::store::lock::BucketConfig;
use tentaflow_s3::store::meta::Expects;
use tentaflow_s3::store::states::VersionState;
use zeroize::Zeroizing;

use super::{cluster, keys};
use crate::crypto::SettingsCipher;
use crate::db::repository::s3 as repo;
use crate::db::DbPool;

/// `s3_access_keys.kind` of these keys.
pub const KIND: &str = "console";

const DAY_MS: i64 = 24 * 3600 * 1000;
/// A key signs for this long; then a new one takes over.
const SIGNS_MS: i64 = 30 * DAY_MS;
/// It lives longer by the longest link, and a day for clocks that differ.
const LIVES_MS: i64 = SIGNS_MS + MAX_LINK_SECS as i64 * 1000 + DAY_MS;

/// `Host` of the requests made here; links name the real one.
const HERE: &str = "console";
/// The words of a refusal; a file is not read to its end to learn why.
const REFUSAL_BYTES: usize = 64 * 1024;

/// The body of a file while it is read.
pub type FileBody = futures::stream::BoxStream<'static, std::io::Result<bytes::Bytes>>;

/// The person's key on this node, made when there is none to sign with.
pub(super) fn signing_key(
    db: &DbPool,
    cipher: &Arc<SettingsCipher>,
    instance_id: &str,
    org_id: &str,
    user_id: &str,
) -> Result<(String, Zeroizing<String>)> {
    // Two requests of one person at once make one key.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock();
    let now = chrono::Utc::now().timestamp_millis();
    let mine: Vec<_> = repo::s3_keys_of_user(db, instance_id, KIND, user_id)?
        .into_iter()
        .filter(|k| k.org_id == org_id)
        .collect();
    for key in mine.iter().rev() {
        let signs = key.status == "active"
            && key.created_at <= now
            && now - key.created_at < SIGNS_MS
            && key.expires_at.is_some_and(|e| e > now);
        if !signs {
            continue;
        }
        // A key another node made signs here as soon as its secret arrived.
        let Some(sealed) = repo::s3_secret_get(db, &key.access_key_id)? else {
            continue;
        };
        let context = repo::secret_context(instance_id, org_id, &key.access_key_id);
        match cipher.decrypt_bound(&sealed.encrypted_secret, &context) {
            Ok(opened) if opened.bound => {
                return Ok((key.access_key_id.clone(), Zeroizing::new(opened.value)))
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("s3 console key {}: {e:#}", key.access_key_id),
        }
    }
    let node = super::local_node_id();
    for old in mine {
        if old.expires_at.is_some_and(|e| e <= now) {
            repo::s3_key_delete(db, &old.access_key_id, Some(user_id), Some(&node))?;
        }
    }
    let (row, secret) = keys::create_console(
        db,
        cipher,
        instance_id,
        org_id,
        user_id,
        now + LIVES_MS,
        &node,
    )?;
    Ok((row.access_key_id, secret))
}

/// A person's requests about one bucket of this node. While it lives, a stop
/// of the instance waits as it does for a client's request.
pub struct Person {
    client: LocalClient,
    /// Where links point to.
    base: String,
    host: String,
    _guest: cluster::Guest,
}

/// A whole file read for a person, or why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whole {
    Read(Vec<u8>),
    Refused(Refused),
    /// Larger than the reader takes.
    TooLarge,
}

/// An answer that refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub status: u16,
    /// The S3 error code; empty when the answer carries none (HEAD).
    pub code: String,
    /// The refused thing is a deletion.
    pub delete_marker: bool,
}

impl Person {
    /// `bucket`: its name and id, when this node keeps it. `None` = the
    /// instance does not run on this node.
    pub fn open(
        db: &DbPool,
        cipher: &Arc<SettingsCipher>,
        instance_id: &str,
        org_id: &str,
        user_id: &str,
        bucket: Option<(String, String)>,
    ) -> Result<Option<Self>> {
        let Some(guest) = super::guest(instance_id) else {
            return Ok(None);
        };
        let run = guest.running().clone();
        let (access_key, secret) = signing_key(db, cipher, instance_id, org_id, user_id)?;
        let name = crate::mesh::node_info_collector::local_hostname();
        let base = public_base(&run.settings, &run.endpoint, &name);
        let host = url::Url::parse(&base)
            .ok()
            .and_then(|u| {
                let name = u.host_str()?.to_string();
                Some(match u.port() {
                    Some(p) => format!("{name}:{p}"),
                    None => name,
                })
            })
            .ok_or_else(|| anyhow!("the address {base} has no host"))?;
        Ok(Some(Self {
            client: LocalClient {
                service: run.service.clone(),
                engine: run.engine.clone(),
                access_key,
                secret,
                region: run.settings.region.clone(),
                agent: "TentaFlow console".into(),
                bucket,
            },
            base,
            host,
            _guest: guest,
        }))
    }

    pub async fn send(
        &self,
        call: Unsigned<'_>,
        body: String,
    ) -> tentaflow_s3::Result<std::result::Result<Answer, Refused>> {
        self.send_if(call, body, None).await
    }

    /// [`Self::send`] for files that still are what the person saw:
    /// `PreconditionFailed` when they are not.
    pub async fn send_if(
        &self,
        call: Unsigned<'_>,
        body: String,
        expected: Option<Expected>,
    ) -> tentaflow_s3::Result<std::result::Result<Answer, Refused>> {
        self.answered(call, body.into_bytes(), expected).await
    }

    /// The person's request with a body of any bytes, as [`Self::send_if`].
    async fn answered(
        &self,
        call: Unsigned<'_>,
        body: Vec<u8>,
        expected: Option<Expected>,
    ) -> tentaflow_s3::Result<std::result::Result<Answer, Refused>> {
        let call = Unsigned { host: HERE, ..call };
        let answer = self.client.send(&call, body, expected).await?;
        let xml = || Xml::parse(&answer.body).ok();
        // An operation that answers before it is done may still fail in the
        // body of a 200.
        let failed = !answer.ok()
            || (answer
                .header("content-type")
                .is_some_and(|t| t.ends_with("/xml"))
                && answer.body.len() < 16 * 1024
                && xml().is_some_and(|x| x.name == "Error"));
        if !failed {
            return Ok(Ok(answer));
        }
        Ok(Err(Refused {
            status: answer.status,
            code: xml()
                .and_then(|x| x.text_of("Code").map(str::to_string))
                .unwrap_or_default(),
            delete_marker: answer.header("x-amz-delete-marker").as_deref() == Some("true"),
        }))
    }

    /// The requests go for a program of the person's, named so in the access log, and
    /// not for the console: a flow whose block they let use the bucket.
    pub fn on_behalf_of(mut self, program: String) -> Self {
        self.client.agent = program.into();
        self
    }

    /// Writes a whole file in place of one of that name.
    pub async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: Vec<u8>,
    ) -> tentaflow_s3::Result<std::result::Result<(), Refused>> {
        let call = Unsigned {
            method: "PUT",
            bucket,
            key: Some(key),
            ..Default::default()
        };
        Ok(self.answered(call, body, None).await?.map(|_| ()))
    }

    /// Reads a whole file of at most `largest` bytes. The body is not held longer than
    /// that: a larger one ends the reading.
    pub async fn get(&self, bucket: &str, key: &str, largest: u64) -> tentaflow_s3::Result<Whole> {
        let call = Unsigned {
            method: "GET",
            bucket,
            key: Some(key),
            ..Default::default()
        };
        let (size, mut body) = match self.open_file(call).await? {
            Ok(file) => file,
            Err(refused) => return Ok(Whole::Refused(refused)),
        };
        if size.is_some_and(|size| size > largest) {
            return Ok(Whole::TooLarge);
        }
        let mut read = Vec::new();
        while let Some(part) = body.next().await {
            let part =
                part.map_err(|e| tentaflow_s3::Error::Internal(format!("reading a file: {e}")))?;
            if (read.len() + part.len()) as u64 > largest {
                return Ok(Whole::TooLarge);
            }
            read.extend_from_slice(&part);
        }
        Ok(Whole::Read(read))
    }

    /// [`Self::send`] of a request whose answer is a file of any length: its
    /// length, when the answer tells it, and its body, read as it is taken.
    pub async fn open_file(
        &self,
        call: Unsigned<'_>,
    ) -> tentaflow_s3::Result<std::result::Result<(Option<u64>, FileBody), Refused>> {
        let call = Unsigned { host: HERE, ..call };
        let answer = self.client.open(&call).await?;
        let status = answer.status().as_u16();
        let header = |name: &str| {
            let value = answer.headers().get(name)?;
            Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
        };
        if (200..300).contains(&status) {
            let length = header("content-length").and_then(|l| l.parse().ok());
            let body = answer.into_body().into_data_stream();
            return Ok(Ok((length, body.map_err(std::io::Error::other).boxed())));
        }
        let delete_marker = header("x-amz-delete-marker").as_deref() == Some("true");
        let words = http_body_util::Limited::new(answer.into_body(), REFUSAL_BYTES);
        let words = words
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        Ok(Err(Refused {
            status,
            code: Xml::parse(&words)
                .ok()
                .and_then(|x| x.text_of("Code").map(str::to_string))
                .unwrap_or_default(),
            delete_marker,
        }))
    }

    /// Whether the person may run the operation on the file.
    pub async fn may(
        &self,
        operation: &str,
        bucket: &str,
        key: Option<&str>,
        version_id: Option<&str>,
    ) -> tentaflow_s3::Result<bool> {
        self.client
            .may(Question {
                operation,
                bucket: Some(bucket),
                key,
                facts: Facts {
                    version_id: version_id.map(str::to_string),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
    }

    /// Whether the person may list the versions of the file. A listing is
    /// asked about by its prefix, so whoever has rights to one folder only
    /// may list there.
    pub async fn may_list_versions(&self, bucket: &str, key: &str) -> tentaflow_s3::Result<bool> {
        self.client
            .may(Question {
                operation: "ListObjectVersions",
                bucket: Some(bucket),
                list_prefix: Some(key),
                facts: Facts {
                    prefix: Some(key.to_string()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
    }

    /// The bucket's id and settings; `None` = it is gone.
    pub async fn settings(
        &self,
        bucket: &str,
    ) -> tentaflow_s3::Result<Option<(String, Arc<BucketConfig>)>> {
        let read = self.client.engine.bucket_settings(bucket);
        self.client.bound(read).await
    }

    /// The states of these versions, or of the files' current ones.
    pub async fn states(
        &self,
        bucket: &str,
        asked: Vec<(String, Option<String>)>,
    ) -> tentaflow_s3::Result<Vec<Option<VersionState>>> {
        let read = self.client.engine.version_states(bucket, asked);
        self.client.bound(read).await
    }

    /// The version of the file a write made, and whether it is the latest.
    pub async fn version_written(
        &self,
        bucket: &str,
        key: &str,
        write_id: &str,
    ) -> tentaflow_s3::Result<Option<(String, bool)>> {
        let engine = &self.client.engine;
        let read = engine.versions_written(bucket, key, vec![write_id.to_string()]);
        Ok(self.client.bound(read).await?.pop().flatten())
    }

    /// The request that searches the buckets of this node.
    pub async fn search_call(&self, query: &Query) -> tentaflow_s3::Result<Unsigned<'static>> {
        let mut params = query.to_params();
        if let Some(place) = query.after {
            let sealed = search::seal(&self.client.engine, place).await?;
            params.push(("after".into(), sealed));
        }
        Ok(Unsigned {
            method: "GET",
            bucket: search::PATH.trim_start_matches('/'),
            query: params,
            ..Default::default()
        })
    }

    /// Changes the description of a version, for whoever may write the file
    /// ([`Self::may`]); the id of the version it was.
    pub async fn describe(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
        set: Vec<(String, Option<String>)>,
        who: String,
        expects: Option<Expects>,
    ) -> tentaflow_s3::Result<String> {
        let version_id = version_id.map(str::to_string);
        let engine = &self.client.engine;
        let write = engine.describe_object(bucket, key, version_id, set, Some(who), expects);
        self.client.bound(write).await
    }

    /// How long the current version of a file stays; `None` when this is no
    /// such version or the cleanup rules decide.
    pub async fn kept(
        &self,
        bucket: &str,
        key: &str,
        version_id: &str,
    ) -> tentaflow_s3::Result<Option<Kept>> {
        let read = self.client.engine.kept(bucket, key, version_id);
        self.client.bound(read).await
    }

    /// How the description of a file changed, the newest first.
    pub async fn described(
        &self,
        bucket: &str,
        key: &str,
        limit: usize,
    ) -> tentaflow_s3::Result<Vec<Described>> {
        let read = self.client.engine.object_described(bucket, key, limit);
        self.client.bound(read).await
    }

    /// A link that makes this request for whoever has it.
    pub fn link(
        &self,
        call: Unsigned<'_>,
        now_ms: i64,
        ttl_secs: u32,
    ) -> tentaflow_s3::Result<String> {
        let call = Unsigned {
            host: &self.host,
            ..call
        };
        let path = self.client.signer().presign(&call, now_ms, ttl_secs)?;
        Ok(format!("{}{path}", self.base))
    }
}

/// The address clients use for a node, without a slash at the end: the one in
/// its settings, or the one it listens on (`endpoint`). A listener on every
/// address has none of its own; the node's `name` stands in for it.
pub fn public_base(settings: &S3NodeSettings, endpoint: &str, name: &str) -> String {
    if let Some(url) = settings.public_url.as_deref().filter(|u| !u.is_empty()) {
        return url.trim_end_matches('/').to_string();
    }
    let unspecified = endpoint
        .strip_prefix("https://")
        .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
        .filter(|a| a.ip().is_unspecified());
    match unspecified {
        Some(a) => {
            let name = match name {
                "" | "unknown" => "localhost",
                name => name,
            };
            format!("https://{name}:{}", a.port())
        }
        None => endpoint.to_string(),
    }
}

/// An element of an S3 answer. Names are without their namespace.
#[derive(Debug, Default)]
pub struct Xml {
    pub name: String,
    pub text: String,
    pub children: Vec<Xml>,
}

impl Xml {
    pub fn parse(body: &[u8]) -> Result<Self> {
        let mut reader = quick_xml::Reader::from_reader(body);
        let mut stack = vec![Xml::default()];
        let name = |n: quick_xml::name::QName<'_>| {
            String::from_utf8_lossy(n.local_name().as_ref()).into_owned()
        };
        loop {
            let event = reader.read_event().context("S3 answer")?;
            let text = match event {
                Event::Start(s) => {
                    stack.push(Xml {
                        name: name(s.name()),
                        ..Default::default()
                    });
                    continue;
                }
                Event::Empty(s) => {
                    let leaf = Xml {
                        name: name(s.name()),
                        ..Default::default()
                    };
                    if let Some(top) = stack.last_mut() {
                        top.children.push(leaf);
                    }
                    continue;
                }
                Event::End(_) => {
                    let done = stack.pop().context("S3 answer: a stray closing tag")?;
                    stack
                        .last_mut()
                        .context("S3 answer: a stray closing tag")?
                        .children
                        .push(done);
                    continue;
                }
                Event::Text(t) => t.decode()?.into_owned(),
                Event::CData(t) => t.decode()?.into_owned(),
                Event::GeneralRef(r) => match r.resolve_char_ref()? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_predefined_entity(&r.decode()?)
                        .context("S3 answer: an unknown entity")?
                        .to_string(),
                },
                Event::Eof => break,
                _ => continue,
            };
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&text);
            }
        }
        stack
            .pop()
            .and_then(|mut doc| doc.children.pop())
            .context("S3 answer: no document")
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Xml> {
        self.children.iter().filter(move |c| c.name == name)
    }

    pub fn text_of(&self, name: &str) -> Option<&str> {
        self.children
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.text.as_str())
    }

    pub fn is_true(&self, name: &str) -> bool {
        self.text_of(name) == Some("true")
    }
}

/// Text inside an element of a request. A line break would otherwise be read
/// back as another one.
pub fn escape(text: &str) -> String {
    quick_xml::escape::escape(text).replace('\r', "&#13;")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names with the characters XML and the listing encode come back as they
    /// were, also when the reader hands the text over in pieces.
    #[test]
    fn an_answer_reads_back_names_with_special_characters() {
        let body = format!(
            "<?xml version=\"1.0\"?><R xmlns=\"http://s3/\"><Key>{}</Key><E/><K><V>1</V></K>\
             <K><V>2</V></K><T>true</T></R>",
            escape("a & <b>\r \"ż\" 'x'")
        );
        let x = Xml::parse(body.as_bytes()).unwrap();
        assert_eq!(x.name, "R");
        assert_eq!(x.text_of("Key"), Some("a & <b>\r \"ż\" 'x'"));
        assert_eq!(x.text_of("E"), Some(""));
        let v: Vec<_> = x.all("K").filter_map(|k| k.text_of("V")).collect();
        assert_eq!(v, ["1", "2"]);
        assert!(x.is_true("T") && !x.is_true("E"));
        assert!(Xml::parse(b"<R><a></R>").is_err());
    }

    #[test]
    fn links_name_the_address_clients_use() {
        let mut s = super::super::default_settings("/v".into());
        let base = |s: &S3NodeSettings, e: &str| public_base(s, e, "wezel-1");
        assert_eq!(base(&s, "https://10.1.2.3:9000"), "https://10.1.2.3:9000");
        assert_eq!(base(&s, "https://0.0.0.0:9000"), "https://wezel-1:9000");
        s.public_url = Some("https://s3.example/".into());
        assert_eq!(base(&s, "https://0.0.0.0:9000"), "https://s3.example");
    }
}
