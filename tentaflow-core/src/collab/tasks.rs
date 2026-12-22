// =============================================================================
// File: collab/tasks.rs - work a room does for one handle beside editing:
//       read grants for the document's attachments, external images loaded
//       through Core's public-URL guard (and saved as attachments), and
//       dictation recordings transcribed through the addon's STT alias. Every
//       task answers only the connection of the handle that asked and holds
//       one of a bounded number of task slots; what a task leaves behind
//       (grants, recordings) is bound to the handle and dropped when it
//       closes. A task re-checks the handle after its blocking work, so a
//       revoke in the middle undoes what it made.
// Example: let frame = tasks::read_attachment(&*exports, &handle, &decl, id);
// =============================================================================

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_sdk_spec::{CollabFrame, CollabTaskError, COLLAB_EXTERNAL_IMAGE_MAX_BYTES};

use super::handles::Handle;
use super::hooks::AddonExports;
use super::CollabStoreDecl;
use crate::addon::files::access::{mint, revoke, revoke_handle, GrantBinding};
use crate::addon::files::store::{
    commit, load_row, stage_chunk, CommitGuard, CommitRequest, StageOutcome, Stager, WriterLease,
};
use crate::addon::files::{on_phone, FileError, FileStoreDecl};
use crate::addon::host_functions::abi_helpers::PayloadKind;
use crate::web_research::WebResearchError;

/// Partial transcriptions of one handle are at least this far apart (plan
/// A.6.5: without partial hypotheses from the service the browser sends the
/// growing recording again while the user speaks).
pub const PARTIAL_INTERVAL: Duration = Duration::from_millis(1500);
/// Transcriptions one user may run in one addon instance per minute,
/// partial and final together.
pub const TRANSCRIPTIONS_PER_MINUTE: usize = 40;
/// Tasks running at once in the process; one more is refused at once.
pub const MAX_TASKS: usize = 32;
/// Tasks one user runs at once in one addon instance.
pub const MAX_TASKS_PER_USER: usize = 4;
/// Largest dictation recording: the STT ABI's inline audio limit.
pub const MAX_RECORDING_BYTES: usize = PayloadKind::AudioInline.max_bytes();
/// A recording (finished or not) not transcribed within this is dropped.
pub const RECORDING_TTL: Duration = Duration::from_secs(120);
/// Recordings one handle holds at once (the growing buffer of partial
/// hypotheses is one new recording each time).
const MAX_RECORDINGS_PER_HANDLE: usize = 4;
/// Recording bytes held in the whole process.
const MAX_RECORDING_BYTES_TOTAL: usize = 256 * 1024 * 1024;
/// Longest attachment name kept from an image URL.
const MAX_IMAGE_NAME_CHARS: usize = 120;

const PERM_FILE_READ: &str = "file.read";
const PERM_FILE_WRITE: &str = "file.write";
const PERM_STT: &str = "stt";
const PERM_AUDIO_CAPTURE: &str = "audio.capture";

type UserKey = (String, String, String);

fn user_key(h: &Handle) -> UserKey {
    (
        h.room.org_id.clone(),
        h.room.addon_id.clone(),
        h.user_id.clone(),
    )
}

// -----------------------------------------------------------------------------
// Task slots
// -----------------------------------------------------------------------------

#[derive(Default)]
struct Running {
    total: usize,
    per_user: HashMap<UserKey, usize>,
}

fn running() -> &'static Mutex<Running> {
    static RUNNING: OnceLock<Mutex<Running>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// One running task; released when dropped.
pub(crate) struct TaskSlot {
    key: UserKey,
}

impl Drop for TaskSlot {
    fn drop(&mut self) {
        let mut running = running().lock();
        running.total = running.total.saturating_sub(1);
        if let Some(n) = running.per_user.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                running.per_user.remove(&self.key);
            }
        }
    }
}

/// A slot for one blocking task of the handle's user, or `None` when the
/// process or the user is at its limit: the task is refused, never queued.
pub(crate) fn task_slot(h: &Handle) -> Option<TaskSlot> {
    let key = user_key(h);
    let mut running = running().lock();
    let mine = running.per_user.get(&key).copied().unwrap_or(0);
    if running.total >= MAX_TASKS || mine >= MAX_TASKS_PER_USER {
        return None;
    }
    running.total += 1;
    running.per_user.insert(key.clone(), mine + 1);
    Some(TaskSlot { key })
}

