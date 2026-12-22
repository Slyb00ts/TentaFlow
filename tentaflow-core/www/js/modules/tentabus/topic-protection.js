// ===== File: modules/tentabus/topic-protection.js - whether a topic removes personal data before a message is stored =====
//
// Not to be mistaken for Ukrywanie danych (topic-hiding.js): a hiding rule
// decides what a reader sees and leaves the stored message alone, while an
// anonymization rule changes the message BEFORE the write, so nobody can bring
// the removed data back. The rule itself lives in the organization's data
// protection settings (governance/policy.js) and is only shown from here.
//
// What the server does (`bus/privacy.rs` `protect_batch`):
//   - no rule: messages are stored as they come;
//   - a rule that is switched off, does not fit the topic's payloads or has no
//     detector to run with refuses EVERY write. It never lets the original
//     through, so such a topic stands still until the rule works again.
//
// Only someone who manages the policy may learn any of this
// (`compliance.policy.manage`); for anyone else the shell passes no state.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { T } from '/js/modules/tentabus/format.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-spinner.js';

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

const MEDIA = {
  json: /^application\/(?:json|.*\+json)$/,
  xml: /^(?:application\/xml|text\/xml|application\/fhir\+xml)$/,
  hl7v2: /^(?:application\/hl7-v2|x-application\/hl7-v2\+er7)$/,
  text: /^text\/plain$/,
};

/**
 * The one rule format that fits a topic (`json` / `xml` / `hl7v2` / `text`), or
 * '' when none does. Mirrors the server's check (`privacy.rs` `media_matches`
 * and `protect_batch`): a rule saved with any other format stops the topic.
 */
export function protectableFormat({ contentType, schemaId } = {}) {
  const [media, ...params] = String(contentType ?? '').trim().toLowerCase().split(';').map((part) => part.trim());
  if (params.some((param) => param !== 'charset=utf-8' && param !== 'charset="utf-8"')) return '';
  if (!media) return params.length ? '' : 'json';
  const format = Object.keys(MEDIA).find((key) => MEDIA[key].test(media)) || '';
  return format === 'text' && schemaId ? '' : format;
}

/**
 * The state of one topic from the instance's `{ rules, detector, error }`
 * (`null` while they are being read): `loading`, `unknown`, `none`, `active`, or why nothing can be
 * published: `disabled`, `format` (another format would fit), `unsupported`
 * (none would) or `detector`.
 */
export function protectionState(data, topic) {
  if (!data) return 'loading';
  if (data.error) return 'unknown';
  const rule = data.rules.find((r) => r.target === topic.name);
  if (!rule) return 'none';
  if (!rule.enabled) return 'disabled';
  const format = protectableFormat(topic);
  if (!format) return 'unsupported';
  if (rule.format !== format) return 'format';
  return data.detector ? 'active' : 'detector';
}

const HALTED = new Set(['disabled', 'format', 'unsupported', 'detector']);

/** Whether the topic refuses every message in this state. */
export const isHalted = (state) => HALTED.has(state);

/** Why nothing can be published, in one or two sentences. */
export const haltedText = (state) => T(`protection.text.${state}`);

/** The card above the hiding rules. `view` = `{ state, error, supported }`. */
export function protectionCardHtml({ state, error = '', supported = true }) {
  if (state === 'loading') {
    return `<div class="section-card"><div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div></div>`;
  }
  const chip = isHalted(state) ? ['halted', 'warn'] : [state, state === 'active' ? 'ok' : state === 'unknown' ? 'warn' : 'neutral'];
  // A rule for messages the anonymization cannot read would only stop the topic.
  const offered = state !== 'none' || supported;
  const [go, label, icon] = {
    unknown: ['protection-reload', 'shell.retry', 'refresh'],
    none: ['protection-open', 'protection.add', 'plus'],
    detector: ['protection-settings', 'protection.settings', 'settings'],
  }[state] || ['protection-open', 'protection.open', 'settings'];
  const text = [T(`protection.text.${state}`), offered ? '' : T('protection.text.none_unsupported'), error].filter(Boolean).join(' ');
  return `
    <div class="section-card" data-protection="${escapeAttr(state)}">
      <div class="section-card-head">
        <div class="title">${sprite('filter')} ${escapeHtml(T('protection.title'))} <tf-chip size="sm" variant="outline" status="${chip[1]}" label="${escapeAttr(T(`protection.chip.${chip[0]}`))}"></tf-chip></div>
        ${offered ? `<div class="actions"><tf-button variant="secondary" size="sm" icon="${icon}" data-go="${go}">${escapeHtml(T(label))}</tf-button></div>` : ''}
      </div>
      <div class="section-sub">${escapeHtml(text)}</div>
    </div>`;
}

const REFUSALS = {
  profile_disabled: 'disabled',
  protection_unavailable: 'detector',
  policy_changed: 'changed',
  unsupported_record_format: 'format', unsupported_content_type: 'format', binary_record: 'format',
  protected_routing_key: 'metadata', protected_idempotency_key: 'metadata', protected_correlation_id: 'metadata', unsafe_header: 'metadata',
  schema_mismatch: 'fields', missing_private_field: 'fields',
  personal_data_in_public_field: 'public_field',
  protected_payload_too_large: 'size',
};

/**
 * A write refused by the anonymization rule, in plain words; '' for any other
 * message. The cause names the organization's policy, so it is told only to
 * someone who may manage it.
 */
export function protectionRefusal(message, canManage) {
  const code = /\bprotected topic: ([a-z_]+)/.exec(String(message ?? ''))?.[1];
  if (!code) return '';
  if (!canManage) return T('protection.refusal.plain');
  return T(`protection.refusal.${Object.hasOwn(REFUSALS, code) ? REFUSALS[code] : 'other'}`);
}
