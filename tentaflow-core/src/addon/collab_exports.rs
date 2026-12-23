// =============================================================================
// File: addon/collab_exports.rs - Core's calls into the guest exports of an
//       addon that declares a `[[collab_store]]` (owner decision D3 b):
//       `on_collab_materialize` (documents to write into the addon's view)
//       and `on_collab_access` (who may still hold a handle after a
//       replicated write), and of one that declares a `[[file_store]]`:
//       `on_file_access` (whether a user may read a scope's files), plus the
//       addon's own `on_event` for the events of its documents. All run as
//       system calls on a pooled worker with a fresh fuel budget and a
//       deadline. Also the Core services a room task needs from the manager:
//       permission checks, the file quota, transcription and audit. The boot check refuses a module that declares a store but
//       lacks its exports.
// Example: crate::addon::collab_exports::install(&manager);
// =============================================================================

use crate::addon::storage_sql_exec::StorageSqlError;
use std::sync::{Arc, Weak};

use anyhow::{bail, Result};
use tentaflow_sdk_spec::protocol::collab::{COLLAB_ACCESS_EXPORT, COLLAB_MATERIALIZE_EXPORT};
use tentaflow_sdk_spec::{
    CollabAccessInput, CollabAccessOutput, CollabMaterializeInput, EventDelivery, FileAccessInput,
    FileAccessOutput, ProcessRecord, FILE_ACCESS_EXPORT, PROCESS_RECORD_EXPORT,
};

use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeCheck, KnowledgeFetchInput, KnowledgeFetchOutput, KnowledgeManifestInput,
    KnowledgeManifestOutput, KNOWLEDGE_CHECK_EXPORT, KNOWLEDGE_FETCH_EXPORT,
    KNOWLEDGE_MANIFEST_EXPORT,
};

use super::{
    runtime, AddonCallProvenance, AddonManager, WasmInstance, WasmStore,
    ABI_OUTPUT_BUFFER_TOO_SMALL, DEFAULT_FUEL_LIMIT, INITIAL_OUTPUT_CAP, MAX_ON_REQUEST_ATTEMPTS,
    MAX_ON_REQUEST_OUTPUT_BYTES,
};
use crate::collab::hooks::AddonExports;
use crate::processes::tool_host::RecordDelivery;
use crate::collab::CollabStoreDecl;

/// A guest export of a collab or file store runs at most this long (desktop).
const EXPORT_DEADLINE_MS: u64 = 10_000;

/// Refuses a module that declares a `[[collab_store]]` without both
/// exports: Core could neither keep its view current nor re-check access.
pub(super) fn check_collab_exports<T>(
    addon_id: &str,
    declares_store: bool,
    instance: &WasmInstance,
    store: &mut WasmStore<T>,
) -> Result<()> {
    if !declares_store {
        return Ok(());
    }
    if instance
        .get_typed_func::<(i32, i32), i32>(&mut *store, COLLAB_MATERIALIZE_EXPORT)
        .is_err()
    {
        bail!(
            "addon '{addon_id}' declares [[collab_store]] but does not export \
             {COLLAB_MATERIALIZE_EXPORT}(in_ptr, in_len) -> i32"
        );
    }
    if instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut *store, COLLAB_ACCESS_EXPORT)
        .is_err()
    {
        bail!(
            "addon '{addon_id}' declares [[collab_store]] but does not export \
             {COLLAB_ACCESS_EXPORT}(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32"
        );
    }
    Ok(())
}

/// Refuses a module that declares a `[[file_store]]` without
/// `on_file_access`: Core could not ask whether a user may read a file.
pub(super) fn check_file_exports<T>(
    addon_id: &str,
    declares_store: bool,
    instance: &WasmInstance,
    store: &mut WasmStore<T>,
) -> Result<()> {
    if declares_store
        && instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut *store, FILE_ACCESS_EXPORT)
            .is_err()
    {
        bail!(
            "addon '{addon_id}' declares [[file_store]] but does not export \
             {FILE_ACCESS_EXPORT}(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32"
        );
    }
    Ok(())
}

/// Hands the collab service the manager's exports. Holds the manager
/// weakly: the service lives for the process, the manager does not.
pub fn install(manager: &Arc<AddonManager>) {
    crate::collab::hooks::set_exports(Arc::new(ManagerExports(Arc::downgrade(manager))));
}

struct ManagerExports(Weak<AddonManager>);

impl ManagerExports {
    fn manager(&self) -> Result<Arc<AddonManager>> {
        self.0
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("addon manager stopped"))
    }
}

/// Dictation language of a user who never picked a dashboard language.
const DICTATION_DEFAULT_LANGUAGE: &str = "pl";

