// ===== File: modules/config-import/words.js - the preview of an import in the reader's words =====
//
// The server names a thing, a setting, a reason and what is left to do by a
// code (services/config_bundle, dispatch/environment_import.rs). Here each code
// becomes a sentence; nothing here touches the page.

import { I18n } from '/js/i18n.js';
import { formatBytes } from '/js/utils.js';
import { getNodeName, settingCaption } from '/js/modules/flows-builder/node-i18n.js';
import { ownZone, timesInWords } from '/js/modules/scheduler/times.js';
import { durationText } from '/js/modules/sla/model.js';

export const T = (key, params) => I18n.t(`config_import.${key}`, params);

const found = (key, params) => {
  const text = I18n.t(key, params);
  return text === key ? '' : text;
};

const quoted = (text) => T('quoted', { text });

/** In the order a person reads them: first what they work with, then what it stands on. */
const KINDS = [
  'flows', 'process', 'prompt', 'bus_topic', 'bus_schema', 'bus_bridge', 'external_service', 'schedule', 'model_aliases', 'flow_model_bindings', 'settings',
];

const place = ({ table }) => (KINDS.includes(table) ? KINDS.indexOf(table) : KINDS.length);

/** Sorted by kind and name, in the language of the console. */
export function inReadingOrder(entries) {
  return [...entries].sort((a, b) => place(a) - place(b) || a.label.localeCompare(b.label, I18n.getLanguage(), { numeric: true }));
}

export const keyOf = ({ table, resourceId }) => `${table}:${resourceId}`;

export const kindName = (table) => found(`config_import.kind.${table}`) || T('kind.other');

// ----- what is left to do -----

// What was typed into a block: a whole command, or a part of a text whose setting is there.
const TYPED = { argv: 'typed_command', '': 'typed_part' };

const isStep = (kind) => kind.startsWith('bpmn_');

/** What the person does themselves after the import, with the block or the step that waits for it. */
export function needText({ kind, name, block, blockKind }) {
  const what = kind === 'secret'
    ? T(`secret.${['password', 'token', 'key', 'client_secret'].includes(name) ? name : 'other'}`, { name })
    : T(`need.${kind === 'typed' ? TYPED[name] ?? 'typed' : kind}`, { name: name ? quoted(name) : T('unnamed') });
  const where = block || (blockKind ? getNodeName(blockKind) : '');
  return where ? T(isStep(blockKind) ? 'in_step' : 'in_block', { what, block: quoted(where) }) : what;
}

// ----- why something was not imported -----

// Whose texts say a code. The screen a thing belongs to tells its reader to type
// something else in, which cannot be done here, so such codes have a text of
// their own.
const OWN = 'config_import.reason';
const REASONS = {
  import: [OWN],
  bus: ['tentabus_bridges.errors', 'tentabus.errors'],
  external_service: [OWN, 'external_services.error'],
  scheduler: [OWN, 'scheduler.error'],
};

export function reasonText(reason) {
  const text = String(reason ?? '').trim();
  const [, owner, code, detail = ''] = /^([a-z_]+)\.([a-z_]+)(?::\s*([\s\S]+))?$/.exec(text) ?? [];
  const places = REASONS[owner] ?? [];
  const known = places.map((path) => found(`${path}.${code}`, { detail })).find(Boolean);
  return known || found(`${OWN}.${text}`) || T('reason.other', { reason: text });
}

// ----- what changes -----

const MILLISECONDS = new Set(['retention_ms', 'dedup_window_ms', 'retry_backoff_ms']);
const BYTES = new Set(['retention_bytes_per_partition', 'max_inline_bytes']);
// No block describes how it points at the library of prompts; its form has the words.
const PROMPT_VERSION = /_prompt(_id)?_version$/;
const PROMPT_SETTINGS = [[PROMPT_VERSION, 'version'], [/_prompt(_id)?$/, 'pick'], [/^prompt_values\b/, 'values']];
// What a bundle holds in the place of a value that stays on its server.
const LEFT_OUT = '[redacted]';
// Values other screens already have words for.
const VALUES = {
  acks: 'tentabus.settings.write.acks_', ack_guarantee: 'tentabus.settings.write.guarantee_',
  durability_class: 'tentabus.settings.write.durability_', validation: 'tentabus.settings.pattern.mode_',
  compatibility: 'tentabus.schemas.compat.', direction: 'tentabus_bridges.direction.', status: 'config_import.status.',
};

