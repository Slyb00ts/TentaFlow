// =============================================================================
// File: modules/audit/requests/keep.js
// Purpose: The window "Keeping requests": after how long they are deleted, how
//          many there are, whether any was lost, and under "More settings"
//          where they are kept.
// Example: openKeeping({ onSaved: reload })
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, formatBytes } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import '/js/components/tf-select.js';

const t = (key, vars) => I18n.t(`audit.requests.${key}`, vars);

export const KEEP_DAYS = [30, 90, 180, 365];

const inNode = 'sqlite';

/** What the window says of the entries that could not be written, or '' when none is missing. */
export function lostSentence({ lost, lostSinceMs, storage }) {
  if (!Number(lost)) return '';
  const since = new Date(Number(lostSinceMs)).toLocaleDateString(I18n.getLanguage(), { day: 'numeric', month: 'long' });
  return `${t('lost', { count: Number(lost), since })} ${t(storage === inNode ? 'lost_do' : 'lost_do_postgres')}`;
}

function sectionOf(html) {
  const el = document.createElement('div');
  el.innerHTML = html;
  return el;
}

/** A field that always has a value, so it needs no mark and no empty choice. `options` are `[value, label]`. */
function choice(label, options, value, hint = '') {
  const el = document.createElement('tf-select');
  el.setAttribute('label', label);
  if (hint) el.setAttribute('hint', hint);
  el.setOptions(options.map(([id, name]) => ({ value: String(id), label: name })), String(value));
  return el;
}

export async function openKeeping({ onSaved }) {
  const { store } = await ApiBinary.action('requestLogStoreRequest', {});
  const kept = [...new Set([...KEEP_DAYS, Number(store.keepDays)])].sort((a, b) => a - b);
  const days = choice(t('delete_older'), kept.map((n) => [n, t('days', { count: n })]), store.keepDays);
  // Whoever has no database for the entries has nothing to choose, and reads what would give the choice.
  const place = choice(
    t('place'),
    [[inNode, t('place_node')], ...store.pgBridges.map(({ id, name }) => [id, t('place_postgres', { name })])],
    store.storage === inNode ? inNode : store.pgBridgeId,
    t(store.pgBridges.length ? 'place_hint' : 'place_none'),
  );
  const lost = lostSentence(store);
  const now = sectionOf(`
    <p class="form-hint audit-now">${escapeHtml(t('now', { count: Number(store.rows), shown: Number(store.rows).toLocaleString(I18n.getLanguage()), size: formatBytes(Number(store.bytes)) }))}</p>
    ${lost ? `<p class="perm-header-hint">${escapeHtml(lost)}</p>` : ''}`);
  const more = sectionOf(`<details class="audit-more"><summary>${escapeHtml(t('more_settings'))}</summary></details>`);
  more.firstElementChild.append(place);
  return openFormWindow({
    title: t('keeping_title'),
    icon: 'settings',
    width: 480,
    sections: [days, now, more],
    collect: () => {
      const inDatabase = place.value !== inNode;
      return { keepDays: Number(days.value), storage: inDatabase ? 'postgres' : inNode, pgBridgeId: inDatabase ? place.value : null };
    },
    submitLabel: I18n.t('common.save'),
    onSubmit: async (values) => {
      await ApiBinary.action('requestLogStoreSetRequest', values);
      onSaved();
      return { message: t('saved') };
    },
  });
}
