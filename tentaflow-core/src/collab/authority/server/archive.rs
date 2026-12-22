// ============ File: collab/authority/server/archive.rs - Use the authority's file store for a gateway panel ============

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use iroh::endpoint::{RecvStream, SendStream};
use tentaflow_protocol::{AddonDocumentPayload as File, AddonDocumentUploadAbortResponse};
use tokio::sync::Semaphore;

use super::{Grant, CONNECTIONS};
use crate::addon::files::{access, archive, store, FileStoreDecl};
use crate::addon::host_functions::cbor_io::decode_cbor_exact;
use crate::collab::authority::archive::{Answer, Command, FRAME_MAX};
use crate::collab::authority::{send_bytes, SEND_TIMEOUT};
use crate::collab::{hooks, validate_doc_id, CollabStoreDecl};
use crate::db::repository;
use crate::dispatch::addon_document_upload;
use crate::mesh::cbor;

// Wait for the first byte before reserving memory. An idle gateway can
// keep a stream, but never a document-sized allocation or an I/O permit.
static ACTIVE: Semaphore = Semaphore::const_new(4);

struct Session {
    grant: Arc<Grant>,
    store: String,
    connection: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        store::release_connection(self.connection);
    }
}

impl Session {
    fn authorize(&self, write: bool) -> Result<(Arc<CollabStoreDecl>, FileStoreDecl, u64)> {
        let grant = &self.grant;
        let (decl, epoch) = grant.authorize(write)?;
        let files = grant.files(&decl, false)?;
        if write {
            grant.files(&decl, true)?;
        }
        let rights: &[&str] = if write {
            &["ui", "file.read", "file.write"]
        } else {
            &["ui", "file.read"]
        };
        ensure!(
            files.name == self.store
                && hooks::exports()
                    .context("missing archive manager")?
                    .permitted(&grant.key.addon_id, &grant.key.org_id, &grant.user, rights)?
                && self.current(epoch),
            "archive access denied"
        );
        Ok((decl, files, epoch))
    }

    fn current(&self, epoch: u64) -> bool {
        let g = &self.grant;
        (g.current)()
            && repository::get_sync_permission_epoch(&g.db, &g.key.org_id).ok() == Some(epoch)
    }

