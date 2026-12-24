// ===== File: flows-builder/file-block.js - The form of the "File" block: what to do, where, and the name of the file. =====
//
// The block names its place itself: a folder of the server or a bucket of the data
// storage. Only an administrator may give a folder; anybody else sees the folder of a
// block greyed out and may give a new block only a bucket. The buckets offered are those
// the person may write to, or read from, by the rights of the data storage. The server
// checks the same when the flow is saved.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';

const t = (key, vars) => I18n.t(`file_block.${key}`, vars);

export const NODE_TYPE = 'file';
/** Settings its card leaves out: the place is an object only the form can show. */
export const FILE_UNREAD = ['place'];

const ACTIONS = ['read', 'write'];
const S3_PACKAGE = 's3';

let role;
/** Whether the person is an administrator: asked once, the role does not change while the page is open. */
const isAdministrator = () => {
  role ??= ApiBinary.one('authMeRequest').then((me) => (me?.role ?? 'user').toLowerCase(), () => 'user');
  return role.then((name) => name === 'admin');
};

/** The buckets of every running data storage the person may write to (`writes`) or read from. */
export async function usableBuckets(writes) {
  const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
  const stores = apps.filter((app) => app.packageId === S3_PACKAGE && app.addonId && app.enabled !== false)
    .map((app) => ({ id: String(app.addonId), title: String((app.titleKey && I18n.t(app.titleKey)) || app.title || app.addonId) }));
  const found = [];
  for (const store of stores) {
    const answer = await ApiBinary.action('s3SharedBucketListRequest', { instanceId: store.id });
    for (const bucket of answer.buckets ?? []) {
      if (bucket.name.startsWith('tentaflow-audit-')) continue;
      if ((writes ? bucket.write : bucket.read)?.allowed) found.push({ instance: store.id, bucket: bucket.name, store: store.title });
    }
  }
  const many = new Set(found.map((one) => one.instance)).size > 1;
  return found.map((one) => ({ ...one, label: many ? `${one.bucket} (${one.store})` : one.bucket }));
}

const bucketKey = (instance, bucket) => JSON.stringify([instance ?? '', bucket ?? '']);
const field = (html) => `<div class="fb-field">${html}</div>`;
const note = (text) => `<div class="fb-field-hint">${escapeHtml(text)}</div>`;
const options = (list, value) => list.map(([id, name, off]) => `<option value="${escapeAttr(id)}" ${id === value ? 'selected' : ''} ${off ? 'disabled' : ''}>${escapeHtml(name)}</option>`).join('');
const select = (path, label, value, list, attrs = '') => field(`<tf-select data-file="${path}" label="${escapeAttr(label)}" value="${escapeAttr(value)}" wrap-selected ${attrs}>${options(list, value)}</tf-select>`);

function render(config, { readOnly, admin }) {
  const action = ACTIONS.includes(config.action) ? config.action : 'read';
  const place = config.place ?? {};
  // Somebody else may keep a folder an administrator gave, never give one.
  const kind = place.kind ?? (admin ? 'folder' : 'bucket');
  const folderLocked = readOnly || (!admin && kind === 'folder');
  const kinds = [['folder', t('where_folder'), !admin], ['bucket', t('where_bucket')]];
  let where = '';
  if (kind === 'folder') {
    where = field(`<tf-input data-file="path" label="${escapeAttr(`${t('folder')} *`)}" value="${escapeAttr(place.path ?? '')}" placeholder="/srv/wyniki" spellcheck="false" ${folderLocked ? 'disabled' : ''}></tf-input>${note(t('folder_hint'))}`);
  } else {
    const chosen = place.bucket ? bucketKey(place.instance, place.bucket) : '';
    where = `${select('bucket', `${t('bucket')} *`, chosen, chosen ? [[chosen, place.bucket]] : [], `data-buckets ${readOnly ? 'disabled' : ''}`)}
      ${note(t(action === 'write' ? 'bucket_hint_write' : 'bucket_hint_read'))}<div class="fb-field-hint fb-map-warn" role="alert" data-file-buckets hidden></div>`;
  }
  return `${select('action', `${t('action')} *`, action, ACTIONS.map((id) => [id, t(`action_${id}`)]), readOnly ? 'disabled' : '')}
    ${select('kind', `${t('where')} *`, kind, kinds, folderLocked ? 'disabled' : '')}
    ${where}
    ${field(`<tf-input data-file="name" label="${escapeAttr(`${t('name')} *`)}" value="${escapeAttr(config.name ?? '')}" placeholder="wynik-{payload.numer}.json" spellcheck="false" ${readOnly ? 'disabled' : ''}></tf-input>${note(t('name_hint'))}`)}`;
}

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now and `change(patch)` stores a change.
 */
export function mountFileBlock(host, { config, change, readOnly = false, administrator = isAdministrator, buckets = usableBuckets }) {
  host.classList.add('fb-file-block');
  let admin = false;
  const draw = () => {
    host.innerHTML = render(config(), { readOnly, admin });
    host.querySelectorAll('[data-file]').forEach(bind);
    const picker = host.querySelector('[data-buckets]');
    if (picker && !readOnly) fillBuckets(picker);
  };

  const fillBuckets = (el) => {
    const now = config();
    const writes = now.action === 'write';
    const place = now.place ?? {};
    buckets(writes).then((found) => {
      if (!el.isConnected) return;
      const list = found.map((one) => ({ value: bucketKey(one.instance, one.bucket), label: one.label }));
      const chosen = place.bucket ? bucketKey(place.instance, place.bucket) : '';
      // A bucket the block already has stays shown, also when the person may not use it.
      if (chosen && !list.some((one) => one.value === chosen)) list.unshift({ value: chosen, label: place.bucket });
      el.options = list;
      el.value = chosen;
      const empty = host.querySelector('[data-file-buckets]');
      if (empty) {
        empty.textContent = list.length ? '' : t(writes ? 'bucket_none_write' : 'bucket_none_read');
        empty.hidden = list.length > 0;
      }
    }, () => {
      const empty = host.querySelector('[data-file-buckets]');
      if (empty) {
        empty.textContent = t('bucket_unread');
        empty.hidden = false;
      }
    });
  };

  const bind = (el) => {
    const path = el.dataset.file;
    el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      const value = String(event.detail?.value ?? el.value ?? '');
      const place = config().place ?? {};
      if (path === 'action') {
        change({ action: value });
        // The buckets offered depend on what the block does.
        if (place.kind !== 'folder') draw();
      } else if (path === 'kind') {
        change({ place: value === 'folder' ? { kind: 'folder', path: '' } : { kind: 'bucket', instance: '', bucket: '', prefix: '' } });
        draw();
      } else if (path === 'path') {
        change({ place: { kind: 'folder', path: value.trim() } });
      } else if (path === 'bucket') {
        const [instance, bucket] = value ? JSON.parse(value) : ['', ''];
        change({ place: { kind: 'bucket', instance, bucket, prefix: place.prefix ?? '' } });
      } else if (path === 'name') {
        change({ name: value });
      }
    });
  };

  draw();
  administrator().then((yes) => {
    admin = yes;
    if (host.isConnected) draw();
  });
}
