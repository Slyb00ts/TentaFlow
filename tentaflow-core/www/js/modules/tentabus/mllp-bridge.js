// ===== File: modules/tentabus/mllp-bridge.js - what a bridge to a hospital system adds to the wizard and to its page =====
//
// HL7 v2 messages travel over MLLP between two systems, and the one that opens
// the connection is the one that sends. So the first question is who connects
// to whom, and the rest follows: a port of this computer that takes messages
// into one topic, or a connection of ours that sends the messages of a topic.
// The address, the certificates and the consent to go without encryption are
// the shared connection form; there are no filters, headers or logins here.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import * as M from '/js/modules/tentabus/bridge-model.js';
import { paintTopicEnvironmentAlert } from '/js/modules/tentabus/bridge-forms.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-select.js';

const { TB } = M;
const ROLES = [['listen', 'download'], ['connect', 'upload']];
const LETTERS_DEFAULT = 'default';

export const isMllp = (detail) => detail?.config?.kind === 'mllp';

/** Who may connect, as one line: the addresses, or every system with a known certificate. */
export const peersText = (connection) => M.allowedPeers(connection).join(', ') || TB('mllp.allow_certificates');

/** "Kto się z kim łączy?" of the wizard's first step. */
export function roleCardsHtml(connection) {
  return `
    <div class="wizard-section-sub">${escapeHtml(TB('mllp.role'))}</div>
    <tf-choice-group data-role="mllp-role" value="${escapeAttr(connection.role)}" columns="2" aria-label="${escapeAttr(TB('mllp.role'))}">
      ${ROLES.map(([role, icon]) => `<tf-choice-card value="${role}" icon="${icon}" heading="${escapeAttr(TB(`mllp.role_${role}`))}" description="${escapeAttr(TB(`mllp.role_${role}_desc`))}"></tf-choice-card>`).join('')}
    </tf-choice-group>`;
}

/**
 * The fields of the messages of a bridge: the topic and, for messages that come in, what is checked and how letters are
 * read. `topics` = the topics for HL7 v2 messages, the only ones the server accepts; `switchable` = a stored route.
 */
export function messageFieldsHtml(draft, { topics = [], switchable = false } = {}) {
  const incoming = draft.direction === 'in';
  return `
    ${topics.length ? '' : `<tf-alert tone="warning" title="${escapeAttr(TB('mllp.no_topics_title'))}" message="${escapeAttr(TB('mllp.no_topics_text'))}"></tf-alert>`}
    <tf-select data-role="topic" label="${escapeAttr(TB('route.topic'))}" hint="${escapeAttr(TB('mllp.topic_hint'))}" searchable></tf-select>
    <div data-role="topic-env" hidden></div>
    ${incoming ? `
    <tf-checkbox data-role="check" label="${escapeAttr(TB('mllp.check'))}" description="${escapeAttr(TB('mllp.check_desc'))}" ${draft.check ? 'checked' : ''}></tf-checkbox>
    <tf-disclosure data-role="message-advanced" label="${escapeAttr(TB('mllp.more'))}" ${draft.letters ? 'open' : ''}>
      <tf-select data-role="letters" label="${escapeAttr(TB('mllp.letters'))}" hint="${escapeAttr(TB('mllp.letters_hint'))}"></tf-select>
    </tf-disclosure>` : ''}
    ${switchable ? `<tf-checkbox data-role="enabled" label="${escapeAttr(TB('route.enabled'))}" description="${escapeAttr(TB('route.enabled_desc'))}" ${draft.enabled !== false ? 'checked' : ''}></tf-checkbox>` : ''}`;
}

/** Binds the fields to the draft; answers `{ problems() }` as the fields of the other kinds do. */
export function wireMessageFields(root, draft, { topics = [], topicEnvironment = null, environment = () => '', onChange = () => {} } = {}) {
  const q = (role) => root.querySelector(`[data-role="${role}"]`);
  const show = () => paintTopicEnvironmentAlert(q('topic-env'), draft.topic, topicEnvironment, environment());
  const checkbox = (role, key) => q(role)?.addEventListener('change', (e) => { draft[key] = Boolean(e.detail?.checked ?? e.target.checked); onChange(); });
  const topic = q('topic');
  topic.setOptions(topics.map((name) => ({ value: name, label: name })), draft.topic);
  topic.addEventListener('change', (e) => { draft.topic = e.detail.value; show(); onChange(); });
  checkbox('check', 'check');
  checkbox('enabled', 'enabled');
  const letters = q('letters');
  if (letters) {
    // A set stored by another program stays choosable, so opening the window never changes it.
    const names = M.HL7_LETTERS.includes(draft.letters) ? M.HL7_LETTERS : [...M.HL7_LETTERS, draft.letters];
    letters.setOptions(names.map((name) => ({ value: name || LETTERS_DEFAULT, label: M.lettersText(name) })), draft.letters || LETTERS_DEFAULT);
    letters.addEventListener('change', (e) => { draft.letters = e.detail.value === LETTERS_DEFAULT ? '' : e.detail.value; onChange(); });
  }
  show();
  return { problems: () => M.routeProblems(draft, { topics }) };
}

/** The rows of the summary that only a hospital system has. */
export function mllpSummaryRows(connection, route) {
  const incoming = M.listens(connection);
  return [
    [TB('mllp.role'), TB(`mllp.role_${connection.role}`)],
    [TB(incoming ? 'mllp.own_address' : 'summary.address'), M.draftAddresses(connection).join(', ')],
    ...(incoming ? [[TB('mllp.allow'), peersText(connection)]] : []),
    [TB('summary.security'), M.securityText(connection)],
    [TB(incoming ? 'mllp.topic_in' : 'mllp.topic_out'), route.topic],
    ...(incoming ? [[TB('mllp.check_row'), M.checkText(route.check)]] : []),
  ];
}