impl AddonExports for ManagerExports {
    fn prepare_storage(&self, org_id: &str, addon_id: &str) -> Result<()> {
        self.manager()?
            .prepare_org_for_sync(addon_id, org_id)
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn storage_epoch(&self, org_id: &str) -> Option<u64> {
        crate::db::repository::get_sync_permission_epoch(&self.manager().ok()?.db, org_id).ok()
    }

    fn backfill_epoch(&self, org_id: &str, addon_id: &str) -> Option<u64> {
        let (epoch, configured) = crate::db::repository::sql_policy_snapshot(
            &self.manager().ok()?.db,
            org_id,
            addon_id,
            true,
        )
        .ok()?;
        (!configured).then_some(epoch)
    }

    fn local_store(
        &self,
        key: &crate::collab::RoomKey,
        decl: &CollabStoreDecl,
        transaction: Option<rusqlite::Transaction<'_>>,
        authorization_epoch: Option<u64>,
    ) -> std::result::Result<(), StorageSqlError> {
        let manager = self.manager().map_err(|_| StorageSqlError::Unavailable)?;
        let router = manager.router.read().clone();
        super::host_functions::collab::local_store(
            &manager.db,
            router.as_ref(),
            &key.org_id,
            &key.addon_id,
            &key.doc_id,
            decl,
            transaction,
            authorization_epoch,
        )
    }

    fn collab_store(&self, addon_id: &str) -> Option<CollabStoreDecl> {
        self.manager()
            .ok()?
            .load_addon_manifest(addon_id)
            .ok()?
            .collab_store
    }

    fn materialize(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &CollabMaterializeInput,
    ) -> Result<()> {
        let bytes = minicbor::to_vec(input)
            .map_err(|e| anyhow::anyhow!("encode CollabMaterializeInput: {e}"))?;
        let manager = self.manager()?;
        let (code, _) = manager.call_store_export(
            addon_id,
            org_id,
            StoreExport::Named(COLLAB_MATERIALIZE_EXPORT, None),
            &bytes,
            false,
        )?;
        if code != 0 {
            bail!("{COLLAB_MATERIALIZE_EXPORT} returned {code}");
        }
        Ok(())
    }

    fn access(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &CollabAccessInput,
    ) -> Result<CollabAccessOutput> {
        self.manager()?
            .read_store_export(addon_id, org_id, COLLAB_ACCESS_EXPORT, None, input)
    }

    fn file_access(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &FileAccessInput,
    ) -> Result<FileAccessOutput> {
        self.manager()?
            .read_store_export(addon_id, org_id, FILE_ACCESS_EXPORT, None, input)
    }

    fn permitted(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        permissions: &[&str],
    ) -> Result<bool> {
        use crate::db::repository;
        let manager = self.manager()?;
        let db = &manager.db;
        // A replicated revocation is visible at commit. A cache refreshed
        // after the inbox drains can still describe the previous epoch.
        if permissions.is_empty()
            || repository::get_addon_enabled(db, addon_id)? != Some(true)
            || !repository::is_active_org_member(db, org_id, user_id)?
        {
            return Ok(false);
        }
        let Some((role, admin)) = repository::get_user_role(db, user_id)? else {
            return Ok(false);
        };
        if !admin && !repository::is_addon_visible_to_user(db, addon_id, user_id)? {
            return Ok(false);
        }
        let manifest = manager.load_addon_manifest(addon_id)?;
        let privileged = admin
            || role == "admin"
            || repository::get_user_groups(db, user_id)?
                .iter()
                .any(|g| g.name == "admins");
        for &permission in permissions {
            if !manifest
                .declared_permissions
                .iter()
                .any(|p| p.id == permission)
                || (!privileged
                    && !repository::resolve_permission(db, addon_id, permission, user_id)?.0)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn file_quota(&self, addon_id: &str) -> Option<u64> {
        let manager = self.manager().ok()?;
        super::files::quota_bytes(&manager.db, addon_id)
    }

    fn stt_bound(&self, _addon_id: &str, alias: &str) -> bool {
        let Ok(manager) = self.manager() else {
            return false;
        };
        let Ok(conn) = manager.db.read() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM model_aliases WHERE alias = ?1 AND is_active != 0 AND target_model != ''",
            [alias],
            |_| Ok(()),
        )
        .is_ok()
    }

    fn transcribe(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        audio: Vec<u8>,
        mime: &str,
        model: &str,
    ) -> Result<String> {
        use crate::api::openai::types::{SttRequestOptions, TranscriptionRequest};
        use crate::db::repository::{get_user_preferred_language, SUPPORTED_USER_LANGUAGES};
        let manager = self.manager()?;
        let router = manager
            .router
            .read()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("router unavailable"))?;
        // Always the language the user picked for the dashboard, Polish
        // without one (owner decision): an engine told no language falls
        // back to its own default or a guess and may answer in another
        // language than the one spoken.
        // A failed read is an error, not "no preference": Polish forced on
        // a user who picked another language is a wrong transcript.
        let language = get_user_preferred_language(&manager.db, user_id)?
            .filter(|lang| SUPPORTED_USER_LANGUAGES.contains(&lang.as_str()))
            .unwrap_or_else(|| DICTATION_DEFAULT_LANGUAGE.to_string());
        let request = TranscriptionRequest {
            file: audio.into(),
            filename: super::host_functions::stt::filename_for_mime(mime).to_string(),
            model: model.to_string(),
            language: Some(language),
            prompt: None,
            response_format: Some("verbose_json".to_string()),
            temperature: None,
            timestamp_granularities: None,
            no_speech_threshold: None,
            avg_logprob_threshold: None,
            compression_ratio_threshold: None,
            options: SttRequestOptions::default(),
        };
        // The same origin and actor as `stt_transcribe_v1` from a panel: the
        // cost is the addon's.
        let provenance = AddonCallProvenance::addon().on_behalf_of(Some(user_id));
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| anyhow::anyhow!("no async runtime"))?;
        let response = rt.block_on(router.route_audio_transcription_in_context(
            request,
            None,
            provenance.origin,
            provenance.actor_for(addon_id),
            true,
            Some(crate::compliance::ai_gateway::AiGatewayContext {
                caller: Some(provenance.caller(addon_id)),
                org_id: Some(org_id.to_owned()),
                ..Default::default()
            }),
        ))?;
        Ok(response.response.text)
    }

