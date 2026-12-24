// ===== File: ml-studio-problems.js - what stopped an ML Studio action and what to do about it =====

import { I18n } from '/js/i18n.js';
import { protectionStop, withoutIds } from '/js/lib/protection-stop.js';
import { sentenceOf, serverText } from '/js/protocol/server-words.js';

const t = (key, vars) => I18n.t(`ml_studio.${key}`, vars);

// Refusals the server names by a code. Their wording is English and meant for the logs.
const REFUSALS = ['viewer_only_looks', 'owner_only', 'admin_only', 'no_work_permission', 'invite_power_user'];

// Wording of Core, its trainers and the transport. The first match wins, so a wording
// that may stand inside another one comes after it. Named groups fill the sentence.
const KNOWN = [
  [/request \S+ timed out after \d+ms|transport closed/, 'no_answer'],
  [/speech training environment not ready \((?<name>[^]*)\)$/, 'speech_environment'],
  [/speech trainer failed \((?<name>\w*)\)/, 'speech_failed'],
  [/speech trainer was stopped by the system/, 'speech_killed'],
  [/speech training ran out of memory/, 'speech_memory'],
  [/speech transcript too long \(recording (?<name>[^)]*)\)/, 'transcript_too_long'],
  [/too many speech samples \(have (?<count>\d+), limit (?<max>\d+)\)/, 'too_many_samples'],
  [/Nie można uruchomić uv na węźle/, 'uv_missing'],
  [/not enough labeled rows to train \(have (?<count>\d+), need at least (?<min>\d+)\)/, 'few_rows'],
  [/regression target '(?<name>[^]*)' has non-numeric values/, 'target_not_number'],
  [/target column '(?<name>[^]*)' not found/, 'target_missing'],
  [/target column looks like an identifier|too many target classes/, 'target_is_id'],
  [/target has fewer than 2 classes/, 'one_class'],
  [/training rows hold fewer than 2 classes/, 'one_class_left'],
  [/no (?:usable|encodable) feature columns/, 'no_features'],
  [/too many features after one-hot/, 'too_many_features'],
  [/uploaded file is empty|JSONL file has no records|dataset pusty/, 'empty_file'],
  [/uploaded file is too large|upload exceeds size limit/, 'file_too_large'],
  [/unsupported file extension/, 'file_type'],
  [/(?:JSONL (?:at )?(?:record|line)|wiersz) (?<line>\d+)\b.*(?:JSON|not an object|:)/, 'bad_line'],
  [/no usable records|nie dał użytecznych rekordów/, 'no_records'],
  [/no stored raw data/, 'no_content'],
  [/za mało zatwierdzonych obrazów|zbiór za mały do treningu/, 'few_images'],
  [/dataset (?:not found|unavailable|no longer available)|dataset źródłowy niedostępny|resource not found/, 'dataset_gone'],
  [/project not found|not a member of this project/, 'project_gone'],
  [/resource changed on the server|(?:training data|COCO dataset) changed|(?:data|dataset) reference mismatch/, 'data_changed'],
  [/required evidence is unavailable/, 'unavailable'],
  [/not authorized/, 'not_allowed'],
  [/mlstudio\.\w+ permission required/, 'no_permission'],
  [/revision main of (?<name>\S+) is not available/, 'weights_unavailable'],
  [/revision \w+ of (?<name>\S+) is not available/, 'base_unavailable'],
  [/cached file of (?<name>\S+) is damaged/, 'base_damaged'],
  [/ of (?<name>\S+) differs from revision/, 'base_differs'],
  [/(?<name>\S+) answered with another commit/, 'base_differs'],
  [/(?<name>\S+) is an adapter of another model/, 'base_adapter'],
  [/(?<name>\S+) runs code of another repository/, 'base_code'],
  [/answered for other data|training request changed on disk/, 'not_confirmed'],
  [/another (?:training job|export) is already running/, 'service_busy'],
  [/no recorded version of its base model|adapter was not trained on revision/, 'no_base_version'],
  [/node treningowy nieosiągalny|did not confirm that it stopped|command \S+ timed out|GET https?:\S+\/status\//, 'lost'],
  [/(?:serwis|silnik) (?<name>\S+) (?:niedostępny|bez endpointu)/i, 'service_off'],
  [/peer \S+ is not trusted|mesh (?:transport|security) (?:not available|niedostępny)|brak adresu LAN|transfer datasetu utknął/, 'node_unreachable'],
  [/przerwany przez restart/, 'interrupted'],
  [/timed out/, 'timeout'],
  [/\b(?:POST|GET) https?:/, 'service_failed'],
];

const values = (groups = {}) => Object.fromEntries(
  Object.entries(groups).map(([name, value]) => [name, name === 'name' ? value : Number(value)]),
);

/// The error of a request, or the one a finished run recorded, as a sentence. An error
/// nobody foresaw is still shown, without its technical wrapping. `none` is what to say
/// when there is no text at all.
export function mlProblem(error, none = t('unknown_error')) {
  const code = error?.reason?.code;
  if (REFUSALS.includes(code)) return t(`problem.${code}`);
  const text = serverText(error).replace(/^protocol error \w+: */, '').trim();
  if (!text) return none;
  const stopped = protectionStop(text);
  if (stopped) return stopped;
  for (const [pattern, key] of KNOWN) {
    const found = pattern.exec(text);
    if (found) return t(`problem.${key}`, values(found.groups));
  }
  return withoutIds(sentenceOf(text, error?.code));
}

// Training copies were once named by the start of their own id, a UUIDv7, which holds
// the moment the copy was made. That moment is what copies are named by now.
const COPY_BY_ID = /^Trening · ([0-9a-f]{8})-([0-9a-f]{4})-7[0-9a-f]{3}\.(csv|jsonl)$/;

/// The name to show for a dataset. Only the name the system itself gave is reworded.
export function datasetName(name) {
  const found = COPY_BY_ID.exec(name ?? '');
  if (!found) return name;
  const made = new Date(parseInt(found[1] + found[2], 16));
  const local = new Date(made.getTime() - made.getTimezoneOffset() * 60_000);
  return `${t('data.copy_name', { date: local.toISOString().slice(0, 19).replace('T', ' ') })}.${found[3]}`;
}
