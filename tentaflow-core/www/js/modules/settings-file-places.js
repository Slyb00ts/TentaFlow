// ===== File: modules/settings-file-places.js - Settings, data storage: the folders and buckets flows may read and write files in =====
//
// A flow names a place by its name and a file inside it; it never names a path of
// the server. The list is one setting of this node (`flows.file_places`), checked
// by the node before it is stored: a folder may not hold data of the server, and a
// bucket must be in a data storage that runs here. A refusal comes with a code this
// card words.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { pickDirectory } from '/js/modules/settings-storage.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';

export const FILE_PLACES_SETTING = 'flows.file_places';

const t = (key, vars) => I18n.t(`settings.file_places.${key}`, vars);

/** The stored list, or [] for an empty or unreadable setting. */
export function parsePlaces(value) {
  try {
    const list = JSON.parse(String(value || '') || '[]');
    return Array.isArray(list) ? list.filter((place) => place && typeof place === 'object') : [];
  } catch {
    return [];
  }
}

const newId = () => `p-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

function placeHtml(place, at, storages) {
  const kind = place.kind === 'bucket' ? 'bucket' : 'folder';
  const options = (items, value) => items.map(([id, name]) => `<option value="${escapeAttr(id)}" ${id === value ? 'selected' : ''}>${escapeHtml(name)}</option>`).join('');
  const where = kind === 'folder'
    ? `<div class="fp-where">
        <tf-input data-role="path" label="${escapeAttr(t('path'))}" value="${escapeAttr(place.path ?? '')}" placeholder="/srv/szpital/wyniki" spellcheck="false"></tf-input>
        <tf-button data-write variant="secondary" size="sm" icon="folder" data-act="pick">${escapeHtml(t('pick'))}</tf-button>
      </div>`
    : `<div class="fp-where">
        <tf-select data-role="instance" label="${escapeAttr(t('storage'))}" value="${escapeAttr(place.instance ?? '')}">
          ${options(storages.map((s) => [s.id, s.title]), place.instance ?? '')}</tf-select>
        <tf-input data-role="bucket" label="${escapeAttr(t('bucket'))}" value="${escapeAttr(place.bucket ?? '')}" spellcheck="false"></tf-input>
        <tf-input data-role="prefix" label="${escapeAttr(t('prefix'))}" value="${escapeAttr(place.prefix ?? '')}" placeholder="wyniki/" spellcheck="false"></tf-input>
      </div>`;
  return `<div class="fp-place" data-at="${at}" data-id="${escapeAttr(place.id || newId())}">
      <div class="fp-head">
        <tf-input data-role="name" label="${escapeAttr(t('name'))}" value="${escapeAttr(place.name ?? '')}" placeholder="${escapeAttr(t('name_example'))}"></tf-input>
        <tf-select data-role="kind" label="${escapeAttr(t('kind'))}" value="${kind}">
          ${options([['folder', t('kind_folder')], ['bucket', t('kind_bucket')]], kind)}</tf-select>
        <tf-button data-write variant="ghost" size="sm" icon="trash" data-act="remove" aria-label="${escapeAttr(t('remove'))}" title="${escapeAttr(t('remove'))}"></tf-button>
      </div>
      ${where}
      <tf-toggle data-role="writable" label="${escapeAttr(t('writable'))}" ${place.writable ? 'checked' : ''}></tf-toggle>
    </div>`;
}

/** The card for the data storage tab; `value` is the stored setting. */
export function renderFilePlacesCard(value) {
  const places = parsePlaces(value);
  return `
    <div class="card" id="file-places-card">
      <div class="card-header"><h3>${escapeHtml(t('title'))}</h3></div>
      <div class="card-body">
        <p class="form-hint" style="margin:0 0 12px;">${escapeHtml(t('hint'))}</p>
        <div id="file-places-rows">${places.length ? '' : `<p class="form-hint" data-role="empty">${escapeHtml(t('empty'))}</p>`}</div>
        <div class="num-err" id="file-places-error" role="alert" hidden></div>
        <div style="display:flex;gap:8px;margin-top:12px;">
          <tf-button data-write variant="ghost" icon="plus" id="file-places-add">${escapeHtml(t('add'))}</tf-button>
          <tf-button data-write variant="primary" icon="check" id="file-places-save">${escapeHtml(I18n.t('common.save'))}</tf-button>
        </div>
      </div>
    </div>`;
}

/** The list as the rows show it now. */
export function readPlaces(card) {
  return [...card.querySelectorAll('.fp-place')].map((row) => {
    const value = (role) => String(row.querySelector(`[data-role="${role}"]`)?.value ?? '').trim();
    const base = { id: row.dataset.id, name: value('name'), writable: !!row.querySelector('[data-role="writable"]')?.checked };
    return value('kind') === 'bucket'
      ? { ...base, kind: 'bucket', instance: value('instance'), bucket: value('bucket'), prefix: value('prefix') }
      : { ...base, kind: 'folder', path: value('path') };
  });
}

/** The node's refusal of a list, in words; anything else as the common error. */
export function refusalText(err) {
  const found = /refusal:file_places_([a-z_]+) ("(?:[^"\\]|\\.)*")/.exec(String(err?.message || ''));
  if (found) {
    const key = `settings.file_places.refused.${found[1]}`;
    const words = I18n.t(key, { name: JSON.parse(found[2]) });
    if (words !== key) return words;
  }
  return t('save_failed');
}

/** The instances of the data storage this node has. */
async function storages() {
  const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' }).catch(() => []);
  return apps.filter((app) => app.packageId === 's3' && app.addonId)
    .map((app) => ({ id: String(app.addonId), title: String((app.titleKey && I18n.t(app.titleKey)) || app.title || app.addonId) }));
}

/** Wires the card; `onSaved(value)` gets the stored JSON. */
export async function bindFilePlacesCard(host, value, onSaved) {
  const card = host.querySelector('#file-places-card');
  if (!card) return;
  const rows = card.querySelector('#file-places-rows');
  const errEl = card.querySelector('#file-places-error');
  const known = await storages();
  const draw = (places) => {
    rows.innerHTML = places.length ? places.map((place, at) => placeHtml(place, at, known)).join('')
      : `<p class="form-hint" data-role="empty">${escapeHtml(t('empty'))}</p>`;
  };
  draw(parsePlaces(value));
  card.querySelector('#file-places-add')?.addEventListener('click', () => {
    draw([...readPlaces(card), { id: newId(), name: '', kind: 'folder', path: '', writable: false }]);
    rows.querySelector('.fp-place:last-child [data-role="name"]')?.focus();
  });
  rows.addEventListener('change', (event) => {
    // Another kind of place asks for other fields.
    if (event.target.dataset?.role === 'kind') draw(readPlaces(card));
  });
  rows.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-act]');
    if (!button) return;
    const row = button.closest('.fp-place');
    if (button.dataset.act === 'remove') {
      row.remove();
      if (!rows.querySelector('.fp-place')) draw([]);
      return;
    }
    const field = row.querySelector('[data-role="path"]');
    const path = await pickDirectory({ title: t('pick_title'), start: field.value || undefined });
    if (path) field.value = path;
  });
  card.querySelector('#file-places-save')?.addEventListener('click', async () => {
    const stored = JSON.stringify(readPlaces(card));
    try {
      await ApiBinary.action('settingsUpdateRequest', { entries: [{ key: FILE_PLACES_SETTING, value: stored, isSecret: false }] });
      errEl.hidden = true;
      toast(t('saved'), 'success');
      onSaved?.(stored);
    } catch (err) {
      errEl.textContent = refusalText(err);
      errEl.hidden = false;
    }
  });
}
