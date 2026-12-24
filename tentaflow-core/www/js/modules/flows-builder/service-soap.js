// ===== File: flows-builder/service-soap.js - picks an operation of a SOAP service and fills the block in =====
//
// An administrator loaded the description of the service (WSDL) into its
// settings, so there is nothing to look for here: the server lists the
// operations with their fields, and the chosen one becomes settings of the
// block. The rest of the form is that of any other call (service-call.js).

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { serverText } from '/js/protocol/server-words.js';
import { TfWindow } from '/js/components/tf-window.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { findOperations, openapiErrorText, operationPatch } from './service-openapi.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-input.js';
import '/js/components/tf-table.js';

const t = (key, vars) => I18n.t(`service_call.soap.${key}`, vars);

// More rows than anyone reads; the search narrows the list.
const SHOWN = 200;

/** What a block forgets when the service it calls has nothing in common with the last one. */
export const NO_OPERATION = {
  soap_operation: undefined, only_reads: undefined, operation: undefined, method: 'GET', path: '', path_params: {}, query: {}, headers: {},
  body_mode: 'none', body_fields: {}, skip_empty: undefined, wait: 'none',
};

/**
 * The settings an operation stands for. An object is filled in field by field,
 * so it is not asked for as a whole as well.
 */
export function soapPatch(operation, messagePaths = []) {
  const { bodyFields } = operation;
  const inside = bodyFields.filter(({ name, kind }) => kind !== 'object' || !bodyFields.some((other) => other.name.startsWith(`${name}.`)));
  const patch = operationPatch({ ...operation, bodyFields: inside }, messagePaths);
  return { ...patch, soap_operation: operation.operation, only_reads: undefined, body_mode: inside.length ? 'fields' : 'none' };
}

/** Why there is no list, in words. */
export function soapErrorText(error) {
  return /external_service\.soap_description/.test(serverText(error)) ? t('no_description') : openapiErrorText(error);
}

/** Opens the list of operations; gives the chosen one, or null when the window is closed without a choice. */
export async function chooseSoapOperation({ serviceId, serviceName }) {
  const body = document.createElement('div');
  body.className = 'fb-openapi';
  body.innerHTML = `<p class="fb-field-hint" aria-live="polite">${escapeHtml(I18n.t('service_call.openapi.loading'))}</p>`;
  let chosen = null;

  const list = (operations) => {
    body.innerHTML = `
      <p class="fb-field-hint">${escapeHtml(t('count', { title: serviceName, count: operations.length }))}</p>
      <tf-input data-role="find" icon="search" placeholder="${escapeAttr(t('find'))}" aria-label="${escapeAttr(t('find'))}"></tf-input>
      <tf-table variant="flush" data-role="calls" empty-message="${escapeAttr(I18n.t('service_call.openapi.nothing_found'))}">
        <tf-column key="name" label="${escapeAttr(I18n.t('service_call.operation'))}" renderer="html" fill></tf-column>
      </tf-table>
      <p class="fb-field-hint" data-role="more" aria-live="polite"></p>`;
    const table = body.querySelector('[data-role="calls"]');
    const find = body.querySelector('[data-role="find"]');
    const show = () => {
      const found = findOperations(operations, find.value ?? '');
      table.rows = found.slice(0, SHOWN).map((operation) => ({
        operation,
        name: `<div class="tf-table__cell-title">${escapeHtml(operation.operation)}</div><div class="tf-table__cell-sub">${escapeHtml(operation.summary)}</div>`,
      }));
      body.querySelector('[data-role="more"]').textContent = found.length > SHOWN
        ? I18n.t('service_call.openapi.narrow', { shown: SHOWN, count: found.length }) : '';
    };
    find.addEventListener('input', show);
    table.addEventListener('row-click', (event) => {
      chosen = event.detail?.row?.operation ?? null;
      if (chosen) body.closest('tf-window').close(true);
    });
    show();
    find.focus();
  };

  const closed = TfWindow.open({ title: t('title'), icon: 'globe', width: 640, modal: true, buttons: 'close', body });
  try {
    const { operations } = await ApiBinary.action('externalServiceRequest', { action: 'Operations', fields: { serviceId, file: null } });
    if (body.isConnected) list(operations);
  } catch (error) {
    if (body.isConnected) body.innerHTML = `<tf-alert tone="danger" live message="${escapeAttr(soapErrorText(error))}"></tf-alert>`;
  }
  await closed;
  return chosen;
}
