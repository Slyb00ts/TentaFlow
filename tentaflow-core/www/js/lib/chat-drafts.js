// =============================================================================
// File: lib/chat-drafts.js - what is written in Chat and not sent yet: the text,
// the files and the picture of every conversation of the person signed in. It is kept in the
// memory of the page only. It outlives the screen, so a look at another one loses
// nothing, and it ends with the session.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { openPicture } from '/js/lib/picture.js';

// Files travel beside the message and the server puts them into the prompt, so they are text
// and they are small. The server checks the same limits; here they spare a needless upload.
export const MAX_FILES = 5;
export const MAX_FILE_BYTES = 256 * 1024;
// The files of all unsent messages together, because each of them waits in memory.
export const MAX_UNSENT_BYTES = 20 * MAX_FILE_BYTES;

// Conversation id -> { text, files, picture }. A file is { name, size, content }, its content null until
// it is read, and then `exact` says that the text is all of its bytes. A picture is { id, name }
// until it is opened, and then it has its `width`, `height` and `preview` as well; the screen adds
// `readers`, which says who can answer about it. What is written before there is any conversation
// waits under the id null.
const drafts = new Map();
// The files of the pictures of this session, by the id of the picture. A conversation keeps only a
// small copy, and a model has to get the very file when its question is asked again.
const originals = new Map();
// Whose they are: the storage key of the account in its organization.
let owner = null;

/** Makes `key` the one whose drafts are kept; those of anybody else are gone. */
export function openDrafts(key) {
  if (key !== owner) dropDrafts();
  owner = key;
}

export function dropDrafts() {
  for (const id of drafts.keys()) forgetDraft(id);
  originals.clear();
  owner = null;
}

ApiBinary.onSessionChange(dropDrafts);

export function draftOf(id) {
  let draft = drafts.get(id);
  if (!draft) drafts.set(id, draft = { text: '', files: [], picture: null });
  return draft;
}

export function hasDraft(id) {
  const draft = drafts.get(id);
  return !!draft && (draft.text.trim() !== '' || draft.files.length > 0 || !!draft.picture);
}

export function moveDraft(from, to) {
  const draft = drafts.get(from);
  if (!draft) return;
  drafts.delete(from);
  drafts.set(to, draft);
}

export function forgetDraft(id) {
  const draft = drafts.get(id);
  // A file or a picture still being read looks for its place here.
  if (draft) Object.assign(draft, { files: [], picture: null });
  drafts.delete(id);
}

function unsentBytes() {
  let bytes = 0;
  for (const draft of drafts.values()) for (const file of draft.files) bytes += file.size;
  return bytes;
}

/**
 * Takes a place in the draft for a picked file and reads it there. Resolves to the reason it was
 * refused (the ending of an `attach_*` text), or to undefined.
 */
export async function addFile(draft, file) {
  if (draft.files.length >= MAX_FILES) return 'limit';
  if (file.size > MAX_FILE_BYTES) return 'too_big';
  if (unsentBytes() + file.size > MAX_UNSENT_BYTES) return 'unsent_limit';
  // The place is taken before the file is read, so two quick choices are counted together.
  const entry = { name: file.name, size: file.size, content: null };
  draft.files.push(entry);
  const { content, refused } = await file.arrayBuffer().then(textOf, () => ({ refused: 'read_failed' }));
  const place = draft.files.indexOf(entry);
  // Taken out meanwhile, or the session ended.
  if (place < 0) return undefined;
  if (refused) draft.files.splice(place, 1);
  else Object.assign(entry, { content, exact: true });
  return refused;
}

/**
 * Puts a picked picture into the draft, in place of the one it had, and opens it there. Resolves to
 * the picture, or to null when it was taken out meanwhile; rejects with `PictureRefused`, and then
 * the draft has the one it had.
 */
export async function addPicture(draft, file) {
  const before = draft.picture;
  const picture = { id: crypto.randomUUID(), name: file.name };
  draft.picture = picture;
  try {
    const { width, height, preview } = await openPicture(file);
    if (draft.picture !== picture) return null;
    originals.set(picture.id, file);
    return Object.assign(picture, { width, height, preview });
  } catch (err) {
    if (draft.picture !== picture) return null;
    draft.picture = before?.readers ? before : null;
    throw err;
  }
}

/** The file of a picture added in this session; undefined for any other. */
export const originalOf = (id) => originals.get(id);

// The text of a file, or why it has none. The mark of the encoding stays in it, so the server is
// sent the very bytes that were picked.
function textOf(buffer) {
  const bytes = new Uint8Array(buffer);
  const startsWith = (...head) => head.every((byte, i) => bytes[i] === byte);
  // UTF-16 is text in another encoding, although every other byte of it may be a NUL.
  const utf16 = startsWith(0xff, 0xfe) || startsWith(0xfe, 0xff);
  const pdf = startsWith(0x25, 0x50, 0x44, 0x46, 0x2d);
  if (pdf || (!utf16 && bytes.includes(0))) return { refused: 'binary' };
  try {
    const content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
    return content.trim() ? { content } : { refused: 'empty' };
  } catch {
    return { refused: 'encoding' };
  }
}
