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

// The places and the rules come beside the code (`health.rs`); a value of the message never does.
const HL7 = /\bhl7_message\.([a-z_]+) (\[.*?\]): /;
const HL7_STOPS = new Set(['settings', 'unreadable', 'no_message', 'several', 'not_valid', 'value', 'no_list', 'not_written']);

/** What is wrong and where: `PID-7: the value is written wrongly`. A line without a name is told by its number. */
function hl7Problem({ place, rule }) {
  const says = I18n.t(`hl7_message.rule.${rule}`);
  const where = place.startsWith('#') ? I18n.t('hl7_message.stop.line', { number: place.slice(1) }) : place;
  return where ? I18n.t('hl7_message.stop.at', { place: where, rule: says }) : says;
}

function hl7Stop(text) {
  const found = HL7.exec(text);
  if (!found) return '';
  const problems = JSON.parse(found[2]);
  const list = problems.filter(({ rule }) => rule).map(hl7Problem).join('; ');
  return I18n.t(`hl7_message.stop.${HL7_STOPS.has(found[1]) ? found[1] : 'other'}`, {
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
  return file ? I18n.t('flows_config.combine_file_input', { name: JSON.parse(file[1]) }) : hl7Stop(text) || emailStop(text) || serviceStop(text);
}

/** The sentence for a recorded failure whose reason has a code; '' for any other text. */
export const failureReason = (text) => protectionStop(text) || blockStop(text);