    fn command(&self, command: Command) -> Result<Answer> {
        let g = &self.grant;
        let org = &g.key.org_id;
        let addon = &g.key.addon_id;
        let user = &g.user;
        let (answer, epoch) = match command {
            Command::File(payload) => {
                let request: File = cbor::decode(&payload)?;
                let (decl, files, epoch) =
                    self.authorize(!matches!(request, File::FileReadRequest(_)))?;
                let stager = store::Stager::Browser {
                    user_id: user.clone(),
                    connection_id: self.connection,
                };
                let response = match request {
                    File::UploadChunkRequest(chunk) => {
                        ensure!(
                            addon_document_upload::validate_chunk(&chunk).is_ok()
                                && &chunk.addon_id == addon
                                && chunk.file_store.as_deref() == Some(&self.store)
                                && chunk.collab_handle.is_none()
                                && chunk.source != tentaflow_protocol::UPLOAD_SOURCE_AUDIO_CAPTURE
                                && chunk.filename.len() <= 4096,
                            "invalid archive upload"
                        );
                        addon_document_upload::stage_into(&chunk, &files, org, stager)
                            .map(File::UploadChunkResponse)
                    }
                    File::UploadAbortRequest(abort) => {
                        ensure!(
                            &abort.addon_id == addon
                                && addon_document_upload::validate_upload_id(&abort.upload_id)
                                    .is_ok(),
                            "invalid archive cancellation"
                        );
                        Ok(File::UploadAbortResponse(
                            AddonDocumentUploadAbortResponse {
                                released: store::abort_upload(
                                    org,
                                    addon,
                                    &stager,
                                    &abort.upload_id,
                                ),
                                upload_id: abort.upload_id,
                            },
                        ))
                    }
                    File::FileReadRequest(read) => {
                        ensure!(
                            (1..=tentaflow_protocol::ADDON_FILE_READ_MAX_BYTES).contains(&read.len),
                            "invalid archive read"
                        );
                        let row_rules =
                            repository::has_sync_row_rules(&g.db, org, addon, &decl.parent_table)?;
                        archive::download(
                            &read,
                            org,
                            user,
                            self.connection,
                            || self.current(epoch).then_some(epoch),
                            |owner, scopes| {
                                &owner.addon == addon
                                    && owner.store == self.store
                                    && (!row_rules
                                        || scopes
                                            .iter()
                                            .all(|id| g.check_document(&decl, id, false).is_ok()))
                                    && access::user_may_read(addon, org, &self.store, user, scopes)
                            },
                        )
                        .map(crate::dispatch::addon_files::archive_response)
                    }
                    _ => anyhow::bail!("invalid archive command"),
                };
                // One rejected file must not invalidate other staged references
                // or transfers owned by this connection.
                let reply = match response {
                    Ok(file) => Answer::File(cbor::encode(&file)?),
                    Err(error) => Answer::Refused(error),
                };
                (reply, epoch)
            }
            Command::Execute {
                panel,
                epoch: panel_epoch,
                action,
                args,
            } => {
                ensure!(
                    !panel.is_empty() && panel.len() <= 256 && panel_epoch != 0,
                    "invalid archive panel"
                );
                let (decl, files, epoch) = self.authorize(archive::needs_write(action))?;
                let owner = archive::Owner {
                    org: org.clone(),
                    addon: addon.clone(),
                    user: user.clone(),
                    connection: self.connection,
                    panel,
                    epoch: panel_epoch,
                    store: self.store.clone(),
                };
                let result = archive::execute(&owner, &files, action, args, |scope, write| {
                    validate_doc_id(scope).is_ok()
                        && g.check_document(&decl, scope, write).is_ok()
                        && (write || access::user_may_read(addon, org, &self.store, user, &[scope]))
                        && self.current(epoch)
                });
                (
                    match result {
                        Ok(output) => Answer::Output(output),
                        Err(e) => Answer::Refused(e),
                    },
                    epoch,
                )
            }
        };
        ensure!(self.current(epoch), "archive permission changed");
        Ok(answer)
    }
}

pub(super) async fn serve(
    grant: Arc<Grant>,
    store: String,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    ensure!(
        !store.is_empty() && store.len() <= 256,
        "invalid archive store"
    );
    let session = Arc::new(Session {
        grant,
        store,
        connection: CONNECTIONS.fetch_add(1, Ordering::Relaxed),
    });
    let check = session.clone();
    tokio::task::spawn_blocking(move || check.authorize(false)).await??;
    loop {
        let mut length = [0; 4];
        tokio::time::timeout(access::GRANT_TTL, recv.read_exact(&mut length)).await??;
        let length = u32::from_be_bytes(length) as usize;
        ensure!(
            (1..=FRAME_MAX).contains(&length) && (session.grant.current)(),
            "invalid archive frame"
        );
        let _slot = tokio::time::timeout(Duration::from_secs(5), ACTIVE.acquire()).await??;
        let mut bytes = vec![0; length];
        tokio::time::timeout(SEND_TIMEOUT, recv.read_exact(&mut bytes)).await??;
        let session = session.clone();
        let reply = tokio::task::spawn_blocking(move || {
            let command = decode_cbor_exact(&bytes)
                .map_err(|_| anyhow::anyhow!("invalid archive request"))?;
            drop(bytes);
            session.command(command)
        })
        .await??;
        let bytes = minicbor::to_vec(reply)?;
        ensure!(bytes.len() <= FRAME_MAX, "archive reply too large");
        send_bytes(&mut send, &bytes).await?;
    }
}
