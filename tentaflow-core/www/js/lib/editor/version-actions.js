// =============================================================================
// File: lib/editor/version-actions.js
// Purpose: What the version history (DocHistory) and the comparison in the
//          editor share (N08): how a version is named and described, its
//          authors as avatars in their presence colour, and the two writes
//          a user starts from either place - naming the current point of
//          the history (`MarkVersion`) and restoring a version as new
//          changes on top of it (`RestoreVersion`). Both ask first, show
//          Core's outcome as a toast and resolve with it.
// Example: row.append(versionAvatars(entry.versions[0].authors));
//          const outcome = await restoreVersionFlow(entry, version, base, t);
// =============================================================================

import { presenceColor } from '/js/lib/collab/presence.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import { markVersion, restoreVersion } from '/js/lib/collab/doc-tasks.js';
import { confirmDialog, promptDialog } from '/js/lib/confirm-dialog.js';

// tf-toast and tf-avatar come from components/index.js like every component; this
// module is reached from the SDK runtime, whose renderer tests rely on their
// own component stubs, so it does not define components itself.
const showToast = (options) => customElements.get('tf-toast').show(options);

// Core refuses an empty name and one longer than this.
const VERSION_NAME_MAX = 120;

/// `restore` | `named` | `write` | `session`: what made the version.
export function versionKind(version) {
  if (version.kind === 'restore') return 'restore';
  if (version.name) return 'named';
  return version.kind === 'write' ? 'write' : 'session';
}

function initials(name) {
  const words = String(name || '').trim().split(/\s+/).filter(Boolean);
  if (!words.length) return '?';
  return (words.length > 1 ? words[0][0] + words[words.length - 1][0] : words[0].slice(0, 2)).toUpperCase();
}

/// The authors of a version as avatars, each in the colour of their tone.
export function versionAvatars(authors, size = 'xs') {
  const host = document.createElement('span');
  host.className = 'tf-version-avatars';
  for (const author of authors ?? []) {
    const avatar = document.createElement('tf-avatar');
    avatar.setAttribute('size', size);
    avatar.setAttribute('initials', initials(author.name));
    avatar.setAttribute('color', presenceColor(author.tone));
    avatar.title = author.name;
    host.append(avatar);
  }
  return host;
}

export function authorNames(authors) {
  return (authors ?? []).map((a) => a.name).join(', ');
}

const locale = () => document.documentElement.lang || undefined;

export function formatDate(ms) {
  return dateTimeFormat(locale(), { year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(ms));
}

export function formatTime(ms) {
  return dateTimeFormat(locale(), { hour: '2-digit', minute: '2-digit' }).format(new Date(ms));
}

/// "Wersja 21 · oznaczona".
export function versionTitle(t, version) {
  return `${t('rich_editor_version', { n: version.number })} · ${t(`version_kind_${versionKind(version)}`)}`;
}

/// What sets the version apart: its name, the version it restored or, for
/// the first one, that it created the note.
export function versionDetail(t, version) {
  if (version.kind === 'restore' && version.restoredFrom) return t('version_restored_from', { n: version.restoredFrom });
  if (version.name) return t('version_name', { name: version.name });
  if (version.number === 1) return t('version_created');
  return '';
}

export function charsText(t, version) {
  if (version.number === 1 && !version.del) return t('version_chars_start', { count: version.ins });
  return t('version_chars', { ins: version.ins, del: version.del });
}

/// i18n text of a refused or failed version task.
export function versionError(t, code) {
  const known = ['not_ready', 'too_large', 'not_found', 'denied', 'rate_limited', 'unsent', 'no_answer', 'stale'];
  return t(`version_error_${known.includes(code) ? code : 'failed'}`);
}

/// Names the current point of the history. Resolves with Core's outcome,
/// or null when the user cancelled.
export async function markVersionFlow(entry, t) {
  const name = await promptDialog({
    title: t('version_mark'),
    icon: 'star',
    label: t('version_mark_label'),
    placeholder: t('version_mark_placeholder'),
    hint: t('version_mark_hint'),
    maxLength: VERSION_NAME_MAX,
    confirmLabel: t('version_mark_ok'),
    cancelLabel: t('version_cancel'),
  });
  if (!name) return null;
  const outcome = await markVersion(entry, name);
  if (outcome === 'written') showToast({ tone: 'success', title: t('version_marked', { name }) });
  else showToast({ tone: 'danger', title: versionError(t, outcome) });
  return outcome;
}

/// Restores `version` as new changes on top of the history. Resolves with
/// Core's outcome, or null when the user cancelled.
export async function restoreVersionFlow(entry, version, base, t) {
  const ok = await confirmDialog({
    title: t('version_restore_title', { n: version.number }),
    lead: t('version_restore_text', { date: `${formatDate(version.createdMs)} ${formatTime(version.createdMs)}` }),
    confirmLabel: t('version_restore_ok'),
    cancelLabel: t('version_cancel'),
    confirmIcon: 'restore',
    variant: 'primary',
  });
  if (!ok) return null;
  const outcome = await restoreVersion(entry, version.id, base);
  if (outcome === 'written') showToast({ tone: 'success', title: t('version_restored', { n: version.number }) });
  else if (outcome === 'stale') showToast({ tone: 'warning', title: t('version_restore_stale') });
  else showToast({ tone: 'danger', title: versionError(t, outcome) });
  return outcome;
}