// -----------------------------------------------------------------------------
// Attachments
// -----------------------------------------------------------------------------

/// The `[[file_store]]` holding the attachments of the room's documents.
pub(crate) fn attachment_store(
    org: &str,
    addon: &str,
    decl: &CollabStoreDecl,
) -> Option<FileStoreDecl> {
    let name = decl.file_store.as_deref()?;
    crate::addon::storage_sql::get_addon_pool(org, addon)?.file_store(name)
}

/// A read grant for an attachment of the handle's document. Another
/// document's file, a deleted one, an unknown id and a user without
/// "file.read" all answer the same frame without a grant.
pub(crate) fn read_attachment(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
    file_id: String,
) -> CollabFrame {
    let grant = attachment_grant(exports, h, decl, &file_id);
    CollabFrame::Attachment {
        handle: h.id,
        file_id,
        grant: grant.as_ref().map(|(g, _, _)| g.clone()),
        expires_ms: grant.as_ref().map(|(_, e, _)| *e),
        name: grant.map(|(_, _, name)| name),
        error: None,
    }
}

fn attachment_grant(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
    file_id: &str,
) -> Option<(String, i64, String)> {
    if h.is_closed()
        || !exports
            .permitted(
                &h.room.addon_id,
                &h.room.org_id,
                &h.user_id,
                &[PERM_FILE_READ],
            )
            .unwrap_or(false)
    {
        return None;
    }
    exports.local_store(&h.room, decl, None, None).ok()?;
    let store = attachment_store(&h.room.org_id, &h.room.addon_id, decl)?;
    let row = load_row(&h.room.org_id, &h.room.addon_id, &store, file_id)
        .ok()
        .flatten()
        .filter(|row| !row.deleted && row.scope_id == h.room.doc_id)?;
    let (grant, expires_ms) = mint(GrantBinding {
        connection_id: h.connection_id,
        user_id: h.user_id.clone(),
        org_id: h.room.org_id.clone(),
        addon_id: h.room.addon_id.clone(),
        store: store.name.clone(),
        file_id: row.id,
        scope_id: row.scope_id,
        sha256: row.sha256,
        collab_handle: Some(h.id),
    })
    .ok()?;
    // The handle closes first and drops its grants after: a grant minted
    // past that drop is seen closed here.
    if h.is_closed() {
        revoke(&grant);
        return None;
    }
    Some((grant, expires_ms, row.name))
}

