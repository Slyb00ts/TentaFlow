// =============================================================================
// File: modules/audit/files.js
// Purpose: The second tab of the log: who did what with the files in the S3
//          stores of the organization. The server puts the answer together from
//          every node that keeps files. Only an administrator gets the names of
//          the files; anybody else sees a mark in place of a name, and the
//          screen says so.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, formatBytes } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';

const PAGE = 100;
const t = (key, vars) => I18n.t(`audit.files.${key}`, vars);

/** S3 operation -> its name under `audit.files.op`. */
const OPERATIONS = {
  GetObject: 'read',
  HeadObject: 'look',
  GetObjectAttributes: 'look',
  PutObject: 'write',
  CompleteMultipartUpload: 'write',
  CreateMultipartUpload: 'write_parts',
  UploadPart: 'write_parts',
  UploadPartCopy: 'write_parts',
  AbortMultipartUpload: 'write_stop',
  CopyObject: 'copy',
  DeleteObject: 'delete',
  DeleteObjects: 'delete_many',
  ListObjects: 'list',
  ListObjectsV2: 'list',
  ListObjectVersions: 'list',
  SearchFiles: 'search',
  ListBuckets: 'buckets',
  HeadBucket: 'bucket_look',
  CreateBucket: 'bucket_create',
  DeleteBucket: 'bucket_delete',
  GetObjectTagging: 'tags_read',
  PutObjectTagging: 'tags_write',
  DeleteObjectTagging: 'tags_delete',
  PutObjectRetention: 'protect',
  PutObjectLegalHold: 'protect',
};

export function operationName(operation) {
  if (!operation) return t('op.unknown');
  if (OPERATIONS[operation]) return t(`op.${OPERATIONS[operation]}`);
  if (/^(Put|Delete)(Bucket|PublicAccessBlock|ObjectLockConfiguration)/.test(operation)) return t('op.settings_write');
  if (/^Get(Bucket|PublicAccessBlock|ObjectLockConfiguration)/.test(operation)) return t('op.settings_read');
  return operation;
}

/** `[tone, text]` of how a request ended. */
export function outcome({ status, errorCode }) {
  if (Number(status) < 400) return ['ok', t('done')];
  if (['AccessDenied', 'SignatureDoesNotMatch', 'InvalidAccessKeyId', 'ExpiredToken'].includes(errorCode)) return ['warn', t('refused')];
  return ['err', t('failed')];
}

const moment = (ms) => new Date(Number(ms)).toLocaleString(I18n.getLanguage(), { dateStyle: 'short', timeStyle: 'medium' });

const whoDid = (r) => r.who || (r.accessKey ? t('key_gone') : t('no_key'));

function rowHtml(record, index) {
  const [tone, said] = outcome(record);
  const place = [record.bucket, record.object].filter(Boolean).join(' / ');
  return `
    <div class="audit-row" data-record="${index}" style="cursor: pointer;">
      <span class="ts">${escapeHtml(moment(record.timeMs))}</span>
      <span class="audit-sev ${tone}">${escapeHtml(said)}</span>
      <span><strong>${escapeHtml(operationName(record.operation))}</strong>${place ? `<br><span class="audit-about">${escapeHtml(place)}</span>` : ''}</span>
      <span>${escapeHtml(whoDid(record))}</span>
      <span class="ts">${escapeHtml(record.from ?? '-')}</span>
    </div>`;
}

function showRecord(record, namesHidden) {
  const rows = [
    [I18n.t('audit.timestamp'), moment(record.timeMs)],
    [I18n.t('audit.event'), operationName(record.operation)],
    [t('result'), outcome(record)[1]],
    [t('bucket'), record.bucket],
    [t(namesHidden ? 'mark' : 'file'), record.object],
    [I18n.t('audit.actor'), whoDid(record)],
    [t('session'), record.sessionName],
    [I18n.t('audit.ip'), record.from],
    [t('sent'), Number(record.bytesIn) ? formatBytes(Number(record.bytesIn)) : null],
    [t('received'), Number(record.bytesOut) ? formatBytes(Number(record.bytesOut)) : null],
    [t('key'), record.accessKey],
    [t('operation'), record.operation],
    [t('answer'), [record.status, record.errorCode].filter(Boolean).join(' ')],
    [t('request'), record.requestId],
    [I18n.t('audit.node'), record.node?.name || record.node?.nodeId],
  ].filter(([, value]) => value != null && value !== '');
  TfWindow.open({
    title: operationName(record.operation),
    width: 600,
    body: `<div class="audit-facts">${rows.map(([name, value]) => `<div>${escapeHtml(name)}</div><div>${escapeHtml(String(value))}</div>`).join('')}</div>`,
  });
}