    fn audit(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        action: &str,
        result: &str,
        detail: Option<&str>,
    ) {
        let Ok(manager) = self.manager() else {
            return;
        };
        if let Err(e) = crate::db::repository::log_audit_full(
            &manager.db,
            Some(user_id),
            Some(addon_id),
            action,
            Some("collab"),
            None,
            detail,
            "info",
            crate::audit::RiskClass::Unclassified.as_db_str(),
            Some(result),
            Some(org_id),
            None,
            None,
        ) {
            tracing::warn!(addon = %addon_id, error = %e, "collab: audit row not written");
        }
    }

    fn user_name(&self, user_id: &str) -> String {
        let Ok(manager) = self.manager() else {
            return user_id.to_string();
        };
        match crate::db::repository::get_user_account_by_id(&manager.db, user_id) {
            Ok(Some(u)) if !u.display_name.is_empty() => u.display_name,
            Ok(Some(u)) => u.username,
            _ => user_id.to_string(),
        }
    }

    fn notify(&self, addon_id: &str, org_id: &str, event: &EventDelivery) -> Result<()> {
        let bytes =
            minicbor::to_vec(event).map_err(|e| anyhow::anyhow!("encode EventDelivery: {e}"))?;
        let (code, _) = self.manager()?.call_store_export(
            addon_id,
            org_id,
            StoreExport::OnEvent,
            &bytes,
            false,
        )?;
        if code != 0 {
            bail!("on_event returned {code}");
        }
        Ok(())
    }
}

/// The guest export a store call runs.
#[derive(Clone, Copy)]
enum StoreExport<'a> {
    Named(&'a str, Option<&'a str>),
    /// The module's event export (`on_event` / `tentaflow_on_event`).
    OnEvent,
}

#[derive(Debug, thiserror::Error)]
#[error("knowledge documents exceed the export payload limit")]
struct KnowledgeBatchTooLarge;

/// The module has no such export.
#[derive(Debug, thiserror::Error)]
#[error("no {0} export")]
struct ExportMissing(String);

impl AddonManager {
    /// Hands the newest state of a record to the addon that declared its form.
    /// The export is optional: a form may live in Core alone.
    pub(crate) fn call_process_record(
        &self,
        addon: &str,
        org: &str,
        record: &ProcessRecord,
    ) -> Result<RecordDelivery> {
        let bytes = minicbor::to_vec(record).map_err(|e| anyhow::anyhow!("encode record: {e}"))?;
        let export = StoreExport::Named(PROCESS_RECORD_EXPORT, None);
        match self.call_store_export(addon, org, export, &bytes, false) {
            Ok((0, _)) => Ok(RecordDelivery::Taken),
            Ok((code, _)) => bail!("{PROCESS_RECORD_EXPORT} returned {code}"),
            Err(error) if error.is::<ExportMissing>() => Ok(RecordDelivery::NotWanted),
            Err(error) => Err(error),
        }
    }

    pub(super) fn fetch_knowledge(
        &self,
        addon: &str,
        org: &str,
        input: &KnowledgeFetchInput,
    ) -> Result<KnowledgeFetchOutput> {
        let result = self.read_store_export(addon, org, KNOWLEDGE_FETCH_EXPORT, None, input);
        if input.doc_ids.len() < 2 || !matches!(&result, Err(e) if e.is::<KnowledgeBatchTooLarge>())
        {
            return result;
        }
        // Incremental reads and edits racing a manifest can put several
        // full-size documents in one request. Publish only a complete read:
        // a missing document in a successful response means withdrawal.
        let (left, right) = input.doc_ids.split_at(input.doc_ids.len() / 2);
        let part = |ids: &[String]| {
            self.fetch_knowledge(
                addon,
                org,
                &KnowledgeFetchInput {
                    doc_ids: ids.to_vec(),
                    ..input.clone()
                },
            )
        };
        let mut reply = part(left)?;
        let other = part(right)?;
        reply.documents.extend(other.documents);
        reply.withdrawals.extend(other.withdrawals);
        Ok(reply)
    }

