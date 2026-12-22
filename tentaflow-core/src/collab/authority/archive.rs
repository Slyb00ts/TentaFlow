// ============ File: collab/authority/archive.rs - Bind archive operations to a live, authenticated storage stream ============

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{ensure, Result};
use iroh::endpoint::{RecvStream, SendStream};
use minicbor::{Decode, Encode};
use parking_lot::Mutex;
use tentaflow_protocol::{
    AddonDocumentPayload as File, AddonDocumentUploadAbortRequest, AddonDocumentUploadChunkRequest,
    AddonFileReadRequest, MessageBody, ProtocolError,
};
use tentaflow_sdk_spec::{FileArchiveAction as Action, FileArchiveArgs, FileArchiveOutput};

use super::{receive, send_bytes, Operation, Remote, Request, SEND_TIMEOUT};
use crate::addon::files::{access, archive::Owner, FileError};
use crate::addon::host_functions::{abi_helpers::PayloadKind, sql};
use crate::collab::hooks;
use crate::db::DbPool;
use crate::mesh::cbor;
use crate::routing::router::Router;

// Only authenticated streams may request the larger limit for an inline
// document. Session headers stay subject to the room handshake limit.
pub(super) const FRAME_MAX: usize = PayloadKind::Archive.max_bytes() + 4096;