/// Commits a staged upload as an attachment of the handle's document; the
/// new file id. A draft's parent row is written in the same transaction as
/// the attachment's metadata (the row refers to it) and the addon hears
/// `collab.created` only after that committed. The handle is held open
/// (`hold_open`) from the metadata write through its read-back, so it cannot
/// close in between and nothing written is ever taken back.
pub(crate) fn commit_attachment(
    exports: &dyn AddonExports,
    h: &Handle,
    store: &FileStoreDecl,
    staged_ref: &str,
    name: &str,
) -> Result<String, FileError> {
    let room = super::global().room_of(h).ok_or(FileError::NotFound)?;
    // Every first write of a room goes one at a time: keystrokes or a
    // markdown write cannot insert the parent row beside this commit.
    let _first = room.first_write_lock();
    let pending = room.pending_create_row();
    let hold = || {
        h.hold_open()
            .filter(|_| h.can_write())
            .map(|gate| Box::new(gate) as WriterLease<'_>)
    };
    let guard = CommitGuard {
        authorization: super::store::write_epoch(
            &room.key,
            &room.decl,
            &h.user_id,
            h.authority.get().map(AsRef::as_ref),
        )
        .map_err(|_| FileError::NotFound)?
        .map(super::store::WriteGuard::Session),
        key: &room.key,
        decl: &room.decl,
        hold: &hold,
        create_row: pending.as_ref().map(|c| {
            (
                c.query.as_str(),
                c.params.as_slice(),
                room.decl.parent_table.as_str(),
            )
        }),
        parent_written: Cell::new(false),
    };
    let committed = commit(&CommitRequest {
        org_id: &h.room.org_id,
        addon_id: &h.room.addon_id,
        decl: store,
        staged_ref,
        scope_id: &h.room.doc_id,
        name,
        mode: None,
        user_id: Some(&h.user_id),
        quota_bytes: exports.file_quota(&h.room.addon_id),
        phone: on_phone(),
        guard: Some(&guard),
    });
    // The parent row and the file row are written together while the
    // handle is held open, so a written parent always has its attachment.
    if guard.parent_written.get() && room.mark_created() {
        super::room_created(&room, h.user_id.clone());
    }
    Ok(committed?.file_id)
}

/// Whether the handle may add attachments: an open Write handle of a user
/// with "file.write", on a collab store that has a file store.
pub(crate) fn attachment_target(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
) -> Option<FileStoreDecl> {
    if !h.can_write()
        || h.is_closed()
        || !exports
            .permitted(
                &h.room.addon_id,
                &h.room.org_id,
                &h.user_id,
                &[PERM_FILE_WRITE],
            )
            .unwrap_or(false)
    {
        return None;
    }
    exports.local_store(&h.room, decl, None, None).ok()?;
    attachment_store(&h.room.org_id, &h.room.addon_id, decl)
}

// -----------------------------------------------------------------------------
// External images (J13)
// -----------------------------------------------------------------------------

/// Loads an external image through the public-URL guard; with `save` it
/// becomes an attachment of the document instead of travelling back.
pub(crate) fn fetch_image(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
    seq: u64,
    url: &str,
    save: bool,
) -> CollabFrame {
    let failed = |error: CollabTaskError| refused_image(h.id, seq, error);
    let target = if save {
        match attachment_target(exports, h, decl) {
            Some(store) => Some(store),
            None => return failed(CollabTaskError::Denied),
        }
    } else {
        None
    };
    let (mime, bytes) = match crate::web_research::reader::fetch_public_image(
        url,
        COLLAB_EXTERNAL_IMAGE_MAX_BYTES as u64,
    ) {
        Ok(image) => image,
        Err(e) => {
            let error = match e {
                WebResearchError::PolicyDenied(_) => CollabTaskError::PrivateAddress,
                WebResearchError::Extraction(_) => CollabTaskError::NotImage,
                WebResearchError::BodyTooLarge => CollabTaskError::TooLarge,
                _ => CollabTaskError::Failed,
            };
            tracing::debug!(addon = %h.room.addon_id, error = error.as_str(), "collab: external image refused");
            return failed(error);
        }
    };
    let Some(store) = target else {
        return CollabFrame::FetchedImage {
            handle: h.id,
            seq,
            error: None,
            mime: Some(mime),
            data: Some(bytes),
            file_id: None,
        };
    };
    match save_image(exports, h, &store, url, &mime, &bytes) {
        Ok(file_id) => CollabFrame::FetchedImage {
            handle: h.id,
            seq,
            error: None,
            mime: Some(mime),
            data: None,
            file_id: Some(file_id),
        },
        Err(e) => {
            tracing::warn!(addon = %h.room.addon_id, error = e.kind(), "collab: external image not saved");
            failed(match e {
                FileError::TooLarge | FileError::TooLargeOnPhone => CollabTaskError::TooLarge,
                FileError::QuotaExceeded | FileError::RateLimited => CollabTaskError::RateLimited,
                FileError::MimeRefused => CollabTaskError::NotImage,
                _ => CollabTaskError::Failed,
            })
        }
    }
}

/// `FetchedImage` carrying only an error.
pub(crate) fn refused_image(handle: u64, seq: u64, error: CollabTaskError) -> CollabFrame {
    CollabFrame::FetchedImage {
        handle,
        seq,
        error: Some(error),
        mime: None,
        data: None,
        file_id: None,
    }
}

fn save_image(
    exports: &dyn AddonExports,
    h: &Handle,
    store: &FileStoreDecl,
    url: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<String, FileError> {
    let upload_id = format!("img-{:016x}", super::random_id());
    let stager = Stager::Browser {
        user_id: h.user_id.clone(),
        connection_id: h.connection_id,
    };
    let staged = stage_chunk(
        &h.room.org_id,
        &h.room.addon_id,
        store,
        &stager,
        &upload_id,
        0,
        1,
        mime,
        bytes,
        on_phone(),
    )?;
    let StageOutcome::Staged { staged_ref, .. } = staged else {
        return Err(FileError::Invalid);
    };
    commit_attachment(exports, h, store, &staged_ref, &image_name(url))
}

/// The last path segment of an image URL, as an attachment name.
fn image_name(url: &str) -> String {
    let name: String = url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back().map(str::to_owned))
        })
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_IMAGE_NAME_CHARS)
        .collect();
    if name.is_empty() {
        "image".to_string()
    } else {
        name
    }
}