    /// Cleanup asks only whether the same owner still has this document
    /// in the other store. System work cannot mint a reader grant.
    pub(super) fn knowledge_document_moved(
        &self,
        addon: &str,
        org: &str,
        input: &KnowledgeFetchInput,
    ) -> Result<bool> {
        let docs: Vec<KnowledgeCheck> =
            self.read_store_export(addon, org, KNOWLEDGE_CHECK_EXPORT, None, input)?;
        Ok(docs
            .iter()
            .any(|doc| doc.owner == input.owner && input.doc_ids.contains(&doc.doc_id)))
    }

    pub(crate) fn check_knowledge(
        &self,
        addon: &str,
        org: &str,
        user: &str,
        input: &KnowledgeFetchInput,
    ) -> Result<Vec<KnowledgeCheck>> {
        // Only a live reader can authorize the metadata check. The document
        // owner and the reader need not be the same person for a shared row.
        if user.is_empty() || input.owner != user {
            return Err(crate::project_studio::knowledge::access_denied());
        }
        self.read_store_export(addon, org, KNOWLEDGE_CHECK_EXPORT, Some(user), input)
    }

    pub(super) fn refresh_knowledge(
        &self,
        store: &mut crate::services::knowledge::addon_source::AddonSource,
        user: &str,
        ids: Option<&std::collections::BTreeSet<String>>,
    ) -> Result<usize> {
        let (org, addon, source, shared) = store.refresh_scope(&self.db, user)?;
        let manifest = self.load_addon_manifest(&addon)?;
        if manifest.addon_id != addon
            || !manifest.knowledge_sources.contains(&source)
            || !self
                .permission_checker()
                .check(&addon, user, "knowledge.read", None)
                .is_granted()
        {
            return Err(crate::project_studio::knowledge::access_denied());
        }
        let fetch = |input: &KnowledgeFetchInput| -> Result<KnowledgeFetchOutput> {
            self.fetch_knowledge(&addon, &org, input)
        };
        let scope = if shared {
            Some(crate::services::knowledge::addon_source::GrantScope {
                org: &org,
                addon: &addon,
                owner: user,
                identity: crate::sync::runtime::knowledge_identity(&self.db)
                    .ok_or_else(crate::project_studio::knowledge::access_denied)?,
            })
        } else {
            None
        };
        match ids {
            Some(ids) => store.apply_changes(scope.as_ref(), ids, fetch),
            None => store.reconcile(
                scope.as_ref(),
                |input: &KnowledgeManifestInput| -> Result<KnowledgeManifestOutput> {
                    self.read_store_export(&addon, &org, KNOWLEDGE_MANIFEST_EXPORT, None, input)
                },
                fetch,
            ),
        }
    }