#[derive(Encode, Decode)]
pub(super) enum Command {
    #[n(0)]
    File(#[cbor(n(0), with = "minicbor::bytes")] Vec<u8>),
    #[n(1)]
    Execute {
        #[n(0)]
        panel: String,
        #[n(1)]
        epoch: u64,
        #[n(2)]
        action: Action,
        #[n(3)]
        args: FileArchiveArgs,
    },
}

#[derive(Encode, Decode)]
pub(super) enum Answer {
    #[n(0)]
    File(#[cbor(n(0), with = "minicbor::bytes")] Vec<u8>),
    #[n(1)]
    Output(#[n(0)] FileArchiveOutput),
    #[n(2)]
    Refused(#[n(0)] FileError),
}

#[derive(Clone, Hash, Eq, PartialEq)]
struct Key {
    connection: u64,
    org: String,
    addon: String,
    user: String,
    store: String,
}

type ArchiveStream = (SendStream, RecvStream);

struct Channel {
    route: Remote,
    stream: tokio::sync::Mutex<Option<ArchiveStream>>,
}

struct Binding {
    channel: Arc<Channel>,
    uploads: HashMap<String, Instant>,
    downloads: HashMap<String, Instant>,
    expires: Instant,
}

fn bindings() -> &'static Mutex<HashMap<Key, Binding>> {
    static BINDINGS: OnceLock<Mutex<HashMap<Key, Binding>>> = OnceLock::new();
    BINDINGS.get_or_init(Default::default)
}

pub(crate) fn release_connection(connection: u64) {
    bindings().lock().retain(|k, _| k.connection != connection);
}

pub(crate) fn expire() {
    bindings().lock().retain(|_, b| b.expires > Instant::now());
}

impl Key {
    fn channel(&self, route: Remote) -> Arc<Channel> {
        let mut map = bindings().lock();
        let now = Instant::now();
        if let Some(b) = map.get(self) {
            if b.expires > now && b.channel.route.peer == route.peer && b.channel.route.current() {
                return b.channel.clone();
            }
        }
        let channel = Arc::new(Channel {
            route,
            stream: tokio::sync::Mutex::new(None),
        });
        map.insert(
            self.clone(),
            Binding {
                channel: channel.clone(),
                uploads: HashMap::new(),
                downloads: HashMap::new(),
                expires: now + access::GRANT_TTL,
            },
        );
        channel
    }

    fn exchange(
        &self,
        channel: &Arc<Channel>,
        command: Command,
        remember: impl FnOnce(&mut Binding, &Answer),
    ) -> Result<Answer, FileError> {
        sql::run_async(async {
            // Publish the reply or invalidate the binding before releasing
            // the stream. A queued upload must never reopen a failed session.
            let mut io = channel
                .route
                .while_connected(SEND_TIMEOUT, async { Ok(channel.stream.lock().await) })
                .await
                .map_err(|_| FileError::RemoteStorage)?;
            {
                let mut map = bindings().lock();
                let binding = map
                    .get_mut(self)
                    .filter(|b| Arc::ptr_eq(&b.channel, channel))
                    .ok_or(FileError::NotFound)?;
                binding.expires = Instant::now() + access::GRANT_TTL;
            }
            let result = channel.send(self, command, &mut io).await;
            let mut map = bindings().lock();
            let binding = map
                .get_mut(self)
                .filter(|b| Arc::ptr_eq(&b.channel, channel))
                .ok_or(FileError::NotFound)?;
            let Ok(answer) = result else {
                map.remove(self);
                return Err(FileError::RemoteStorage);
            };
            binding.expires = Instant::now() + access::GRANT_TTL;
            remember(binding, &answer);
            match answer {
                Answer::Refused(error) => Err(error),
                other => Ok(other),
            }
        })
    }
}

impl Channel {
    async fn send(
        &self,
        key: &Key,
        command: Command,
        io: &mut Option<ArchiveStream>,
    ) -> Result<Answer> {
        self.route
            .while_connected(SEND_TIMEOUT, async {
                let (mut send, mut recv) = match io.take() {
                    Some(stream) => stream,
                    None => {
                        self.route
                            .connect(&Request {
                                org: key.org.clone(),
                                addon: key.addon.clone(),
                                user: key.user.clone(),
                                operation: Operation::Archive {
                                    store: key.store.clone(),
                                },
                            })
                            .await?
                    }
                };
                let bytes = minicbor::to_vec(command)?;
                ensure!(bytes.len() <= FRAME_MAX, "archive request too large");
                send_bytes(&mut send, &bytes).await?;
                let reply = receive(&mut recv, FRAME_MAX).await?;
                ensure!(self.route.current(), "archive route changed");
                *io = Some((send, recv));
                Ok(reply)
            })
            .await
    }
}

pub(crate) fn execute(
    owner: &Owner,
    route: Remote,
    action: Action,
    args: FileArchiveArgs,
) -> Result<FileArchiveOutput, FileError> {
    let key = Key {
        connection: owner.connection,
        org: owner.org.clone(),
        addon: owner.addon.clone(),
        user: owner.user.clone(),
        store: owner.store.clone(),
    };
    let channel = key.channel(route);
    let command = Command::Execute {
        panel: owner.panel.clone(),
        epoch: owner.epoch,
        action,
        args,
    };
    let answer = key.exchange(&channel, command, |binding, answer| {
        if action == Action::Finish {
            if let Answer::Output(output) = answer {
                binding.downloads.retain(|_, time| *time > Instant::now());
                binding
                    .downloads
                    .insert(output.handle.clone(), binding.expires);
            }
        }
    })?;
    match answer {
        Answer::Output(out) => Ok(out),
        _ => Err(FileError::Invalid),
    }
}

type Response = Result<MessageBody, ProtocolError>;

fn request(key: &Key, channel: Arc<Channel>, request: File) -> Response {
    use super::files::{denied, response};
    let read = matches!(request, File::FileReadRequest(_));
    if !hooks::exports().is_some_and(|exports| {
        exports
            .permitted(
                &key.addon,
                &key.org,
                &key.user,
                &[if read { "file.read" } else { "file.write" }],
            )
            .unwrap_or(false)
    }) {
        return Err(denied());
    }
    let bytes = cbor::encode(&request).map_err(|_| denied())?;
    let result = key.exchange(
        &channel,
        Command::File(bytes),
        |binding, answer| match &request {
            File::UploadChunkRequest(chunk)
                if chunk.seq + 1 == chunk.total_chunks || matches!(answer, Answer::Refused(_)) =>
            {
                binding.uploads.remove(&chunk.upload_id);
            }
            File::UploadAbortRequest(abort) => {
                binding.uploads.remove(&abort.upload_id);
            }
            _ => {}
        },
    );
    match result {
        Ok(Answer::File(bytes)) => response(&request, &bytes),
        Err(_) if read => Err(crate::dispatch::addon_files::not_found()),
        Err(FileError::RemoteStorage) => Err(denied()),
        Err(error) => Err(crate::dispatch::addon_document_upload::file_error(error)),
        _ => Err(denied()),
    }
}

pub(crate) fn upload(
    connection: u64,
    user: &str,
    org: &str,
    store: &str,
    route: Remote,
    chunk: &AddonDocumentUploadChunkRequest,
) -> Response {
    let key = Key {
        connection,
        org: org.into(),
        addon: chunk.addon_id.clone(),
        user: user.into(),
        store: store.into(),
    };
    let channel = key.channel(route);
    {
        let mut map = bindings().lock();
        let b = map.get_mut(&key).ok_or_else(super::files::denied)?;
        b.uploads.retain(|_, e| *e > Instant::now());
        if b.uploads.len() >= crate::addon::files::store::MAX_PENDING_PER_INSTANCE
            && !b.uploads.contains_key(&chunk.upload_id)
        {
            return Err(super::files::denied());
        }
        b.uploads
            .insert(chunk.upload_id.clone(), Instant::now() + access::GRANT_TTL);
    }
    request(&key, channel, File::UploadChunkRequest(chunk.clone()))
}

fn find(
    connection: u64,
    user: &str,
    org: &str,
    matches: impl Fn(&Key, &Binding) -> bool,
) -> Option<(Key, Arc<Channel>)> {
    let now = Instant::now();
    bindings()
        .lock()
        .iter()
        .find(|(k, b)| {
            k.connection == connection
                && k.user == user
                && k.org == org
                && b.expires > now
                && matches(k, b)
        })
        .map(|(key, b)| (key.clone(), b.channel.clone()))
}

pub(crate) fn abort(
    connection: u64,
    user: &str,
    org: &str,
    abort: &AddonDocumentUploadAbortRequest,
) -> Option<Response> {
    let (key, channel) = find(connection, user, org, |key, b| {
        key.addon == abort.addon_id
            && b.uploads
                .get(&abort.upload_id)
                .is_some_and(|e| *e > Instant::now())
    })?;
    Some(request(
        &key,
        channel,
        File::UploadAbortRequest(abort.clone()),
    ))
}

pub(crate) fn download(
    connection: u64,
    user: &str,
    org: &str,
    db: &DbPool,
    router: &Arc<Router>,
    read: &AddonFileReadRequest,
) -> Option<Response> {
    let (key, channel) = find(connection, user, org, |_, b| {
        b.downloads
            .get(&read.grant)
            .is_some_and(|e| *e > Instant::now())
    })?;
    let valid = crate::addon::storage_sql::get_addon_pool(org, &key.addon)
        .and_then(|pool| pool.file_store(&key.store))
        .is_some_and(|decl| {
            matches!(
                sql::storage_authority(db, Some(router), org, &key.addon, &decl.table, ""),
                sql::StorageAuthority::Remote(peer, _) if peer == channel.route.peer
            )
        });
    if !valid {
        return Some(Err(super::files::denied()));
    }
    let response = request(&key, channel, File::FileReadRequest(read.clone()));
    if !matches!(&response, Ok(MessageBody::AddonDocumentBody(File::FileReadResponse(result)))
        if read.offset.saturating_add(result.bytes.len() as u64) < result.size)
    {
        if let Some(b) = bindings().lock().get_mut(&key) {
            b.downloads.remove(&read.grant);
        }
    }
    Some(response)
}