// -----------------------------------------------------------------------------
// Dictation recordings (A.6.5, J14)
// -----------------------------------------------------------------------------

/// A dictation recording held in memory for one `Transcribe` of its handle.
/// It never reaches a store: it is personal data serving one transcription.
struct Recording {
    handle: u64,
    org_id: String,
    addon_id: String,
    user_id: String,
    upload_id: String,
    mime: String,
    total: u32,
    next_seq: u32,
    bytes: Vec<u8>,
    /// The reference `Transcribe` names, once the last chunk arrived.
    reference: Option<String>,
    touched: Instant,
}

fn recordings() -> &'static Mutex<Vec<Recording>> {
    static RECORDINGS: OnceLock<Mutex<Vec<Recording>>> = OnceLock::new();
    RECORDINGS.get_or_init(Default::default)
}

/// Why a recording chunk was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordingRefusal {
    /// Not an open Write handle of a user holding "audio.capture" and
    /// "stt" in an addon with an `stt_alias`.
    Denied,
    TooLarge,
    /// Out of order, a different chunk count, or an upload id already used.
    Sequence,
    /// The handle or the process holds as many recordings as it may.
    Busy,
}

pub(super) fn dictation_allowed(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
) -> bool {
    h.can_write()
        && !h.is_closed()
        && decl.stt_alias.is_some()
        && exports
            .permitted(
                &h.room.addon_id,
                &h.room.org_id,
                &h.user_id,
                &[PERM_AUDIO_CAPTURE, PERM_STT],
            )
            .unwrap_or(false)
}

/// Accepts one chunk of a dictation recording of the handle. The upload is
/// bound to the handle (and so to its user and connection) at its first
/// chunk; chunks come in order. The last chunk answers the reference
/// `Transcribe` names.
#[allow(clippy::too_many_arguments)]
pub(crate) fn accept_recording_chunk(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
    upload_id: &str,
    seq: u32,
    total: u32,
    mime: &str,
    chunk: &[u8],
    now: Instant,
) -> Result<Option<String>, RecordingRefusal> {
    if !dictation_allowed(exports, h, decl) {
        return Err(RecordingRefusal::Denied);
    }
    let mut dropped = Vec::new();
    let outcome = {
        let mut all = recordings().lock();
        dropped.extend(take_expired(&mut all, now));
        add_chunk(
            &mut all,
            &mut dropped,
            h,
            upload_id,
            seq,
            total,
            mime,
            chunk,
            now,
        )
    };
    discard(exports, dropped, "not_transcribed");
    outcome
}

#[allow(clippy::too_many_arguments)]
fn add_chunk(
    all: &mut Vec<Recording>,
    dropped: &mut Vec<Recording>,
    h: &Handle,
    upload_id: &str,
    seq: u32,
    total: u32,
    mime: &str,
    chunk: &[u8],
    now: Instant,
) -> Result<Option<String>, RecordingRefusal> {
    // `handle_closed` marks the handle closed before it takes this lock to
    // drop the handle's recordings, so one checked here is never left.
    if h.is_closed() {
        return Err(RecordingRefusal::Denied);
    }
    let held: usize = all.iter().map(|r| r.bytes.len()).sum();
    if held + chunk.len() > MAX_RECORDING_BYTES_TOTAL {
        return Err(RecordingRefusal::Busy);
    }
    let at = all
        .iter()
        .position(|r| r.handle == h.id && r.upload_id == upload_id);
    let at = match (at, seq) {
        (Some(_), 0) => return Err(RecordingRefusal::Sequence),
        (None, 0) => {
            if all.iter().filter(|r| r.handle == h.id).count() >= MAX_RECORDINGS_PER_HANDLE {
                return Err(RecordingRefusal::Busy);
            }
            if chunk.len() > MAX_RECORDING_BYTES {
                return Err(RecordingRefusal::TooLarge);
            }
            all.push(Recording {
                handle: h.id,
                org_id: h.room.org_id.clone(),
                addon_id: h.room.addon_id.clone(),
                user_id: h.user_id.clone(),
                upload_id: upload_id.to_owned(),
                mime: mime.to_owned(),
                total,
                next_seq: 0,
                bytes: Vec::new(),
                reference: None,
                touched: now,
            });
            all.len() - 1
        }
        (Some(at), _) => at,
        (None, _) => return Err(RecordingRefusal::Sequence),
    };
    let recording = &mut all[at];
    if recording.reference.is_some() || recording.next_seq != seq || recording.total != total {
        dropped.push(all.remove(at));
        return Err(RecordingRefusal::Sequence);
    }
    if recording.bytes.len() + chunk.len() > MAX_RECORDING_BYTES {
        dropped.push(all.remove(at));
        return Err(RecordingRefusal::TooLarge);
    }
    recording.bytes.extend_from_slice(chunk);
    recording.next_seq += 1;
    recording.touched = now;
    if recording.next_seq < total {
        return Ok(None);
    }
    let reference = format!("rec-{:016x}", super::random_id());
    recording.reference = Some(reference.clone());
    Ok(Some(reference))
}