    fn read_store_export<I: minicbor::Encode<()>, O: for<'a> minicbor::Decode<'a, ()>>(
        &self,
        addon: &str,
        org: &str,
        export: &'static str,
        actor: Option<&str>,
        input: &I,
    ) -> Result<O> {
        // Yield at page boundaries when maintenance is waiting for the store.
        if matches!(
            export,
            KNOWLEDGE_MANIFEST_EXPORT | KNOWLEDGE_FETCH_EXPORT | KNOWLEDGE_CHECK_EXPORT
        ) && super::knowledge::STORAGE.try_read().is_none()
        {
            bail!("knowledge storage maintenance pending");
        }
        let bytes = minicbor::to_vec(input).map_err(|e| anyhow::anyhow!("encode {export}: {e}"))?;
        let (code, reply) =
            self.call_store_export(addon, org, StoreExport::Named(export, actor), &bytes, true)?;
        if export == KNOWLEDGE_FETCH_EXPORT
            && code == super::errors::AbiError::PayloadTooLarge.as_i32()
        {
            return Err(KnowledgeBatchTooLarge.into());
        }
        if code != 0 {
            bail!("{export} returned {code}");
        }
        let bytes = reply.ok_or_else(|| anyhow::anyhow!("{export} missing reply"))?;
        super::host_functions::cbor_io::decode_cbor_exact(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid {export} reply"))
    }

    /// Calls a store export of an enabled addon on an executor of `org_id` only: documents of one org never
    /// reach an executor of another, and a decision read from another org's
    /// store would answer for the wrong documents. `reply`
    /// selects the five-argument form with an output buffer (grown on
    /// `ABI_OUTPUT_BUFFER_TOO_SMALL` like `on_request`). Returns the guest's
    /// code and, for `reply`, the bytes it wrote.
    fn call_store_export(
        &self,
        addon_id: &str,
        org_id: &str,
        export: StoreExport<'_>,
        input: &[u8],
        reply: bool,
    ) -> Result<(i32, Option<Vec<u8>>)> {
        // A disabled addon is not booted for its view; it is materialized
        // again by the next change once it runs.
        if crate::db::repository::get_addon_enabled(&self.db, addon_id)? != Some(true) {
            bail!("addon '{addon_id}' is not enabled");
        }
        // A fetch can run inside a panel action that already owns the last
        // worker. Waiting for that same worker would exhaust the UI deadline.
        let pool_wait = if matches!(
            export,
            StoreExport::Named(KNOWLEDGE_FETCH_EXPORT | KNOWLEDGE_CHECK_EXPORT, _)
        ) {
            std::time::Duration::ZERO
        } else {
            super::POOL_WAIT
        };
        // The metadata query can cross a storage boundary. The receiving
        // authority checks the same actor against the authenticated peer.
        // A retired document also needs the metadata check, with no reader.
        // SQL confines that system call to local stores.
        let actor = match export {
            StoreExport::Named(KNOWLEDGE_CHECK_EXPORT, Some(user)) => Some(user.to_owned()),
            StoreExport::Named(_, Some(_)) => {
                return Err(crate::project_studio::knowledge::access_denied());
            }
            _ => None,
        };
        let system = actor.is_none();
        let (mut instance, ephemeral) = self.acquire_instance(
            addon_id,
            org_id,
            actor,
            system,
            AddonCallProvenance::addon(),
            pool_wait,
        )?;
        let export = match export {
            StoreExport::Named(name, _) => name.to_owned(),
            StoreExport::OnEvent => instance.language_adapter.export_on_event().to_owned(),
        };
        let export = export.as_str();
        if let Err(e) = runtime::refuel_store(&mut instance.store, DEFAULT_FUEL_LIMIT) {
            self.release_instance(addon_id, instance, ephemeral);
            return Err(anyhow::anyhow!("refuel_store: {e}"));
        }
        // The worker keeps the call identity `acquire_instance` gave it for
        // the whole export: a worker built on demand has no background
        // principal, and switching to it would refuse the export's own SQL.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::set_call_epoch_deadline(&mut instance.store, Some(EXPORT_DEADLINE_MS));

        let result = (|| -> Result<(i32, Option<Vec<u8>>)> {
            let store = &mut instance.store;
            let alloc = instance
                .instance
                .get_typed_func::<i32, i32>(&mut *store, "alloc")
                .map_err(|e| anyhow::anyhow!("no alloc export: {e}"))?;
            let memory = instance
                .instance
                .get_memory(&mut *store, "memory")
                .ok_or_else(|| anyhow::anyhow!("no memory export"))?;
            let guest_alloc = |store: &mut WasmStore<_>, len: i32| -> Result<i32> {
                let ptr = alloc
                    .call(store, len)
                    .map_err(|e| anyhow::anyhow!("alloc: {e}"))?;
                if ptr < 0 {
                    bail!("alloc returned {ptr}");
                }
                Ok(ptr)
            };
            let in_ptr = guest_alloc(&mut *store, input.len() as i32)?;
            let in_end = (in_ptr as usize)
                .checked_add(input.len())
                .filter(|end| *end <= memory.data(&*store).len())
                .ok_or_else(|| anyhow::anyhow!("input outside guest memory"))?;
            memory.data_mut(&mut *store)[in_ptr as usize..in_end].copy_from_slice(input);

            let dealloc = instance
                .instance
                .get_typed_func::<(i32, i32), ()>(&mut *store, "dealloc")
                .ok();
            if !reply {
                let f = instance
                    .instance
                    .get_typed_func::<(i32, i32), i32>(&mut *store, export)
                    .map_err(|_| ExportMissing(export.to_owned()))?;
                let code = f
                    .call(&mut *store, (in_ptr, input.len() as i32))
                    .map_err(|e| anyhow::anyhow!("{export}: {e:#}"))?;
                if let Some(dealloc) = &dealloc {
                    let _ = dealloc.call(&mut *store, (in_ptr, input.len() as i32));
                }
                return Ok((code, None));
            }

            let f = instance
                .instance
                .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut *store, export)
                .map_err(|e| anyhow::anyhow!("no {export} export: {e}"))?;
            // A single private document may exceed the ordinary tool reply limit.
            let reply_limit = if export == KNOWLEDGE_FETCH_EXPORT {
                tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES + 2 * 1024 * 1024
            } else {
                MAX_ON_REQUEST_OUTPUT_BYTES
            };
            let mut out_cap = INITIAL_OUTPUT_CAP;
            let mut out_ptr = guest_alloc(&mut *store, out_cap)?;
            let out_len_ptr = guest_alloc(&mut *store, 4)?;
            let read_u32 = |store: &WasmStore<_>, at: i32| -> Result<usize> {
                let data = memory.data(store);
                let at = at as usize;
                let bytes = data
                    .get(at..at + 4)
                    .ok_or_else(|| anyhow::anyhow!("out_len outside guest memory"))?;
                Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
            };
            let mut attempts = 0;
            let code = loop {
                attempts += 1;
                let code = f
                    .call(
                        &mut *store,
                        (in_ptr, input.len() as i32, out_ptr, out_cap, out_len_ptr),
                    )
                    .map_err(|e| anyhow::anyhow!("{export}: {e:#}"))?;
                if code != ABI_OUTPUT_BUFFER_TOO_SMALL {
                    break code;
                }
                let required = read_u32(&*store, out_len_ptr)?;
                if export == KNOWLEDGE_FETCH_EXPORT && required > reply_limit {
                    return Err(KnowledgeBatchTooLarge.into());
                }
                if required > reply_limit
                    || required <= out_cap as usize
                    || attempts >= MAX_ON_REQUEST_ATTEMPTS
                {
                    bail!("{export} asked for a reply buffer of {required} bytes");
                }
                if let Some(dealloc) = &dealloc {
                    let _ = dealloc.call(&mut *store, (out_ptr, out_cap));
                }
                out_cap = required as i32;
                out_ptr = guest_alloc(&mut *store, out_cap)?;
            };
            let bytes = if code == 0 {
                let len = read_u32(&*store, out_len_ptr)?;
                if len > out_cap as usize {
                    bail!("{export} reply longer than its buffer");
                }
                let data = memory.data(&*store);
                Some(
                    data.get(out_ptr as usize..out_ptr as usize + len)
                        .ok_or_else(|| anyhow::anyhow!("reply outside guest memory"))?
                        .to_vec(),
                )
            } else {
                None
            };
            if let Some(dealloc) = &dealloc {
                let _ = dealloc.call(&mut *store, (in_ptr, input.len() as i32));
                let _ = dealloc.call(&mut *store, (out_ptr, out_cap));
                let _ = dealloc.call(&mut *store, (out_len_ptr, 4));
            }
            Ok((code, bytes))
        })();

        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        runtime::clear_call_epoch_deadline(&mut instance.store);
        // A failed or cut-off guest may hold half-written memory (an
        // allocator, a lock flag); it never serves another call.
        if result.is_err() {
            self.discard_instance(addon_id, instance, ephemeral);
        } else {
            self.release_instance(addon_id, instance, ephemeral);
        }
        result
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
pub(super) mod tests {
    use super::*;
    use crate::addon::{bundled, fs_sandbox, lifecycle, storage_sql};
    use crate::db::repository;
    use crate::services::{knowledge::addon_source::AddonSource, org::DEFAULT_ORG_ID};

    pub(in crate::addon) fn with_notes_wasm(
        run: impl FnOnce(
            &tokio::runtime::Runtime,
            Arc<AddonManager>,
            &str,
            &str,
            &storage_sql::AddonDbPool,
        ),
    ) {
        fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let db = crate::dispatch::state::AppState::for_test().db.clone();
            let addon = fs_sandbox::unique_test_addon_id("private-notes");
            let pkg = bundled::package_dir(&addon, "1.0.0");
            std::fs::create_dir_all(&pkg).unwrap();
            let bundle = bundled::BUNDLED_ADDONS
                .iter()
                .find(|b| b.id == "notes")
                .unwrap();
            let manifest = format!(
                r#"[addon]
    id = "{addon}"
    name = "Private Notes"
    version = "1.0.0"
    wasm_file = "addon.wasm"
    [storage]
    sql = true
    sql_backends = ["sqlite"]
    [[permission]]
    id = "sql.read"
    display_name = "Read"
    [[permission]]
    id = "knowledge.read"
    display_name = "Knowledge"
    [[knowledge_source]]
    id = "notes"
    "#
            );
            let owner = repository::create_user_account_with_rights(
                &db,
                &repository::NewUserAccount {
                    username: "private-reader",
                    password_hash: "hash",
                    display_name: "Reader",
                    email: "private@example.org",
                    role: "admin",
                },
                &[],
            )
            .unwrap();
            db.write().unwrap().execute(
                    "INSERT INTO addons (addon_id, name, version, package_id, package_version, manifest_json, is_enabled)
                     VALUES (?1, 'Private Notes', '1.0.0', ?1, '1.0.0', ?2, 1)",
                    rusqlite::params![addon, manifest],
                ).unwrap();
            let migrations = pkg.join("migrations");
            std::fs::create_dir_all(&migrations).unwrap();
            let notes =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("addons/notes/migrations");
            for file in std::fs::read_dir(notes).unwrap() {
                let file = file.unwrap();
                if file.path().extension().is_some_and(|ext| ext == "sql") {
                    std::fs::copy(file.path(), migrations.join(file.file_name())).unwrap();
                }
            }
            lifecycle::prepare_org_sql_storage(
                &lifecycle::parse_manifest_toml(&manifest).unwrap(),
                &pkg,
                &db,
                DEFAULT_ORG_ID,
            )
            .unwrap();
            let pool = storage_sql::open_addon_db(DEFAULT_ORG_ID, &addon).unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager = AddonManager::new(db, cipher).unwrap();
            // The test instance has a unique package directory. Compile with the
            // real bundled RPC declarations that belong to the Notes binary.
            let compiled = crate::addon::CompiledAddon {
                module: runtime::compile_module(&manager.engine, bundle.wasm_bytes).unwrap(),
                server_bundle: bundled::validate_executor(Some(bundle), bundle.wasm_bytes).unwrap(),
                code_generation: manager.code_generation(&addon),
            };
            manager
                .compiled_modules
                .write()
                .insert(addon.clone(), (manager.pool_generation(&addon), compiled));
            run(&rt, Arc::new(manager), &addon, &owner, &pool);
        });
    }

