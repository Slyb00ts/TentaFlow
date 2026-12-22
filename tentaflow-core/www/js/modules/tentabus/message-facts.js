// ===== File: modules/tentabus/message-facts.js - what a message says about itself in words, and the fold with what only machines read =====
//
// Shared by the message preview, the journal and the unprocessed messages. A
// list names nothing by an id, not even by a shortened one: it says where a
// message came from and who sent it in words. The ids and hashes themselves
// stand whole in one fold of the message's details, never in a tooltip.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { T } from '/js/modules/tentabus/format.js';
import { bytesToPreviewText, isBinaryPayload } from '/js/modules/tentabus/payload.js';
import '/js/components/tf-disclosure.js';

// `FlowOrigin::as_str` (flow_engine/dispatcher.rs): a flow stamps its own origin on what it publishes, and Events names the same ones.
const RUN_ORIGINS = new Set(['chat', 'dashboard', 'project', 'code_studio', 'api', 'addon', 'camera', 'meeting', 'scheduler', 'mesh', 'agent', 'system', 'bus', 'process']);
// The same two places under the names the bus itself gives them (dispatch/bus.rs, api/bus_rest.rs).
const BUS_ORIGINS = { ui: 'dashboard', 'v1.bus.rest': 'api' };
// `ActorKind::as_str` (auth/actor.rs).
const SENDER_KINDS = new Set(['user', 'api_key', 'addon', 'system']);

/** Where a message came from (`tf.origin`) in words: "Panel", "API zewn.", "Mostek"; `''` for a message that does not say. */
export function sourceLabel(origin) {
  const text = String(origin ?? '');
  if (!text) return '';
  const run = BUS_ORIGINS[text] ?? text;
  if (RUN_ORIGINS.has(run)) return I18n.t(`events.origin_${run}`);
  if (text === 'bridge') return T('journal.bridge');
  // `s3:<instance id>` (s3/events.rs): the id is no name, the application is.
  if (text.startsWith('s3:')) return I18n.t('s3.title');
  return T('fmt.source_other');
}

/** What kind of account sent a message (`tf.actor_kind`): "użytkownik", "klucz API"; `''` when it is not known. */
export function senderKindLabel(kind) {
  return SENDER_KINDS.has(kind) ? I18n.t(`events.actor_kind_${kind}`) : '';
}

// A UUID, or a run of 12 or more hex digits that mixes digits and letters: a plain number (an order, a PESEL) is a key a person knows.
const OPAQUE = /(?<![0-9a-z])(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|(?=[0-9a-f]*\d)(?=\d*[a-f])[0-9a-f]{12,})(?![0-9a-z])/i;

/** Whether a message key means nothing to a person: bytes that are no text, or text built around an id or a hash. */
export const isTechnicalKey = (key) => isBinaryPayload(key) || OPAQUE.test(bytesToPreviewText(key, 4096));

/**
 * "Dane techniczne": a closed fold with the whole values. `facts` = `[label,
 * text]` pairs, a pair without a text is left out; `extra` = markup after
 * them. Nothing to show gives no fold.
 */
export function technicalHtml(facts, { open = false, extra = '' } = {}) {
  const known = facts.filter(([, text]) => text);
  if (!known.length && !extra) return '';
  const grid = known.length
    ? `<div class="tb-kv-grid">${known.map(([label, text]) => `<div class="k">${escapeHtml(label)}</div><div class="v mono">${escapeHtml(text)}</div>`).join('')}</div>`
    : '';
  return `<tf-disclosure class="tb-tech" data-role="technical" label="${escapeAttr(I18n.t('governance.technical'))}"${open ? ' open' : ''}>${grid}${extra}</tf-disclosure>`;
}
