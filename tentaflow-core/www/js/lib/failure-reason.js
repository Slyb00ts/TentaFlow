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

// The places and the rules come beside the code (`health.rs`); a value of the document never does.
const HEALTH = /\b(hl7_message|fhir_resource|file)\.([a-z_]+) (\[.*?\]): /;
const HEALTH_STOPS = {
  hl7_message: new Set(['settings', 'unreadable', 'no_message', 'several', 'not_valid', 'value', 'no_list', 'not_written']),
  fhir_resource: new Set(['settings', 'unreadable', 'no_resource', 'not_valid', 'not_whole', 'value', 'not_written', 'dictionary', 'unfinished']),
  file: new Set(['settings', 'folder', 'name', 'missing', 'too_large', 'not_running', 'no_bucket', 'grantor', 'failed', 'no_file']),
};
const HEALTH_WORDS = { hl7_message: 'hl7_message', fhir_resource: 'fhir_resource', file: 'file_block' };

/** What is wrong and where: `PID-7: the value is written wrongly`. A line without a name is told by its number. */
function healthProblem(words, { place, rule }) {
  const says = I18n.t(`${words}.rule.${rule}`);
  const where = place.startsWith('#') ? I18n.t(`${words}.stop.line`, { number: place.slice(1) }) : place;
  return where ? I18n.t(`${words}.stop.at`, { place: where, rule: says }) : says;
}

function healthStop(text) {
  const found = HEALTH.exec(text);
  if (!found) return '';
  const [, block, code, named] = found;
  const words = HEALTH_WORDS[block];
  const problems = JSON.parse(named);
  const list = problems.filter(({ rule }) => rule).map((problem) => healthProblem(words, problem)).join('; ');
  return I18n.t(`${words}.stop.${HEALTH_STOPS[block].has(code) ? code : 'other'}`, {
    place: problems[0]?.place ?? '', problems: list ? `${list[0].toUpperCase()}${list.slice(1)}.` : '',
  }).trim();
}

// The name beside the code is a field of the message or a domain, never a value.
const EMAIL = /\bsend_email\.([a-z_]+) \[("(?:[^"\\]|\\.)*")\]: /;
const EMAIL_STOPS = new Set(['settings', 'field', 'address', 'nobody', 'people', 'text_long', 'no_file', 'file_large', 'no_server', 'domain', 'full']);

function emailStop(text) {
  const found = EMAIL.exec(text);
  return found ? I18n.t(`send_email.stop.${EMAIL_STOPS.has(found[1]) ? found[1] : 'other'}`, { name: JSON.parse(found[2]) }) : '';
}

/** The sentence for a block that stopped with a code of its own or of a service; '' for any other text. */
export function blockStop(text) {
  const file = FILE_IN_DOCUMENT.exec(text);
  return file ? I18n.t('flows_config.combine_file_input', { name: JSON.parse(file[1]) }) : healthStop(text) || emailStop(text) || serviceStop(text);
}

/** The sentence for a recorded failure whose reason has a code; '' for any other text. */
export const failureReason = (text) => protectionStop(text) || blockStop(text);