    #[test]
    fn committed_grant_changes_apply_before_the_permission_cache_refreshes() {
        with_notes_wasm(|_, manager, addon, _, _| {
            let db = &manager.db;
            let user = repository::create_user_account_with_rights(
                db,
                &repository::NewUserAccount {
                    username: "editor",
                    password_hash: "hash",
                    display_name: "Editor",
                    email: "editor@example.org",
                    role: "user",
                },
                &[],
            )
            .unwrap();
            let exports = ManagerExports(Arc::downgrade(&manager));
            let allowed = || {
                exports
                    .permitted(addon, DEFAULT_ORG_ID, &user, &["sql.read"])
                    .unwrap()
            };
            repository::upsert_permission_default(db, addon, "sql.read", "allow", None).unwrap();
            manager.permission_checker().refresh_all();
            assert!(allowed());
            repository::upsert_permission(db, addon, "user", &user, "sql.read", "deny", None)
                .unwrap();
            assert!(manager
                .permission_checker()
                .check(addon, &user, "sql.read", None)
                .is_granted());
            assert!(!allowed());
        });
    }

    #[test]
    fn private_notes_wasm_only_indexes_the_authorized_owner() {
        with_notes_wasm(|_, manager, addon, owner, pool| {
            pool.get().unwrap().execute(
                    "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at)
                     VALUES ('a', ?1, ?2, 'one', 'body', 1, 1), ('b', ?1, 'someone-else', 'two', 'body', 1, 1)",
                    rusqlite::params![DEFAULT_ORG_ID, owner],
                ).unwrap();
            let mut store = AddonSource::open(
                rusqlite::Connection::open_in_memory().unwrap(),
                DEFAULT_ORG_ID,
                addon,
                "notes",
                Some(owner),
            )
            .unwrap();
            assert!(manager
                .refresh_knowledge(&mut store, "someone-else", None)
                .is_err());
            assert_eq!(
                manager.refresh_knowledge(&mut store, owner, None).unwrap(),
                1
            );
            assert_eq!(
                manager.refresh_knowledge(&mut store, owner, None).unwrap(),
                0
            );
            pool.get()
                .unwrap()
                .execute("UPDATE notes SET deleted_at=2 WHERE id='a'", [])
                .unwrap();
            assert_eq!(
                manager
                    .refresh_knowledge(&mut store, owner, Some(&["a".into()].into()))
                    .unwrap(),
                1
            );
        });
    }

