// ===== File: flows-builder/service-openapi.js - picks a call of a service from its OpenAPI description and fills the block in =====
//
// The description comes from the address an administrator entered in the service
// settings, or from a file the author has. The server reads it; here it becomes
// a list to choose from, and the chosen call becomes settings of the block. What
// the document says about the fields stays with the block, so the form explains
// them and the next blocks know what the answer holds.

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { serverText } from '/js/protocol/server-words.js';
import { TfWindow } from '/js/components/tf-window.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { celPath } from './message-fields.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-input.js';
import '/js/components/tf-table.js';

const t = (key, vars) => I18n.t(`service_call.openapi.${key}`, vars);

// One message to the server holds two megabytes.
const MAX_FILE_BYTES = 1900 * 1024;
// More rows than anyone reads; the search narrows the list.
const SHOWN = 200;

/** The parts of a call a document describes: the setting each fills and where the document keeps it. */
export const DESCRIBED = { path_params: 'pathParams', query: 'query', headers: 'headers', body_fields: 'bodyFields' };

/** What the block may keep about its call: a process step takes 64 KB of settings in all. */
const MAX_KEPT_BYTES = 32 * 1024;

/** `operation` without the end of its longest lists when it is too large to keep; `cut` says that fields to send are missing. */
function kept(operation) {
  const next = { ...operation };
  const tooLarge = () => new TextEncoder().encode(JSON.stringify(next)).length > MAX_KEPT_BYTES;
  while (next.answer.length && tooLarge()) next.answer = next.answer.slice(0, Math.floor(next.answer.length / 2));
  while (tooLarge()) {
    const [longest] = Object.keys(DESCRIBED).sort((a, b) => next[b].length - next[a].length);
    // What the service demands goes first, so it goes last from here.
    const wanted = [...next[longest]].sort((a, b) => Number(b.required) - Number(a.required));
    next[longest] = wanted.slice(0, Math.floor(wanted.length / 2));
    next.cut = true;
  }
  return next;
}

/**
 * The settings a chosen call stands for. A field gets the message field of the
 * same name when the message has one; a required one without it stays empty, and
 * the save asks for it by name.
 */
export function operationPatch(operation, messagePaths = []) {
  const known = new Map(messagePaths.filter((path) => path[0] === 'payload' && path.length > 1)
    .map((path) => [path.slice(1).join('.').toLowerCase(), celPath(path)]));
  const patch = {
    method: operation.method,
    path: operation.path,
    body_mode: { none: 'none', json_whole: 'payload' }[operation.body] ?? 'fields',
    body_format: operation.body === 'form' ? 'form' : 'json',
    skip_empty: undefined,
    operation: { summary: operation.summary, answer: operation.answer },
  };
  for (const [setting, source] of Object.entries(DESCRIBED)) {
    patch.operation[setting] = operation[source];
    patch[setting] = Object.fromEntries(operation[source]
      .map(({ name, required }) => [name, known.get(name.toLowerCase()) ?? (required ? '' : null)])
      .filter(([, value]) => value !== null));
  }
  patch.operation = kept(patch.operation);
  return patch;
}

/** The calls whose name, path, method or summary holds every word of `query`. */
export function findOperations(operations, query) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return operations.filter(({ operation = '', method, path, summary }) => {
    const text = `${operation || `${method} ${path}`} ${summary}`.toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

/** Why there is no list, in words. */
export function openapiErrorText(error) {
  const [, code, fault] = /external_service\.openapi_([a-z]+)(?::([a-z_]+))?/.exec(serverText(error)) ?? [];
  if (!code) return t('error.failed');
  const cause = fault && fault !== 'status' ? ` ${I18n.t(`external_services.check.${fault}`)}` : '';
  return t(`error.${code}`) + cause;
}

/** Opens the list of calls of a service; gives the chosen one, or null when the window is closed without a choice. */
export async function chooseOperation({ serviceId, hasOpenapi }) {
  const body = document.createElement('div');
  body.className = 'fb-openapi';
  let operations = [];
  let chosen = null;

  const load = async (file) => {
    body.innerHTML = `<p class="fb-field-hint" aria-live="polite">${escapeHtml(t('loading'))}</p>`;
    try {
      const answer = await ApiBinary.action('externalServiceRequest', { action: 'Operations', fields: { serviceId, file } });
      operations = answer.operations;
      if (body.isConnected) list(answer.title);
    } catch (error) {
      if (body.isConnected) source(openapiErrorText(error));
    }
  };

  const filePicker = () => `<tf-file-input data-role="file" accept=".json,.yaml,.yml" label="${escapeAttr(t('pick_file'))}"></tf-file-input>`;
  const bindFile = () => {
    body.querySelector('[data-role="file"]').addEventListener('change', async (event) => {
      const file = event.detail?.files?.[0];
      if (!file) return;
      if (file.size > MAX_FILE_BYTES) source(t('error.large'));
      else load(await file.text());
    });
  };

  // Without an address in the settings, or when it did not work, a file does.
  const source = (problem = '') => {
    body.innerHTML = `${problem ? `<tf-alert tone="danger" live message="${escapeAttr(problem)}"></tf-alert>` : ''}
      <p class="fb-field-hint">${escapeHtml(t('file_hint'))}</p>${filePicker()}`;
    bindFile();
  };

  const list = (title) => {
    body.innerHTML = `
      <p class="fb-field-hint">${escapeHtml(t('count', { title: title || t('untitled'), count: operations.length }))}</p>
      <tf-input data-role="find" icon="search" placeholder="${escapeAttr(t('find'))}" aria-label="${escapeAttr(t('find'))}"></tf-input>
      <tf-table variant="flush" data-role="calls" empty-message="${escapeAttr(t('nothing_found'))}">
        <tf-column key="method" label="${escapeAttr(t('method'))}" width="92px"></tf-column>
        <tf-column key="path" label="${escapeAttr(I18n.t('service_call.path'))}" fill></tf-column>
        <tf-column key="summary" label="${escapeAttr(I18n.t('common.description'))}" hide-below="720"></tf-column>
      </tf-table>
      <p class="fb-field-hint" data-role="more" aria-live="polite"></p>
      <p class="fb-field-hint">${escapeHtml(t('other_file'))}</p>${filePicker()}`;
    bindFile();
    const table = body.querySelector('[data-role="calls"]');
    const show = (query) => {
      const found = findOperations(operations, query);
      table.rows = found.slice(0, SHOWN).map((operation) => ({
        operation, method: operation.method, path: operation.path,
        summary: operation.body === 'other' ? t('cannot_send', { summary: operation.summary }).trim() : operation.summary,
      }));
      body.querySelector('[data-role="more"]').textContent = found.length > SHOWN ? t('narrow', { shown: SHOWN, count: found.length }) : '';
    };
    const find = body.querySelector('[data-role="find"]');
    find.addEventListener('input', () => show(find.value));
    table.addEventListener('row-click', (event) => {
      const operation = event.detail?.row?.operation;
      if (!operation || operation.body === 'other') return;
      chosen = operation;
      body.closest('tf-window').close(true);
    });
    show('');
    find.focus();
  };

  const closed = TfWindow.open({ title: t('title'), icon: 'globe', width: 820, modal: true, buttons: 'close', body });
  if (hasOpenapi) load(null);
  else source();
  await closed;
  return chosen;
}
