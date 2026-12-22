// =============================================================================
// File: lib/collab/doc-tasks.js
// Purpose: Markdown tasks of a collab document. The browser has no markdown
//          parser (plan D4): the canonical source of the note, its write-back
//          and pasted markdown all go through Core's converter.
//          - readSource: `GetSource` -> `Source{text, sha256}`.
//          - applySource: `ApplyMarkdown{seq, text, base_sha256}`; Core
//            answers every write with `Written{seq, error?}`.
//          - insertMarkdown: `InsertMarkdown{seq, text, at, dictated, anchor?,
//            head?, seen?}`, its blocks before the top-level block the Yjs
//            relative position `at` names, the content between `anchor` and
//            `head` that the state vector `seen` covers deleted in the same
//            write; same answer.
//          - getVersion: `GetVersion{seq, version_id}` -> `VersionState{state?,
//            error?}`, the version as a Yjs v1 update of a fresh document (a
//            large one arrives in `Part` frames, joined by the collab client).
//          - markVersion / restoreVersion: `MarkVersion{seq, name}` and
//            `RestoreVersion{seq, version_id, base}`, answered by `Written`.
//          The version list itself comes with `Versions` (doc-store.js).
// Example: const { text, sha256 } = await readSource(entry);
//          const result = await applySource(entry, edited, sha256); // 'written' | 'stale' | ...
// =============================================================================

/// The canonical markdown of the note and its SHA-256; rejects when Core
/// could not produce it now.
export async function readSource(entry) {
  const reply = await entry.request({ kind: 'get_source' }, (f) => f.kind === 'source' || f.kind === 'resync');
  if (reply.kind !== 'source') throw new Error('busy');
  return { text: reply.text, sha256: reply.sha256 };
}

// Core's answer to one markdown write, by its sequence number:
// `written`, `stale` (the note or the position moved on: read it again),
// `rate_limited`, `denied`, `too_large`, `note_full` (the note would pass
// its size limit), `failed`; `unsent` when the frame
// never reached the room (offline, closed handle), `no_answer` when it was
// sent but no `Written` came back (the write may or may not have landed).
function write(entry, frame) {
  const seq = entry.nextTaskSeq();
  return entry.request({ ...frame, seq }, (f) => f.kind === 'written' && f.seq === seq).then(
    (reply) => reply.error || 'written',
    (error) => (error?.message === 'timeout' ? 'no_answer' : 'unsent'),
  );
}

/// Writes `text` over the note when it still has the source `base` named.
export function applySource(entry, text, base) {
  return write(entry, { kind: 'apply_markdown', text, baseSha256: base });
}

/// Inserts markdown before top-level block `at` (encoded Yjs relative
/// position); `dictated` marks text a dictation produced; `selection`
/// (`{anchor, head, seen}`, see `pasteSelection`) is deleted in the same write.
export function insertMarkdown(entry, text, at, dictated = false, selection = null) {
  return write(entry, { kind: 'insert_markdown', text, at, dictated, ...(selection || {}) });
}

/// The state of version `versionId` (Uint8Array, Yjs v1 update). Rejects
/// with `Error(code)`: a `CollabTaskError` name (`not_ready` while this node
/// lacks updates the version is made of, `too_large`, `not_found`,
/// `denied`, `rate_limited`, `failed`), `unsent` or `no_answer`.
export async function getVersion(entry, versionId) {
  const seq = entry.nextTaskSeq();
  let reply;
  try {
    reply = await entry.request({ kind: 'get_version', seq, versionId }, (f) => f.kind === 'version_state' && f.seq === seq);
  } catch (error) {
    throw new Error(error?.message === 'timeout' ? 'no_answer' : 'unsent');
  }
  if (reply.error || !reply.state) throw new Error(reply.error || 'failed');
  return reply.state;
}

/// Names the current point of the history: the newest version when the
/// note did not change since it, otherwise a new version. Same outcomes as
/// `applySource`.
export function markVersion(entry, name) {
  return write(entry, { kind: 'mark_version', name });
}

/// Writes version `versionId` back over the live note as new changes.
/// `base` is the snapshot (`Y.encodeSnapshot(Y.snapshot(doc))`: delete set
/// and state vector) of the copy the user compared against; Core answers `stale` when the note changed since, and
/// the caller shows the comparison again instead of retrying. Same outcomes
/// as `applySource`.
export function restoreVersion(entry, versionId, base) {
  return write(entry, { kind: 'restore_version', versionId, base });
}