function valueText(field, value) {
  if (value == null || value === '') return T('empty');
  if (value === 'latest' && PROMPT_VERSION.test(field)) return I18n.t('prompts.newest');
  if (value === 'true' || value === 'false') return I18n.t(value === 'true' ? 'common.yes' : 'common.no').toLowerCase();
  if (MILLISECONDS.has(field)) return durationText(Number(value));
  if (BYTES.has(field)) return formatBytes(Number(value));
  // A description is known by the hash of its files; its beginning tells two apart.
  if (field === 'soap.description') return `WSDL ${value.slice(0, 8)}`;
  if (field === 'max_runtime_seconds') return durationText(Number(value) * 1000);
  if (field === 'schedule_expr') return scheduleText(value);
  if (field === 'compression') return I18n.t(`tentabus.settings.write.compression_${value === 'none' ? 'off' : 'on'}`);
  return (VALUES[field] && found(`${VALUES[field]}${value}`)) || value.replaceAll(LEFT_OUT, '***');
}

function scheduleText(expression) {
  const kind = expression.includes(' ') ? 'cron' : /^\d+[smhd]?$/.test(expression) ? 'interval' : 'once';
  try {
    return timesInWords({ schedule_kind: kind, schedule_expr: expression, timezone: ownZone() });
  } catch {
    return expression;
  }
}

/** The caption of a setting of the thing itself; what is deeper goes under its first word. */
function fieldName(table, field) {
  const [head] = field.split('.');
  return found(`config_import.field.${table}.${head}`) || found(`config_import.field.${head}`) || T('field.other');
}

function partName(table, { part, partKind }) {
  if (partKind) return T(isStep(partKind) ? 'step' : 'block', { name: quoted(part || getNodeName(partKind)) });
  if (table === 'prompt' && part) return I18n.t('prompts.version_n', { version: part });
  return part ? quoted(part) : '';
}

function settingName(table, change, templates) {
  const { partKind, field } = change;
  if (!partKind || isStep(partKind)) return fieldName(table, field);
  if (field === 'label') return I18n.t('common.name');
  const properties = templates.get(partKind) ?? {};
  if (properties[field]?.title_key) return settingCaption(field, properties[field]);
  // Any other setting has only the key it is stored under, which says nothing to a reader.
  const [, word] = PROMPT_SETTINGS.find(([key]) => key.test(field)) ?? [];
  return word ? I18n.t(`flows_config.prompt.${word}`) : T('field.other');
}

/** One change as a row: what, how it is now and how it will be. */
export function changeRow(table, change, templates) {
  const { field } = change;
  const part = partName(table, change);
  if (!field) {
    return change.before == null
      ? { what: part, now: T('absent'), after: T('comes') }
      : { what: part, now: T('present'), after: T('goes') };
  }
  const name = settingName(table, change, templates);
  const what = part ? T('setting_of', { part, setting: name }) : name;
  if (field === 'layout') return { what, now: '', after: T('other_layout') };
  // It differs in a way that two values next to each other would not show.
  if (change.before === '' && change.after === '') return { what, now: '', after: T('differs') };
  return { what, now: valueText(field, change.before), after: valueText(field, change.after) };
}

/** Rows a reader would see twice are shown once: a rule of times has its kind next to its expression. */
export const changeRows = (entry, templates) => entry.changes
  .filter(({ field, partKind }) => partKind || field !== 'schedule_kind')
  .map((change) => changeRow(entry.table, change, templates));
