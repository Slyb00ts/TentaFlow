// ============ File: collab/authority/mod.rs - Ordered mesh sessions for documents held on a storage authority ============

pub(crate) mod archive;
mod client;
mod files;
pub(crate) mod panel;
mod server;

use std::time::Duration;

use anyhow::{ensure, Result};
use iroh::endpoint::{RecvStream, SendStream};
use minicbor::{Decode, Encode};
use tentaflow_sdk_spec::{
    CollabApplyInput, CollabApplyOutput, CollabFrame, CollabOpenInput, TraceId,
};

use crate::addon::host_functions::cbor_io::decode_cbor_exact;
use crate::addon::knowledge::panel::{KnowledgeReply, KnowledgeRequest};
use crate::addon::knowledge::source::{SourceReply, SourceRequest};
use crate::db::{repository, DbPool};

pub use client::Remote;
pub(super) use client::{close_matching, reserve, Relay};
pub(crate) use files::{abort_attachment, read_attachment, upload_attachment};
pub(super) use server::Grant;
pub(crate) use server::{authorize_actor, serve, KnowledgePeer};

const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
const RECHECK: Duration = Duration::from_secs(1);
const HEADER_MAX: usize = 8 * 1024 * 1024;

#[derive(Encode, Decode)]
#[cbor(map)]
struct Request {
    #[n(0)]
    org: String,
    #[n(1)]
    addon: String,
    #[n(2)]
    user: String,
    #[n(3)]
    operation: Operation,
}

#[derive(Encode, Decode)]
enum Operation {
    #[n(0)]
    Open {
        #[n(0)]
        panel: String,
        #[n(1)]
        epoch: u64,
        #[n(2)]
        browser: bool,
        #[n(3)]
        input: CollabOpenInput,
    },
    #[n(1)]
    Apply {
        #[n(0)]
        id: TraceId,
        #[n(1)]
        input: CollabApplyInput,
    },
    #[n(2)]
    Recheck {
        #[n(0)]
        doc: String,
    },
    #[n(3)]
    Attachment {
        #[n(0)]
        doc: String,
        #[n(1)]
        handle: u64,
        #[cbor(n(2), with = "minicbor::bytes")]
        payload: Vec<u8>,
    },
    #[n(4)]
    Observe {
        #[n(0)]
        panel: String,
        #[n(1)]
        collections: Vec<String>,
    },
    #[n(5)]
    ProjectNotes {
        #[n(0)]
        source: String,
        #[n(1)]
        project: String,
        #[n(2)]
        after: String,
    },
    #[n(6)]
    IndexShares(#[n(0)] tentaflow_sdk_spec::protocol::knowledge::KnowledgeShareApplyInput),
    #[n(7)]
    KnowledgeView {
        #[n(0)]
        input: tentaflow_sdk_spec::protocol::knowledge::KnowledgeViewInput,
        #[n(1)]
        projects: Vec<String>,
    },
    #[n(8)]
    Knowledge {
        #[n(0)]
        input: KnowledgeRequest,
        #[n(1)]
        projects: Vec<String>,
    },
    #[n(9)]
    Source {
        #[n(0)]
        input: SourceRequest,
        #[n(1)]
        projects: Vec<String>,
    },
    #[n(10)]
    Archive {
        #[n(0)]
        store: String,
    },
}

const PROJECT_PAGE: usize = 256;

/// No bodies, private folders, grants or index data cross the gateway.
#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct LinkedNote {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub author: String,
    #[n(3)]
    pub updated_ms: i64,
}

// Audio remains local to the authenticated recording connection. Its
// completion must reach the authority before the browser's subsequent edit.
#[derive(Encode, Decode)]
enum RoomCommand {
    #[n(0)]
    Frame(#[n(0)] CollabFrame),
    #[n(1)]
    Dictated(#[n(0)] u64),
}

#[derive(Encode, Decode)]
enum Reply {
    #[n(0)]
    Applied(#[n(0)] CollabApplyOutput),
    #[n(1)]
    Rechecked(#[n(0)] u32),
    #[n(2)]
    Denied,
    #[n(3)]
    TooLarge,
    #[n(4)]
    Busy,
    #[n(5)]
    Attachment(#[cbor(n(0), with = "minicbor::bytes")] Vec<u8>),
    #[n(6)]
    ProjectNotes(#[n(0)] Vec<LinkedNote>),
    #[n(7)]
    Indexed,
    #[n(8)]
    Knowledge(#[n(0)] KnowledgeReply),
    #[n(9)]
    Source(#[n(0)] SourceReply),
}

pub(crate) fn same_environment(db: &DbPool, peer: &str) -> Result<bool> {
    let local = crate::services::environment::try_node_environment(db)?;
    Ok(repository::get_trusted_node_environment(db, peer)?.is_some_and(|remote| remote == local))
}

async fn send_bytes(stream: &mut SendStream, bytes: &[u8]) -> Result<()> {
    let length = u32::try_from(bytes.len())?.to_be_bytes();
    tokio::time::timeout(SEND_TIMEOUT, async {
        stream.write_all(&length).await?;
        stream.write_all(bytes).await
    })
    .await??;
    Ok(())
}

async fn read_bytes(stream: &mut RecvStream, max: usize) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let len = u32::from_be_bytes(length) as usize;
    ensure!((1..=max).contains(&len), "invalid room frame size");
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn receive<T: for<'a> Decode<'a, ()>>(stream: &mut RecvStream, max: usize) -> Result<T> {
    let bytes = read_bytes(stream, max).await?;
    decode_cbor_exact(&bytes).map_err(|_| anyhow::anyhow!("invalid room frame"))
}

// A separate stream and virtual connection per document prevent cross-room
// delivery. Part has no handle, so frames are reassembled before translation.
pub(super) fn handle_id(frame: &mut CollabFrame) -> Option<&mut u64> {
    use CollabFrame::*;
    match frame {
        Join { handle, .. }
        | Update { handle, .. }
        | Presence { handle, .. }
        | Leave { handle }
        | Flush { handle }
        | ApplyMarkdown { handle, .. }
        | Transcribe { handle, .. }
        | ReadAttachment { handle, .. }
        | FetchImage { handle, .. }
        | GetSource { handle }
        | InsertMarkdown { handle, .. }
        | ListVersions { handle, .. }
        | GetVersion { handle, .. }
        | MarkVersion { handle, .. }
        | RestoreVersion { handle, .. }
        | PreviewMarkdown { handle, .. }
        | Hello { handle, .. }
        | RemoteUpdate { handle, .. }
        | Saved { handle, .. }
        | PeerPresence { handle, .. }
        | PresenceGone { handle, .. }
        | Transcript { handle, .. }
        | Closed { handle, .. }
        | Resync { handle }
        | Attachment { handle, .. }
        | FetchedImage { handle, .. }
        | Source { handle, .. }
        | Written { handle, .. }
        | Versions { handle, .. }
        | VersionState { handle, .. }
        | Preview { handle, .. }
        | Refused { handle, .. }
        | DocState { handle, .. }
        | Reset { handle } => Some(handle),
        Open { .. } | Opened { .. } | OpenRefused { .. } | Part { .. } => None,
    }
}