fn expired(recording: &Recording, now: Instant) -> bool {
    now.duration_since(recording.touched) >= RECORDING_TTL
}

/// Removes the recordings past [`RECORDING_TTL`].
fn take_expired(all: &mut Vec<Recording>, now: Instant) -> Vec<Recording> {
    let (gone, kept) = std::mem::take(all)
        .into_iter()
        .partition(|r| expired(r, now));
    *all = kept;
    gone
}

/// The one way a recording leaves memory without a transcription: one audit
/// row per finished recording. Called outside the recordings lock.
fn discard(exports: &dyn AddonExports, dropped: Vec<Recording>, detail: &str) {
    for r in dropped.iter().filter(|r| r.reference.is_some()) {
        exports.audit(
            &r.addon_id,
            &r.org_id,
            &r.user_id,
            "collab.transcribe",
            "discarded",
            Some(detail),
        );
        tracing::debug!(org = %r.org_id, addon = %r.addon_id, bytes = r.bytes.len(), "collab: dictation recording dropped");
    }
}

/// Drops the recordings past [`RECORDING_TTL`]; run by the room
/// maintenance tick, so an abandoned recording does not wait for the next
/// upload.
pub(crate) fn sweep_recordings(now: Instant) {
    let dropped = take_expired(&mut recordings().lock(), now);
    if !dropped.is_empty() {
        if let Some(exports) = super::hooks::exports() {
            discard(&*exports, dropped, "expired");
        }
    }
}

/// Drops a finished recording of the handle unread: its `Transcribe` was
/// refused before a task could take it.
pub(crate) fn discard_recording(exports: &dyn AddonExports, h: &Handle, reference: &str) {
    if let Some(recording) = take_recording(exports, h, reference, Instant::now()) {
        discard(exports, vec![recording], "refused");
    }
}

/// Removes a finished recording of the handle. One past [`RECORDING_TTL`]
/// is discarded and not returned.
fn take_recording(
    exports: &dyn AddonExports,
    h: &Handle,
    reference: &str,
    now: Instant,
) -> Option<Recording> {
    let recording = {
        let mut all = recordings().lock();
        let at = all
            .iter()
            .position(|r| r.handle == h.id && r.reference.as_deref() == Some(reference))?;
        all.remove(at)
    };
    if expired(&recording, now) {
        discard(exports, vec![recording], "expired");
        return None;
    }
    Some(recording)
}

// -----------------------------------------------------------------------------
// Dictation transcription
// -----------------------------------------------------------------------------

#[derive(Default)]
struct DictationLimits {
    /// Last partial transcription per handle.
    partial: HashMap<u64, Instant>,
    /// Starts per (org, addon, user) within the last minute.
    recent: HashMap<UserKey, VecDeque<Instant>>,
}

fn limits() -> &'static Mutex<DictationLimits> {
    static LIMITS: OnceLock<Mutex<DictationLimits>> = OnceLock::new();
    LIMITS.get_or_init(Default::default)
}

