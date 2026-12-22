// =============================================================================
// File: lib/collab/logout-guard.js
// Purpose: The deliberate logout asks first (SPEC §2.5): when the page's
//          DocStore holds unsaved changes or versions set aside, a dialog
//          lists those notes and lets the user wait for the save (every Yjs
//          update `Saved` and every source draft `Written`, at most
//          `LOGOUT_SAVE_WAIT_MS`), copy their text, or discard them. A logout
//          ends the session of every tab, so notes unsaved in the others are
//          counted too; they can only be saved there. Only a
//          decision ends the session; every way out without one (Escape,
//          the close button, the backdrop), also while the save is awaited,
//          keeps the user signed in. A forced logout (expired token, another login) never
//          comes here - it wipes the store at once, cancels this logout and
//          removes its dialog, so no note title outlives the session. The
//          deliberate logout's own session change removes the dialog the same
//          way, before the login screen shows.
// Example: if (await confirmLogout()) { ApiBinary.clearSession(); ... }
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { showModalWindow } from '/js/lib/confirm-dialog.js';
import { plainTextOf } from '/js/lib/editor/schema.js';
import { docStoreIfStarted, loadEditorVendor, unsavedElsewhere } from './doc-store.js';

export const LOGOUT_SAVE_WAIT_MS = 10_000;

const t = (key, vars) => I18n.t(`nav.${key}`, vars);

/// Everything of `entry` the user could lose: the note as this tab holds it
/// with its unsaved source text, and the version set aside under its own
/// title, copied as the editor's shelf copies it (`shelvedText`).
function entryText(entry) {
  const parts = [];
  if (entry.holdsPending()) {
    const title = entry.ydoc.getText('title').toString() || t('logout_unsaved_untitled');
    parts.push(`${title}\n\n${plainTextOf(entry.Y, entry.ydoc)}`.trim());
    if (entry.sourceDraft && entry.sourceDraft.state !== 'refused') parts.push(entry.sourceDraft.text.trim());
  }
  if (entry.hasShelved()) parts.push(entry.shelvedText());
  return parts.filter(Boolean).join('\n\n');
}

function listHtml(entries) {
  return entries.map((entry) => `
    <div class="confirm-dlg__item">
      <span>${escapeHtml(entry.title() || t('logout_unsaved_untitled'))}</span>
    </div>`).join('');
}

/// Resolves true when the session may end now, false to stay signed in.
export async function confirmLogout(store = docStoreIfStarted()) {
  const generation = ApiBinary.sessionGeneration();
  const unsaved = () => store?.unsavedEntries() ?? [];
  // Notes of this tab are asked about at once, the answer of the others joins them.
  const others = unsavedElsewhere();
  if (unsaved().length === 0 && (await others) === 0) return ApiBinary.sessionGeneration() === generation;
  await loadEditorVendor();
  // A forced session change while the editor loaded already wiped the store:
  // no dialog, and this logout is no longer the one that ends the session.
  if (ApiBinary.sessionGeneration() !== generation) return false;
  return new Promise((resolve) => {
    const win = document.createElement('tf-window');
    win.setAttribute('title', t('logout_unsaved_title'));
    win.setAttribute('icon', 'alert');
    win.setAttribute('buttons', 'close');
    win.setAttribute('width', '480');
    win.setAttribute('initial-x', 'center');
    win.setAttribute('initial-y', 'center');
    win.classList.add('tf-window--confirm', 'tf-window--confirm-danger');

    const body = document.createElement('div');
    body.slot = 'body';
    body.className = 'confirm-dlg__body';
    const lead = document.createElement('p');
    lead.className = 'confirm-dlg__lead';
    const list = document.createElement('div');
    list.className = 'confirm-dlg__consequences confirm-dlg__consequences--danger';
    const elsewhere = document.createElement('p');
    elsewhere.className = 'confirm-dlg__lead';
    elsewhere.hidden = true;
    body.append(lead, list, elsewhere);
    win.appendChild(body);

    const foot = document.createElement('div');
    foot.slot = 'footer';
    foot.className = 'confirm-dlg__foot';
    const button = (action, variant, label, icon) => {
      const b = document.createElement('tf-button');
      b.setAttribute('variant', variant);
      b.setAttribute('data-action', action);
      if (icon) b.setAttribute('icon', icon);
      b.textContent = label;
      return b;
    };
    const copy = button('copy', 'ghost', t('logout_unsaved_copy'), 'copy');
    const wait = button('wait', 'secondary', t('logout_unsaved_wait'));
    const discard = button('discard', 'danger-solid', t('logout_unsaved_discard'));
    foot.append(copy, wait, discard);
    win.appendChild(foot);

    const refresh = (leadKey) => {
      const entries = unsaved();
      lead.textContent = t(leadKey, { count: entries.length });
      list.innerHTML = listHtml(entries);
      for (const own of [lead, list, copy, wait]) own.hidden = entries.length === 0;
      // Waiting helps only changes that still have a handle to save through.
      const savable = entries.some((e) => e.holdsPending() && e.transport === 'live');
      if (savable) wait.removeAttribute('disabled');
      else wait.setAttribute('disabled', '');
      return entries;
    };
    refresh('logout_unsaved_lead');
    const showOthers = (count) => {
      elsewhere.hidden = count === 0;
      elsewhere.textContent = t('logout_unsaved_elsewhere', { count });
      return count;
    };
    others.then(showOthers);

    let waiting = false;
    // A decision counts only for the session it was asked in.
    const current = () => ApiBinary.sessionGeneration() === generation;
    let decided = false;
    const decide = (result) => {
      if (decided) return;
      decided = true;
      resolve(result && current());
    };
    const settle = showModalWindow(win, false, decide);
    // Any session change while the window is in the page - another login or
    // a rejected token, but also this logout's own `clearSession` - takes it
    // away at once rather than faded, so no note title outlives the session
    // or shows over the login screen. One that comes before a decision
    // settles this logout as cancelled there and then: the store it empties
    // resolves a pending wait, and that wait must not end the new session.
    const offSession = ApiBinary.onSessionChange(() => {
      decide(false);
      win.remove();
    });
    win.addEventListener('closed', () => offSession());

    win.addEventListener('action', (e) => {
      const action = e.detail?.action;
      if (action === 'discard') {
        settle(true);
      } else if (action === 'copy') {
        const text = unsaved().map((entry) => entryText(entry)).join('\n\n---\n\n');
        Promise.resolve()
          .then(() => globalThis.navigator.clipboard.writeText(text))
          .then(() => TfToast.show({ tone: 'success', title: t('logout_unsaved_copied') }))
          .catch(() => TfToast.show({ tone: 'danger', title: t('logout_unsaved_copy_failed') }));
      } else if (action === 'wait' && !waiting) {
        waiting = true;
        wait.setAttribute('disabled', '');
        lead.textContent = t('logout_unsaved_saving');
        store.waitSaved(LOGOUT_SAVE_WAIT_MS).then(unsavedElsewhere).then((count) => {
          waiting = false;
          if (!current()) return;
          // Saved: the session ends. Whatever is still unsaved stays listed
          // for the user's decision, never dropped silently.
          if (refresh('logout_unsaved_left').length + showOthers(count) === 0) settle(true);
        });
      }
    });
  });
}
