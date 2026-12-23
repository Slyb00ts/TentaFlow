// ===== File: process-records/support.js - what the views of an application's records share: amounts, stages, deadlines, files =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { TfWindow } from '/js/components/tf-window.js';
import { downloadBytes } from '/js/lib/download.js';
import { showPdf } from '/js/lib/pdf-view.js';
import { button, icon } from '/js/lib/workspace.js';
import { taskErrorText } from '/js/modules/flows-builder/task-form.js';

export const t = (key, params) => I18n.t(`process_records.${key}`, params);

const CHUNK = 512 * 1024;
const MAX_FILE_BYTES = 25 * 1024 * 1024;

/** The tone of a stage as the board (`tf-kanban`) and the pill know it. */
export const STAGE_ACCENT = { muted: 'neutral', info: 'info', ok: 'success', warn: 'warning', bad: 'danger', accent: 'accent2', pink: 'pink' };

/** First letter and surname, for a place too narrow for the whole name. */
export const shortName = (name) => { const [first, ...rest] = name.trim().split(/\s+/); return rest.length ? `${first[0]}. ${rest.at(-1)}` : name; };

export const stageOf = (form, id) => form.stages.find((stage) => stage.id === id) ?? null;
export const pill = (text, tone = '') => `<span class="os-pill pr-pill${tone ? ` is-${tone}` : ''}">${escapeHtml(text)}</span>`;
export const stagePill = (form, id) => { const stage = stageOf(form, id); return stage ? pill(stage.name, stage.tone) : ''; };

/** The unit the amounts of a form are in. */
export const unitOf = (form) => form.fields.find((field) => field.id === form.amountField)?.unit ?? 'PLN';
export const amountText = (form, amount) => (Number.isFinite(amount) ? `${amount.toLocaleString(I18n.getLanguage())} ${unitOf(form)}` : '');

export const moment = (ms) => { const at = new Date(ms); return `${at.toLocaleDateString(I18n.getLanguage(), { day: '2-digit', month: '2-digit' })} ${at.toLocaleTimeString(I18n.getLanguage(), { hour: '2-digit', minute: '2-digit' })}`; };
export const dayText = (iso) => new Date(`${iso}T12:00:00`).toLocaleDateString(I18n.getLanguage(), { day: '2-digit', month: '2-digit', year: 'numeric' });
export const daysTo = (iso) => Math.round((new Date(`${iso}T00:00:00`) - new Date(new Date().toDateString())) / 86400000);

/** A deadline as a pill: amber within a day, red once it passed. */
export function duePill(ms) {
  if (!ms) return '';
  const left = ms - Date.now();
  return pill(I18n.t(left < 0 ? 'human_task.due_was' : 'human_task.due_by', { time: moment(ms) }), left < 0 ? 'bad' : left < 86400000 ? 'warn' : '');
}

const sizeText = (bytes) => (bytes < 1024 * 1024 ? `${Math.max(1, Math.round(bytes / 1024))} KB` : `${(bytes / 1024 / 1024).toLocaleString(I18n.getLanguage(), { maximumFractionDigits: 1 })} MB`);

/** `origin` says who added the file and when; without it the row tells its size. */
export const fileRow = (file, origin = null) => `<tf-button variant="ghost" class="pr-row pr-file" data-act="file" data-id="${escapeAttr(file.id)}" title="${escapeAttr(t('file_open', { name: file.name }))}">${icon('file-text')}<span class="fb-own-text"><b>${escapeHtml(file.name)}</b><small>${escapeHtml(origin ? `${origin.addedBy}, ${new Date(Number(origin.addedAtMs)).toLocaleDateString(I18n.getLanguage(), { day: '2-digit', month: '2-digit' })}` : sizeText(file.size))}</small></span></tf-button>`;

async function upload(file) {
  if (file.size > MAX_FILE_BYTES) throw new Error(t('file_too_large', { name: file.name, limit: MAX_FILE_BYTES / 1024 / 1024 }));
  const uploadId = crypto.randomUUID();
  const totalChunks = Math.max(1, Math.ceil(file.size / CHUNK));
  for (let seq = 0; seq < totalChunks; seq += 1) {
    const bytes = new Uint8Array(await file.slice(seq * CHUNK, (seq + 1) * CHUNK).arrayBuffer());
    await ApiBinary.action('documentsUploadChunkRequest', { uploadId, seq, totalChunks, bytes });
  }
  return (await ApiBinary.one('processRecordFileAddRequest', { uploadId, name: file.name })).file;
}

/** What `TaskForm` and the field controls need to know about an application form. */
export const fieldSupport = (form, names = {}) => ({
  names,
  lookups: new Set(form.lookups),
  optionName: (option) => form.optionNames?.[option] ?? option,
  lookup: async (fieldId, query) => (await ApiBinary.one('processRecordLookupRequest', { addonId: form.addonId, formId: form.formId, fieldId, query })).items,
  upload,
});

// Only what the browser shows without running anything of the file; the rest is saved to disk.
const SHOWN = { pdf: 'pdf', png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', txt: 'text', csv: 'text', md: 'text' };

async function readFile(target, fileId) {
  const parts = [];
  let offset = 0;
  for (;;) {
    const part = await ApiBinary.one('processRecordFileReadRequest', { target, fileId, offset });
    parts.push(part.bytes);
    offset += part.bytes.length;
    if (offset >= Number(part.size) || !part.bytes.length) return { name: part.name, bytes: new Uint8Array(await new Blob(parts).arrayBuffer()) };
  }
}

/** Shows a file of a record in a window, or saves it when the browser has no safe way to show it. */
export async function openFile(target, fileId, anchor) {
  let file;
  try { file = await readFile(target, fileId); } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); return; }
  const kind = SHOWN[file.name.split('.').pop().toLowerCase()];
  const save = () => downloadBytes(file.name, file.bytes);
  if (!kind) { save(); return; }
  const url = ['text', 'pdf'].includes(kind) ? null : URL.createObjectURL(new Blob([file.bytes], { type: kind }));
  const body = document.createElement('div');
  body.className = 'pr-preview';
  body.innerHTML = `<div class="pr-preview-bar">${button('save', t('file_download'), { icon: 'download' })}</div>
    ${kind === 'text' ? '<pre></pre>' : kind === 'pdf' ? '<div class="pr-pdf" data-role="pdf"><tf-spinner></tf-spinner></div>' : `<img alt="${escapeAttr(file.name)}" src="${url}">`}`;
  if (kind === 'text') body.querySelector('pre').textContent = new TextDecoder().decode(file.bytes);
  body.addEventListener('click', (event) => { if (event.target.closest('[data-act="save"]')) save(); });
  TfWindow.open({ title: file.name, icon: 'file-text', width: 860, body, buttons: 'close', modal: true });
  const win = body.closest('tf-window');
  win.classList.add('os-window');
  let release = null;
  win.addEventListener('closed', () => {
    release?.();
    release = () => {};
    if (url) URL.revokeObjectURL(url);
    (anchor?.querySelector?.('button') ?? anchor)?.focus?.();
  }, { once: true });
  if (kind !== 'pdf') return;
  const pages = body.querySelector('[data-role="pdf"]');
  try {
    const letGo = await showPdf(pages, file.bytes);
    // The window was closed while the document was being read.
    if (release) letGo(); else release = letGo;
  } catch { pages.innerHTML = `<div class="os-hint">${escapeHtml(t('file_not_shown'))}</div>`; }
}