/** Draws the tab into `host`; returns `{ refresh }`. */
export function mountFiles(host) {
  const filters = { person: '', bucket: '', refused: false, from: '', to: '' };
  let records = [];
  let answer = null;
  let turn = 0;

  host.innerHTML = `
    <div class="card" style="padding: 14px; margin-bottom: 14px;">
      <div class="audit-filters">
        <tf-input data-f="person" placeholder="${escapeAttr(t('filter_person'))}"></tf-input>
        <tf-input data-f="bucket" placeholder="${escapeAttr(t('filter_bucket'))}"></tf-input>
        <tf-select data-f="refused" value="">
          <option value="">${escapeHtml(t('result_all'))}</option>
          <option value="yes">${escapeHtml(t('result_refused'))}</option>
        </tf-select>
        <tf-input data-f="from" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_from'))}"></tf-input>
        <tf-input data-f="to" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_to'))}"></tf-input>
      </div>
    </div>
    <div data-part="notes"></div>
    <div class="card" style="padding: 0; overflow: hidden;">
      <div class="audit-row audit-head">
        ${[I18n.t('audit.timestamp'), t('result'), I18n.t('audit.event'), I18n.t('audit.actor'), I18n.t('audit.ip')].map((name) => `<span>${escapeHtml(name)}</span>`).join('')}
      </div>
      <div data-part="rows"><div class="empty-state" style="padding: 36px;">${escapeHtml(I18n.t('common.loading'))}</div></div>
    </div>
    <div style="display: flex; justify-content: center; margin-top: 14px;">
      <tf-button variant="ghost" size="sm" data-part="more" hidden>${escapeHtml(t('more'))}</tf-button>
    </div>`;
  const part = (name) => host.querySelector(`[data-part="${name}"]`);

  function paint() {
    part('rows').innerHTML = records.length
      ? records.map(rowHtml).join('')
      : `<div class="empty-state" style="padding: 36px;">${escapeHtml(I18n.t('audit.no_entries'))}</div>`;
    const notes = [
      answer.namesHidden && t('names_hidden'),
      answer.away.length && t('away', { names: answer.away.map((node) => node.name || node.nodeId.slice(0, 8)).join(', ') }),
    ].filter(Boolean);
    part('notes').innerHTML = notes.map((note) => `<p class="form-hint">${escapeHtml(note)}</p>`).join('');
    part('more').hidden = !answer.next;
  }

  async function load(before = null) {
    const mine = ++turn;
    const at = (text) => (text ? new Date(text).getTime() : null);
    try {
      const next = await ApiBinary.action('s3AccessLogRequest', {
        filters: { fromMs: at(filters.from), toMs: at(filters.to), person: filters.person || null, bucket: filters.bucket || null, refused: filters.refused },
        before,
        limit: PAGE,
      });
      if (mine !== turn) return;
      answer = next;
      records = before ? [...records, ...next.records] : next.records;
      paint();
    } catch (err) {
      if (mine === turn) part('rows').innerHTML = `<div class="empty-state" style="padding: 36px;" role="alert">${escapeHtml(err.message)}</div>`;
    }
  }

  host.addEventListener('change', (e) => {
    const field = e.target.dataset?.f;
    if (!field) return;
    const value = e.detail?.value ?? '';
    filters[field] = field === 'refused' ? value === 'yes' : String(value).trim();
    load();
  });
  part('more').addEventListener('click', () => load(answer.next));
  part('rows').addEventListener('click', (e) => {
    const row = e.target.closest('[data-record]');
    if (row) showRecord(records[Number(row.dataset.record)], answer.namesHidden);
  });
  load();
  // A page that was read on is not taken back to its start under the reader.
  return { refresh: () => (records.length <= PAGE ? load() : null) };
}