    #[test]
    fn large_knowledge_batch_keeps_every_document_in_full_and_incremental_reads() {
        with_notes_wasm(|_, manager, addon, owner, pool| {
            // Each body fits by itself. A single guest reply for all four
            // exceeds both the export and SQL limits.
            pool.get().unwrap().execute(
                "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at)
                 SELECT column1, ?1, ?2, column1,
                        CASE WHEN column1='d' THEN 'small' ELSE hex(zeroblob(4200000)) END, 1, 1
                   FROM (VALUES ('a'), ('b'), ('c'), ('d'))",
                rusqlite::params![DEFAULT_ORG_ID, owner],
            ).unwrap();
            let mut store = AddonSource::open(
                rusqlite::Connection::open_in_memory().unwrap(),
                DEFAULT_ORG_ID,
                addon,
                "notes",
                Some(owner),
            )
            .unwrap();
            assert_eq!(
                manager.refresh_knowledge(&mut store, owner, None).unwrap(),
                4
            );
            pool.get()
                .unwrap()
                .execute("UPDATE note_view SET title='edited ' || title", [])
                .unwrap();
            let ids = ["a", "b", "c", "d"].map(String::from).into();
            assert_eq!(
                manager
                    .refresh_knowledge(&mut store, owner, Some(&ids))
                    .unwrap(),
                4
            );
            assert_eq!(
                manager.refresh_knowledge(&mut store, owner, None).unwrap(),
                0
            );
        });
    }

