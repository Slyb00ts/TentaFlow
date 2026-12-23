// ===== File: lib/failure-reason.js - why a run or a step failed, in the reader's words =====
//
// The server keeps a reason as a code with a sentence for its log. The codes of
// data protection are read in protection-stop.js, those of a call to an external
// service here (`external_services::reason` in tentaflow-core).

import { I18n } from '/js/i18n.js';
import { protectionStop } from '/js/lib/protection-stop.js';

const SERVICE = /\bexternal_service\.([a-z_]+?)(?:_(\d{3}))?:/;
const TEXTS = new Set([
  'denied', 'not_found', 'disabled', 'secret_missing', 'unsupported', 'unavailable', 'settings', 'no_callback_address',
  'name', 'address', 'network', 'certificate', 'login', 'timeout', 'redirect', 'too_large', 'protocol', 'path', 'result_path',
  'header', 'value', 'form', 'status', 'wait_limit', 'job_failed', 'cancelled', 'service_removed',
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

/** The sentence for a recorded failure whose reason has a code; '' for any other text. */
export const failureReason = (text) => protectionStop(text) || serviceStop(text);
