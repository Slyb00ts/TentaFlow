// ===== File: lib/failure-reason.js - why a run or a step failed, in the reader's words =====
//
// The server keeps a reason as a code with a sentence for its log. The codes of
// data protection are read in protection-stop.js, those of a call to an external
// service (`external_services::reason` in tentaflow-core) and of a block
// (`node_adapters`) here.

import { I18n } from '/js/i18n.js';
import { protectionStop } from '/js/lib/protection-stop.js';

const SERVICE = /\bexternal_service\.([a-z_]+?)(?:_(\d{3}))?:/;
const TEXTS = new Set([
  'denied', 'not_found', 'disabled', 'secret_missing', 'unsupported', 'unavailable', 'settings', 'no_callback_address',
  'name', 'address', 'network', 'certificate', 'login', 'timeout', 'redirect', 'too_large', 'protocol', 'path', 'result_path',
  'header', 'value', 'form', 'status', 'wait_limit', 'job_failed', 'cancelled', 'service_removed',
  'operation', 'soap_description', 'soap_value', 'soap_security', 'soap_fault', 'soap_answer', 'soap_expired',
]);
// Answers which say more than that the service failed.
const STATUSES = { 401: 'login', 403: 'login', 404: 'status_404', 429: 'status_429' };

/** The sentence for a failed call of an external service; '' when something else failed. */
export function serviceStop(text) {
  const found = SERVICE.exec(text);
  if (!found) return '';
  const [, code, status] = found;
  const key = STATUSES[status] ?? (TEXTS.has(code) ? code : 'other');
  return I18n.t(`service_stop.${key}`, { status });
}

const FILE_IN_DOCUMENT = /\bcombine\.file_input ("(?:[^"\\]|\\.)*")/;

/** The sentence for a block that stopped with a code of its own or of a service; '' for any other text. */
export function blockStop(text) {
  const file = FILE_IN_DOCUMENT.exec(text);
  return file ? I18n.t('flows_config.combine_file_input', { name: JSON.parse(file[1]) }) : serviceStop(text);
}

/** The sentence for a recorded failure whose reason has a code; '' for any other text. */
export const failureReason = (text) => protectionStop(text) || blockStop(text);