    /// Regression (round 6): the export switched a worker built on demand
    /// to its background identity, which is nobody, so the addon's own SQL
    /// read in `on_collab_access` was refused. The export runs as the system
    /// call it was lent for.
    #[test]
    fn an_export_on_a_worker_built_on_demand_reads_its_sql_store() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let addon = "collab-access-sql";
            let state = crate::dispatch::state::AppState::for_test();
            crate::addon::deadline_fixture::install_sql(&state.db, addon);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager =
                Arc::new(AddonManager::new(state.db.clone(), cipher).expect("addon manager"));
            let exports = ManagerExports(Arc::downgrade(&manager));
            let input = CollabAccessInput {
                store: "docs".into(),
                queries: vec![tentaflow_sdk_spec::CollabAccessQuery {
                    doc_id: "d1".into(),
                    user_id: "u1".into(),
                }],
            };
            assert_eq!(
                exports
                    .access(addon, "org-a", &input)
                    .expect("the export reads its store"),
                CollabAccessOutput { answers: Vec::new() }
            );
        });
    }

    /// B7, rounds 4 and 5: an access decision, for documents and for files
    /// alike, comes only from an executor of the resource's org. With the
    /// addon started for org B, org A's question is answered by a worker of
    /// org A built for it, never by org B's executor over org B's store.
    #[test]
    fn access_is_answered_only_by_an_executor_of_the_resources_org() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = rt.enter();
            let addon = "collab-access-org";
            let state = crate::dispatch::state::AppState::for_test();
            // `on_collab_access` and `on_file_access` answer `{0: []}` (no
            // answer, no access).
            let wat = crate::addon::deadline_fixture::slow_addon_wat().replace(
                "(func (export \"dealloc\") (param i32 i32))",
                "(func (export \"dealloc\") (param i32 i32))
  (func (export \"on_collab_access\")
    (param i32 i32) (param $out i32) (param i32) (param $outlen i32) (result i32)
    (i32.store8 (local.get $out) (i32.const 0xa1))
    (i32.store8 (i32.add (local.get $out) (i32.const 1)) (i32.const 0x00))
    (i32.store8 (i32.add (local.get $out) (i32.const 2)) (i32.const 0x80))
    (i32.store (local.get $outlen) (i32.const 3))
    (i32.const 0))
  (func (export \"on_file_access\")
    (param i32 i32) (param $out i32) (param i32) (param $outlen i32) (result i32)
    (i32.store8 (local.get $out) (i32.const 0xa1))
    (i32.store8 (i32.add (local.get $out) (i32.const 1)) (i32.const 0x00))
    (i32.store8 (i32.add (local.get $out) (i32.const 2)) (i32.const 0x80))
    (i32.store (local.get $outlen) (i32.const 3))
    (i32.const 0))",
            );
            crate::addon::deadline_fixture::install_module(&state.db, addon, &wat);
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
            let manager =
                Arc::new(AddonManager::new(state.db.clone(), cipher).expect("addon manager"));
            manager
                .start_addon(addon, None, Some("org-b".into()))
                .expect("running for org B");
            let exports = ManagerExports(Arc::downgrade(&manager));
            let input = CollabAccessInput {
                store: "docs".into(),
                queries: vec![tentaflow_sdk_spec::CollabAccessQuery {
                    doc_id: "d1".into(),
                    user_id: "u1".into(),
                }],
            };
            assert_eq!(
                exports.access(addon, "org-b", &input).expect("org B answers"),
                CollabAccessOutput { answers: Vec::new() }
            );
            let orgs = |manager: &AddonManager| -> Vec<String> {
                let mut orgs: Vec<String> =
                    crate::addon::deadline_fixture::pooled_orgs(manager, addon)
                        .into_iter()
                        .map(|(_, org)| org)
                        .collect();
                orgs.sort();
                orgs
            };
            assert_eq!(orgs(&manager), ["org-b"]);
            exports.access(addon, "org-a", &input).expect("org A answers");
            assert_eq!(orgs(&manager), ["org-a", "org-b"], "org A got a worker of its own");
            manager.retire_idle_workers(addon, "org-a");
            let files = FileAccessInput {
                store: "files".into(),
                queries: vec![tentaflow_sdk_spec::FileAccessQuery {
                    scope_id: "s1".into(),
                    user_id: "u1".into(),
                }],
            };
            assert_eq!(
                exports.file_access(addon, "org-b", &files).expect("org B answers"),
                FileAccessOutput { answers: Vec::new() }
            );
            exports.file_access(addon, "org-a", &files).expect("org A answers");
            assert_eq!(orgs(&manager), ["org-a", "org-b"], "org A's file got a worker of org A");
        });
    }
}