/// Admits one transcription: partial ones at most every
/// [`PARTIAL_INTERVAL`] per handle, all of them within
/// [`TRANSCRIPTIONS_PER_MINUTE`] per user and instance.
fn admit(h: &Handle, final_: bool, now: Instant) -> bool {
    let mut limits = limits().lock();
    // `handle_closed` clears the handle's entry under this lock after the
    // handle was marked closed; a closed handle must not write it again.
    if h.is_closed() {
        return false;
    }
    if !final_
        && limits
            .partial
            .get(&h.id)
            .is_some_and(|last| now.duration_since(*last) < PARTIAL_INTERVAL)
    {
        return false;
    }
    let window = Duration::from_secs(60);
    limits.recent.retain(|_, starts| {
        starts
            .back()
            .is_some_and(|t| now.duration_since(*t) < window)
    });
    let starts = limits.recent.entry(user_key(h)).or_default();
    while starts
        .front()
        .is_some_and(|t| now.duration_since(*t) >= window)
    {
        starts.pop_front();
    }
    if starts.len() >= TRANSCRIPTIONS_PER_MINUTE {
        return false;
    }
    starts.push_back(now);
    if final_ {
        limits.partial.remove(&h.id);
    } else {
        limits.partial.insert(h.id, now);
    }
    true
}

/// Transcribes one dictation recording of the handle and drops it, whatever
/// the outcome. Refused - the recording dropped unread - without an open
/// Write handle, without "audio.capture" and "stt" for (addon, user),
/// without the store's `stt_alias` bound to a live target, and over the
/// rate limit. Every outcome is audited.
pub(crate) fn transcribe(
    exports: &dyn AddonExports,
    h: &Handle,
    decl: &CollabStoreDecl,
    reference: &str,
    seq: u64,
    final_: bool,
    now: Instant,
) -> CollabFrame {
    let addon = h.room.addon_id.as_str();
    let answer = |text: String, error: Option<CollabTaskError>| CollabFrame::Transcript {
        handle: h.id,
        seq,
        text,
        final_,
        error,
    };
    let audit = |result: &str, detail: Option<&str>| {
        exports.audit(addon, &h.room.org_id, &h.user_id, "collab.transcribe", result, detail)
    };
    let alias = decl
        .stt_alias
        .as_deref()
        .filter(|_| dictation_allowed(exports, h, decl));
    // A refusal drops the recording unread; the refusal is its audit row.
    let refuse = |detail: &str, error: CollabTaskError| {
        drop(take_recording(exports, h, reference, now));
        audit("denied", Some(detail));
        answer(String::new(), Some(error))
    };
    let Some(alias) = alias else {
        return refuse("permission", CollabTaskError::Denied);
    };
    if !exports.stt_bound(addon, alias) {
        return refuse("stt_alias_unbound", CollabTaskError::Denied);
    }
    if !admit(h, final_, now) {
        return refuse("rate_limited", CollabTaskError::RateLimited);
    }
    let Some(recording) = take_recording(exports, h, reference, now) else {
        audit("error", Some("recording_not_found"));
        return answer(String::new(), Some(CollabTaskError::NotFound));
    };
    match exports.transcribe(
        addon,
        &h.room.org_id,
        &h.user_id,
        recording.bytes,
        &recording.mime,
        alias,
    ) {
        Ok(text) => {
            audit("ok", None);
            answer(text, None)
        }
        Err(e) => {
            tracing::warn!(addon = %addon, error = %e, "collab: dictation transcription failed");
            audit("error", Some("transcription_failed"));
            answer(String::new(), Some(CollabTaskError::Failed))
        }
    }
}

/// Drops what a closed handle left behind: its attachment read grants, its
/// recordings (audited when finished) and its rate state. Called after the
/// handle was marked closed.
pub(crate) fn handle_closed(handle: u64) {
    revoke_handle(handle);
    limits().lock().partial.remove(&handle);
    let dropped: Vec<Recording> = {
        let mut all = recordings().lock();
        let (dropped, kept) = std::mem::take(&mut *all)
            .into_iter()
            .partition(|r| r.handle == handle);
        *all = kept;
        dropped
    };
    if !dropped.is_empty() {
        if let Some(exports) = super::hooks::exports() {
            discard(&*exports, dropped, "handle_closed");
        }
    }
}
