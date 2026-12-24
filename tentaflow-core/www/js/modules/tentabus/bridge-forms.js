// ===== File: modules/tentabus/bridge-forms.js - the fields of a bridge's connection and of a route (mockups x02-krok2/3, x04-*) =====
//
// One markup and one wiring for the wizard's steps and the change windows, so
// the same field never reads two ways. The fields write into a draft object
// (`bridge-model.js`: `newConnectionDraft`, `newRouteDraft`) and call
// `onChange()`; showing and hiding parts (a plain-text warning, the
// certificate files, the login rows) toggles `hidden` instead of redrawing, so
// a field never loses the keyboard. A secret's value lives in `draft.secrets`
// only while the form is open and is never written to a title or an attribute
// other than the input's own value.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { TB, listens, hasOwnCertificate, securityText, limitKeys, kindLabel, keyModes, MQTT_VERSIONS, TLS_MIN_VERSIONS, COMPRESSIONS, PARTITIONERS, KAFKA_START, loginHasPassword, timeZoneName, MAX_HOSTS, extraHostProblems, SECURITY_MODES, CONFIRM_OUT, CONFIRM_IN, RETAIN_MODES, RETAINED_MODES, HEADER_MODES, REJECT_MODES, QUEUE_TYPES, connectionProblems, routeProblems, routeFieldNames, routeErrorKey, draftLoop, keyFileProblem, certFileProblem, ADVANCED_ENDPOINT, DEFAULT_COMPRESSION, HOPS_DEFAULT, LIMIT_KEYS, loginModes, advancedEndpoint, portAfterSecurity, topicEnvironmentClash, envWord, stateLabel, TC } from '/js/modules/tentabus/bridge-model.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-select.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-radio.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-alert.js';

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const RANGE_FIELDS = new Set([...Object.values(ADVANCED_ENDPOINT).flat().map((a) => a[1]), ...LIMIT_KEYS.map((a) => a[1])]);
// The hint of a limit; one of a hospital system has its own range.
const advancedHint = (draft, field) => TB(draft.kind === 'mllp' && field === 'maxMsgBytes' ? 'mllp.max_msg_hint' : `form.adv.${field}_hint`);
const q = (root, role) => root.querySelector(`[data-role="${role}"]`);

const readFile = (file) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => resolve(String(reader.result || ''));
  reader.onerror = () => reject(reader.error);
  reader.readAsText(file);
});

/** The kinds with a card: the ones the nodes can run are choosable, the rest are shown as "wkrótce". */
export function kindCardsHtml(draftKind, availableKinds) {
  const cards = [['mqtt', 'network'], ['kafka', 'broadcast'], ['amqp', 'share'], ['mllp', 'building'], ['message_log', 'database']].map(([kind, icon]) => {
    const on = (availableKinds || []).includes(kind);
    return `<tf-choice-card value="${kind}" icon="${icon}" heading="${escapeAttr(kindLabel(kind))}" description="${escapeAttr(TB(`kind.${kind}_blurb`))}" ${on ? '' : `disabled pill="${escapeAttr(TB('kind.soon'))}"`}></tf-choice-card>`;
  }).join('');
  return `<tf-choice-group data-role="kind" value="${escapeAttr(draftKind)}" columns="2" aria-label="${escapeAttr(TB('kind.label'))}">${cards}</tf-choice-group>`;
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/** What the address field asks for, by kind: its label, its hint and an example. */
const HOST_FIELD = {
  mqtt: ['form.host', 'form.host_hint', 'mqtt.szpital.local'],
  amqp: ['form.host', 'form.host_hint_amqp', 'rabbitmq.szpital.local'],
  kafka: ['form.host', 'form.host_hint_kafka', 'kafka.szpital.local'],
  message_log: ['form.host', 'form.host_hint_journal', 'postgres.szpital.local'],
  mllp_listen: ['mllp.own_address', 'mllp.own_address_hint', '10.1.2.3'],
  mllp_connect: ['mllp.their_address', 'mllp.their_address_hint', 'laboratorium.szpital.local'],
};

/** Whether a route draft holds an advanced value that is not the default: the fold opens by itself, so it is not hidden. */
const routeAdvancedSet = (draft, hasOut) => Boolean(
  (hasOut && (draft.destination || draft.extraHeaders || draft.includeProvenance || (draft.contentType && draft.contentType !== 'topic')))
  || draft.allowEcho || String(draft.maxPartitions ?? '').trim() !== ''
  || (draft.hopsMax != null && String(draft.hopsMax) !== String(HOPS_DEFAULT)),
);

const firstSentence = (text) => /^.*?\.(?=\s|$)/.exec(String(text || ''))?.[0] || '';

/** Whether a connection draft holds an advanced value that is not the default: the fold opens by itself, so it is not hidden. */
const advancedSet = (draft) => [...advancedEndpoint(draft).map((a) => a[1]), ...limitKeys(draft.kind).map((a) => a[1]), 'serverName', 'pin', 'minVersion', 'clientId']
  .some((name) => String(draft[name] ?? '').trim() !== '') || Boolean(draft.compression && draft.compression !== DEFAULT_COMPRESSION);

/**
 * The connection fields. `opts`: `secretsSet` (names the server holds), `secrets`
 * (`false`: leave the secret rows out, a change window has its own), `files`
 * (`false`: leave the certificate files out).
 */
export function connectionFieldsHtml(draft, opts = {}) {
  const { secrets = true, files = true } = opts;
  const amqp = draft.kind === 'amqp';
  const kafka = draft.kind === 'kafka';
  const journal = draft.kind === 'message_log';
  const mllp = draft.kind === 'mllp';
  const opensPort = listens(draft);
  const [hostLabel, hostHint, hostExample] = HOST_FIELD[mllp ? `mllp_${draft.role}` : draft.kind] || HOST_FIELD.mqtt;
  const securityHint = (v) => TB(mllp && v !== 'off' ? `mllp.${draft.role}_${v}_desc` : `form.security_${v}_desc`);
  const securityCards = `
    <tf-choice-group data-role="security" value="${escapeAttr(draft.security)}" columns="3" aria-label="${escapeAttr(TB('form.security'))}">
      ${[['off', 'unlock'], ['server', 'lock'], ['mutual', 'key']].map(([v, icon]) => `<tf-choice-card value="${v}" icon="${icon}" heading="${escapeAttr(securityText({ ...draft, security: v }))}" description="${escapeAttr(securityHint(v))}"></tf-choice-card>`).join('')}
    </tf-choice-group>`;
  const advanced = `
    <tf-disclosure data-role="advanced" label="${escapeAttr(TB('form.advanced'))}">
      <div class="form-grid-2">
        ${kafka ? `<tf-input data-field="clientId" label="${escapeAttr(TB('form.client_id'))}" hint="${escapeAttr(TB('form.client_id_hint'))}" value="${escapeAttr(draft.clientId)}" autocomplete="off" spellcheck="false"></tf-input>
        <tf-select data-role="compression" label="${escapeAttr(TB('form.compression'))}" hint="${escapeAttr(TB('form.compression_hint'))}"></tf-select>` : ''}
        ${advancedEndpoint(draft).map(([, field, , , dflt]) => `<tf-input data-field="${field}" label="${escapeAttr(TB(`form.adv.${field}`))}" hint="${escapeAttr(TB(`form.adv.${field}_hint`))}" placeholder="${dflt}" inputmode="numeric" value="${escapeAttr(draft[field])}"></tf-input>`).join('')}
        ${limitKeys(draft.kind).map(([, field, dflt]) => `<tf-input data-field="${field}" label="${escapeAttr(TB(`form.adv.${field}`))}" hint="${escapeAttr(advancedHint(draft, field))}" placeholder="${dflt}" inputmode="numeric" value="${escapeAttr(draft[field])}"></tf-input>`).join('')}
        ${opensPort ? '' : `<tf-input data-field="serverName" label="${escapeAttr(TB('form.server_name'))}" hint="${escapeAttr(TB('form.server_name_hint'))}" value="${escapeAttr(draft.serverName)}"></tf-input>
        <tf-input data-field="pin" label="${escapeAttr(TB('form.pin'))}" hint="${escapeAttr(TB('form.pin_hint'))}" value="${escapeAttr(draft.pin)}"></tf-input>`}
        <tf-select data-role="minVersion" label="${escapeAttr(TB('form.min_version'))}" hint="${escapeAttr(TB('form.min_version_hint'))}"></tf-select>
      </div>
    </tf-disclosure>`;
  const fileRow = (role, labelKey, hintKey, accept) => `
    <div data-role="${role}-row">
      <tf-file-input data-role="${role}" accept="${accept}" label="${escapeAttr(TB(labelKey))}"></tf-file-input>
      <div class="tb-vr-hint" data-role="${role}-name">${escapeHtml(TB(hintKey))}</div>
    </div>`;
  return `
    <div class="form-grid-2">
      <tf-input data-field="host" label="${escapeAttr(TB(hostLabel))}" placeholder="${hostExample}" hint="${escapeAttr(TB(hostHint))}" value="${escapeAttr(draft.host)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-input data-field="port" label="${escapeAttr(TB('form.port'))}" inputmode="numeric" value="${escapeAttr(draft.port)}"></tf-input>
    </div>
    ${opensPort ? `<tf-textarea data-field="allow" style="margin-top:12px" rows="2" label="${escapeAttr(TB('mllp.allow'))}" value="${escapeAttr(draft.allow)}" spellcheck="false"></tf-textarea>` : `<div class="stack" data-role="extra-hosts" style="margin-top:12px">
      <div class="stack" data-role="host-rows"></div>
      <div class="tb-host-add"><tf-button variant="ghost" size="sm" icon="plus" data-role="host-add">${escapeHtml(TB('form.hosts_add'))}</tf-button><span class="muted" data-role="hosts-note">${escapeHtml(TB('form.hosts_lead', { max: MAX_HOSTS }))}</span></div>
    </div>`}
    ${journal
    ? `<div class="form-grid-2" style="margin-top:12px">
      <tf-input data-field="database" label="${escapeAttr(TB('form.database'))}" value="${escapeAttr(draft.database)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-input data-field="schema" label="${escapeAttr(TB('form.schema'))}" hint="${escapeAttr(TB('form.schema_hint'))}" value="${escapeAttr(draft.schema)}" autocomplete="off" spellcheck="false"></tf-input>
    </div>`
    : amqp
    ? `<tf-input data-field="vhost" style="margin-top:12px" label="${escapeAttr(TB('form.vhost'))}" placeholder="/" hint="${escapeAttr(TB('form.vhost_hint'))}" value="${escapeAttr(draft.vhost)}" autocomplete="off" spellcheck="false"></tf-input>`
    : kafka || mllp ? '' : `<tf-select data-role="version" style="margin-top:12px" label="${escapeAttr(TB('form.version'))}" hint="${escapeAttr(TB('form.version_hint'))}"></tf-select>`}
    <div class="wizard-section-sub">${escapeHtml(TB('form.security'))}</div>
    ${securityCards}
    ${journal ? `<tf-checkbox data-role="allow-plain" label="${escapeAttr(TC('encryption.allow'))}" description="${escapeAttr(TC('encryption.allow_desc'))}"></tf-checkbox>` : ''}
    <div data-role="plain-warning"><tf-alert tone="warning" title="${escapeAttr(journal ? TC('encryption.warn_title') : TB('form.plain_title'))}" message="${escapeAttr(journal ? TC('encryption.warn') : TB(mllp ? 'mllp.plain_text' : 'form.plain_text'))}"></tf-alert>
      ${journal ? '' : `<tf-checkbox data-role="plain-ok" label="${escapeAttr(TB('form.plain_confirm'))}"></tf-checkbox>`}</div>
    <div data-role="tls-files" class="stack">
      ${files ? fileRow('ca', opensPort ? 'mllp.their_ca' : 'form.ca', opensPort ? 'mllp.their_ca_hint' : 'form.ca_hint', '.pem,.crt,.cer') : ''}
      <div data-role="mutual-files" class="stack">
        ${files ? fileRow('cert', mllp ? 'mllp.own_cert' : 'form.cert', mllp ? 'mllp.own_cert_hint' : 'form.cert_hint', '.pem,.crt,.cer') : ''}
        ${files && secrets ? fileRow('key', mllp ? 'mllp.own_key' : 'form.key', 'form.key_hint', '.pem,.key') : ''}
        <div class="muted" data-role="key-format">${escapeHtml(TB('form.key_format'))}</div>
      </div>
    </div>
    ${advanced}
    ${mllp ? '' : `<div class="wizard-section-sub">${escapeHtml(TB('form.login'))}</div>
    <tf-select data-role="login" aria-label="${escapeAttr(TB('form.login'))}"></tf-select>
    <div data-role="plain-login" class="form-grid-2">
      <tf-input data-field="username" label="${escapeAttr(TB('form.username'))}" autocomplete="off" value="${escapeAttr(draft.username)}"></tf-input>
      ${secrets ? `<tf-input data-field="password" type="password" label="${escapeAttr(TB('form.password'))}" hint="${escapeAttr(TB('form.password_hint'))}" autocomplete="new-password"></tf-input>` : ''}
    </div>
    <div class="muted" data-role="external-note">${escapeHtml(TB('form.external_note'))}</div>`}`;
}

/**
 * Wires the connection fields. `ctx.versionsAllowed` etc. are not needed: the
 * three versions and three logins are fixed by the config format. `ctx.secretsSet`
 * = names already held (a held password makes the field optional).
 * `ctx.onChange()` runs after every edit. Returns `{ problems(), show() }`.
 */
export function wireConnectionFields(root, draft, ctx = {}) {
  const { onChange = () => {}, secretsSet = [], portFollowsSecurity = false } = ctx;
  const touched = new Set();
  const field = (name) => root.querySelector(`[data-field="${name}"]`);
  const version = q(root, 'version');
  if (version) {
    version.setOptions(MQTT_VERSIONS.map((v) => ({ value: v, label: TB(`form.version_${v}`) })), draft.version);
    version.addEventListener('change', (e) => { draft.version = e.detail.value; onChange(); });
  }
  const minVersion = q(root, 'minVersion');
  if (minVersion) {
    minVersion.setOptions(TLS_MIN_VERSIONS.map((v) => ({ value: v || 'default', label: TB(`form.min_version_opt.${v ? v.replace('.', '_') : 'default'}`) })), draft.minVersion || 'default');
    minVersion.addEventListener('change', (e) => { draft.minVersion = e.detail.value === 'default' ? '' : e.detail.value; onChange(); });
  }
  const compression = q(root, 'compression');
  if (compression) {
    compression.setOptions(COMPRESSIONS.map((v) => ({ value: v, label: TB(`form.compression_opt.${v}`) })), draft.compression);
    compression.addEventListener('change', (e) => { draft.compression = e.detail.value; onChange(); });
  }
  const advancedFields = [...advancedEndpoint(draft).map((a) => a[1]), ...limitKeys(draft.kind).map((a) => a[1])];
  const typedFields = ['host', 'port', 'allow', 'vhost', 'database', 'schema', 'username', 'password', 'pin', 'clientId', ...advancedFields];
  // A hospital system has no login: its certificate or its address says who it is.
  const login = q(root, 'login');
  login?.setOptions(loginModes(draft.kind).map((v) => ({ value: v, label: TB(`form.login_${v}`) })), draft.login);
  login?.addEventListener('change', (e) => { draft.login = e.detail.value; show(); onChange(); });

  const held = () => (typeof secretsSet === 'function' ? secretsSet() : secretsSet);
  const problemsNow = () => connectionProblems(draft, { secretsSet: held() });
  const mark = () => {
    const p = problemsNow();
    for (const name of typedFields) {
      const el = field(name);
      if (!el) continue;
      const code = p[name];
      const key = RANGE_FIELDS.has(name) ? 'range' : name === 'clientId' ? `client_id_${code}` : name === 'host' && listens(draft) ? `own_host_${code}` : name === 'host' && draft.kind !== 'mqtt' && code === 'invalid' ? `host_invalid_${draft.kind}` : `${name}_${code}`;
      // A refusal does not take the range away: the hint's first sentence ("Od 1000 do 120000.") stays under the field.
      const range = key === 'range' ? firstSentence(advancedHint(draft, name)) : '';
      if (code && touched.has(name)) el.setAttribute('error', [TB(`form.err.${key}`), range].filter(Boolean).join(' '));
      else el.removeAttribute('error');
    }
    openAdvancedOnProblem();
  };
  // A problem in a field that sits behind the fold opens the fold, so Next never refuses without showing why.
  const advancedEl = q(root, 'advanced');
  const openAdvancedOnProblem = () => {
    if (!advancedEl || advancedEl.open) return;
    if (root.querySelector('[data-role="advanced"] [error]')) advancedEl.open = true;
  };
  // The fold stays open while a field in it is wrong: Next is held for it, and a closed fold would hide the reason.
  advancedEl?.addEventListener('toggle', () => {
    if (advancedEl.open) return;
    const p = problemsNow();
    if (['clientId', 'pin', ...advancedFields].some((name) => p[name])) advancedEl.open = true;
  });
  if (advancedEl && advancedSet(draft)) advancedEl.open = true;
  // The servers after the first: a row each, drawn again when one is added or removed (typing in a row does not redraw it).
  const hostRows = q(root, 'host-rows');
  const hostAdd = q(root, 'host-add');
  const touchedHosts = new Set();
  const markHosts = () => {
    if (!hostRows) return;
    const problems = extraHostProblems(draft);
    hostRows.querySelectorAll('[data-extra-host]').forEach((el) => {
      const i = Number(el.dataset.extraHost);
      const code = problems[i];
      if (code && touchedHosts.has(i)) el.setAttribute('error', TB(`form.err.extra_host_${code === 'invalid' && draft.kind !== 'mqtt' ? `invalid_${draft.kind}` : code}`));
      else el.removeAttribute('error');
    });
  };
  const drawHosts = () => {
    const hosts = draft.extraHosts || [];
    hostRows.innerHTML = hosts.map((h, i) => `
      <div class="tb-host-row" data-host-row="${i}">
        <tf-input data-extra-host="${i}" label="${escapeAttr(TB('form.extra_host', { n: i + 2 }))}" hint="${escapeAttr(TB('form.extra_host_hint'))}" value="${escapeAttr(h)}" autocomplete="off" spellcheck="false"></tf-input>
        <tf-button variant="ghost" size="sm" data-host-remove="${i}" aria-label="${escapeAttr(TB('form.hosts_remove', { n: i + 2 }))}">${escapeHtml(TB('form.hosts_remove_short'))}</tf-button>
      </div>`).join('');
    hostAdd.toggleAttribute('disabled', 1 + hosts.length >= MAX_HOSTS);
    hostRows.querySelectorAll('[data-extra-host]').forEach((el) => {
      const i = Number(el.dataset.extraHost);
      const read = () => { draft.extraHosts[i] = (el.value ?? '').trim(); touchedHosts.add(i); markHosts(); show(); onChange(); };
      el.addEventListener('input', read);
      el.addEventListener('change', read);
    });
    hostRows.querySelectorAll('[data-host-remove]').forEach((btn) => btn.addEventListener('click', () => {
      draft.extraHosts.splice(Number(btn.dataset.hostRemove), 1);
      touchedHosts.clear();
      drawHosts();
      show();
      onChange();
    }));
    markHosts();
  };
  draft.extraHosts = draft.extraHosts || [];
  hostAdd?.addEventListener('click', () => {
    if (hostAdd.hasAttribute('disabled') || 1 + draft.extraHosts.length >= MAX_HOSTS) return;
    draft.extraHosts.push('');
    drawHosts();
    show();
    hostRows.querySelector(`[data-extra-host="${draft.extraHosts.length - 1}"]`)?.focus?.();
    onChange();
  });
  if (hostRows) drawHosts();

  for (const name of ['serverName', ...typedFields]) {
    const el = field(name);
    if (!el) continue;
    const read = () => {
      const value = el.value ?? '';
      if (name === 'password') draft.secrets.password = value;
      else draft[name] = name === 'host' ? value.trim() : value;
      touched.add(name);
      mark();
      show();
      onChange();
    };
    el.addEventListener('input', read);
    el.addEventListener('change', read);
  }

  const security = q(root, 'security');
  security.addEventListener('change', (e) => {
    draft.security = e.detail.value;
    // A new bridge's port follows the choice while nobody has typed one: the encrypted default (8883, 5671) or the plain one (1883, 5672).
    if (portFollowsSecurity && !touched.has('port')) {
      const next = portAfterSecurity(draft.kind, draft.security, draft.port);
      if (next) { draft.port = next; const portEl = field('port'); if (portEl) portEl.value = next; }
    }
    if (draft.security !== 'mutual' && draft.login === 'external') { draft.login = 'plain'; login.value = 'plain'; }
    show();
    onChange();
  });
  const plainOk = q(root, 'plain-ok');
  if (plainOk && draft.confirmPlain) plainOk.setAttribute('checked', '');
  // A PostgreSQL journal connects without TLS only with the administrator's leave (TB-08 #22): the leave is the
  // confirmation, so there is no second box to tick, and taking it back moves the connection to TLS.
  const allowPlain = q(root, 'allow-plain');
  if (allowPlain) {
    draft.confirmPlain = draft.allowPlain;
    if (draft.allowPlain) allowPlain.setAttribute('checked', '');
    allowPlain.addEventListener('change', (e) => {
      draft.allowPlain = draft.confirmPlain = Boolean(e.detail?.checked ?? e.target.checked);
      if (!draft.allowPlain && draft.security === 'off') { draft.security = 'server'; security.value = 'server'; }
      show();
      onChange();
    });
  }
  const passwordEl = field('password');
  if (passwordEl && draft.secrets.password) passwordEl.value = draft.secrets.password;
  for (const [role, name] of [['ca', draft.caName], ['cert', draft.certName]]) {
    const label = q(root, `${role}-name`);
    if (label && name) label.textContent = TB('form.file_loaded', { name });
  }
  plainOk?.addEventListener('change', (e) => { draft.confirmPlain = Boolean(e.detail?.checked ?? e.target.checked); onChange(); });

  const fileHandler = (role, apply, check, nameKey) => {
    const input = q(root, role);
    if (!input) return;
    input.addEventListener('change', async (e) => {
      const file = e.detail?.files?.[0];
      const label = q(root, `${role}-name`);
      if (!file) return;
      let text = '';
      try { text = await readFile(file); } catch { text = ''; }
      const problem = check(text);
      if (problem) {
        label.textContent = TB(`form.file_${problem}`);
        label.classList.add('tb-warn-text');
        apply('', '');
      } else {
        label.textContent = TB(nameKey, { name: file.name });
        label.classList.remove('tb-warn-text');
        apply(text, file.name);
      }
      onChange();
    });
  };
  fileHandler('ca', (t, n) => { draft.caPem = t; draft.caName = n; }, (t) => (t ? certFileProblem(t) : 'empty'), 'form.file_loaded');
  fileHandler('cert', (t, n) => { draft.certPem = t; draft.certName = n; }, certFileProblem, 'form.file_loaded');
  fileHandler('key', (t) => { draft.secrets.clientKeyPem = t; }, keyFileProblem, 'form.file_loaded_key');

  function show() {
    q(root, 'plain-warning').hidden = draft.security !== 'off';
    const offCard = allowPlain && security.querySelector('tf-choice-card[value="off"]');
    if (offCard) {
      offCard.toggleAttribute('disabled', !draft.allowPlain);
      offCard.setAttribute('pill', TC(draft.allowPlain ? 'encryption.pill_allowed' : 'encryption.pill_disabled'));
      offCard.setAttribute('pill-tone', draft.allowPlain ? 'warn' : 'neutral');
      offCard.setAttribute('description', TC(draft.allowPlain ? 'encryption.off_allowed' : 'encryption.off_disabled'));
    }
    q(root, 'tls-files').hidden = draft.security === 'off';
    q(root, 'mutual-files').hidden = !hasOwnCertificate(draft);
    if (listens(draft)) {
      const mutual = draft.security === 'mutual';
      // What checks the certificates of the others is asked for only when they have to show one.
      const ca = q(root, 'ca-row');
      if (ca) ca.hidden = !mutual;
      field('allow').setAttribute('hint', TB(mutual ? 'mllp.allow_hint_mutual' : 'mllp.allow_hint'));
    }
    // A journal logs in as a database role, so a certificate login names it too.
    if (login) q(root, 'plain-login').hidden = !loginHasPassword(draft.login) && draft.kind !== 'message_log';
    const password = field('password');
    if (password) password.hidden = !loginHasPassword(draft.login);
    // What a Kafka login is, said under the choice (a plain login without encryption sends the password as it is).
    if (draft.kind === 'kafka') {
      const desc = TB(draft.login === 'plain' ? 'form.login_plain_kafka_desc' : `form.login_${draft.login}_desc`);
      if (login.getAttribute('hint') !== desc) login.setAttribute('hint', desc);
    }
    if (login) q(root, 'external-note').hidden = draft.login !== 'external' || draft.kind === 'message_log';
    // Without TLS there is nothing to pin: the field goes and its value is not sent.
    const pin = field('pin');
    if (pin) pin.hidden = draft.security === 'off';
    const serverName = field('serverName');
    if (serverName) serverName.hidden = draft.security === 'off';
    if (minVersion) minVersion.hidden = draft.security === 'off';
    // A password the server already holds stays when the field is left empty (until the address changes and clears it).
    const pw = field('password');
    if (pw) pw.setAttribute('hint', TB(held().includes('password') ? 'form.password_kept' : 'form.password_hint'));
    const ext = login?.querySelector?.('[data-v="external"]');
    if (ext) ext.hidden = draft.security !== 'mutual';
  }
  show();
  return { problems: problemsNow, show, touch: () => { for (const n of typedFields) touched.add(n); (draft.extraHosts || []).forEach((_, i) => touchedHosts.add(i)); mark(); markHosts(); } };
}


// ---------------------------------------------------------------------------
// Route
// ---------------------------------------------------------------------------

/**
 * The route fields. `topics` = the topics a route can name (user topics of the
 * instance); `directions` = the choosable directions (a stored route keeps its
 * own: its direction is not changed in place).
 */
export function routeFieldsHtml(draft, { directions = ['out', 'in', 'both'], switchable = false } = {}) {
  const dirIcon = { out: 'arrow-up', in: 'download', both: 'refresh' };
  const radio = (role, value, items, keyPrefix) => `
    <tf-radio-group cards data-role="${role}" name="tb-br-${role}" value="${escapeAttr(value)}" aria-label="${escapeAttr(TB(`${keyPrefix}.label`))}">
      ${items.map((v) => `<tf-radio card value="${v}"><div><div class="tb-rc-name">${escapeHtml(TB(`${keyPrefix}.${v}`))}</div><div class="tb-rc-sub">${escapeHtml(TB(`${keyPrefix}.${v}_desc`))}</div></div></tf-radio>`).join('')}
    </tf-radio-group>`;
  // A stored route keeps its direction: only the half of the form that its direction uses is drawn.
  const hasOut = directions.some((d) => d !== 'in');
  const hasIn = directions.some((d) => d !== 'out');
  const amqp = draft.kind === 'amqp';
  const kafka = draft.kind === 'kafka';
  const lock = (text) => `<div class="tb-vr-lock">${sprite('lock')}<span>${escapeHtml(text)}</span></div>`;
  const outPart = kafka ? `
      <tf-input data-field="place" label="${escapeAttr(TB('route.kafka_topic'))}" placeholder="finanse.faktury" hint="${escapeAttr(TB('route.kafka_topic_hint'))}" value="${escapeAttr(draft.place)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-select data-role="partitioner" label="${escapeAttr(TB('route.partitioner'))}"></tf-select>
      <tf-input data-field="partition" label="${escapeAttr(TB('route.partition'))}" inputmode="numeric" value="${escapeAttr(draft.partition)}"></tf-input>
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_out_title'))}</div>
      ${lock(TB('route.confirm_out_kafka'))}` : amqp ? `
      <tf-input data-field="exchange" label="${escapeAttr(TB('route.exchange'))}" hint="${escapeAttr(TB('route.exchange_hint'))}" value="${escapeAttr(draft.exchange)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-input data-field="routingKey" label="${escapeAttr(TB('route.routing_key'))}" hint="${escapeAttr(TB('route.routing_key_hint'))}" value="${escapeAttr(draft.routingKey)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-checkbox data-role="mandatory" label="${escapeAttr(TB('route.mandatory'))}" description="${escapeAttr(TB('route.mandatory_desc'))}" ${draft.mandatory ? 'checked' : ''}></tf-checkbox>` : `
      <tf-input data-field="place" label="${escapeAttr(TB('route.place'))}" placeholder="szpital/wyniki" hint="${escapeAttr(TB('route.place_hint'))}" value="${escapeAttr(draft.place)}" spellcheck="false"></tf-input>
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_out_title'))}</div>
      ${radio('confirmOut', draft.confirmOut, CONFIRM_OUT, 'route.out')}
      <tf-select data-role="retain" label="${escapeAttr(TB('route.retain'))}" hint="${escapeAttr(TB('route.retain_hint'))}"></tf-select>`;
  const keyPart = `
      <tf-select data-role="keyMode" label="${escapeAttr(TB('route.key'))}" hint="${escapeAttr(TB(amqp ? 'route.key_hint_amqp' : kafka ? 'route.key_hint_kafka' : 'route.key_hint_mqtt'))}"></tf-select>
      <tf-input data-field="keyExpr" data-role="key-expr" label="${escapeAttr(TB('route.key_expr'))}" placeholder="payload.patient" hint="${escapeAttr(TB('route.key_expr_hint'))}" value="${escapeAttr(draft.keyExpr)}" autocomplete="off" spellcheck="false"></tf-input>`;
  const inPart = kafka ? `
      <tf-input data-field="filters" label="${escapeAttr(TB('route.kafka_topics'))}" placeholder="rejestracja.wizyty" hint="${escapeAttr(TB('route.kafka_topics_hint'))}" value="${escapeAttr(draft.filters)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-select data-role="start" label="${escapeAttr(TB('route.start'))}" hint="${escapeAttr(TB('route.start_hint'))}"></tf-select>
      <tf-input data-field="startAt" label="${escapeAttr(TB('route.start_at'))}" placeholder="2026-11-29 14:19" hint="${escapeAttr(TB('route.start_at_hint', { zone: timeZoneName() }))}" value="${escapeAttr(draft.startAt)}" autocomplete="off" spellcheck="false"></tf-input>
      ${keyPart}
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_in_title'))}</div>
      ${lock(TB('route.confirm_in_kafka'))}
      <div class="wizard-section-sub">${escapeHtml(TB('route.reject_title'))}</div>
      ${radio('onReject', draft.onReject, REJECT_MODES, 'route.reject')}` : amqp ? `
      <tf-input data-field="queue" label="${escapeAttr(TB('route.queue'))}" hint="${escapeAttr(TB('route.queue_hint'))}" value="${escapeAttr(draft.queue)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-checkbox data-role="createQueue" label="${escapeAttr(TB('route.create_queue'))}" description="${escapeAttr(TB('route.create_queue_desc'))}" ${draft.createQueue ? 'checked' : ''}></tf-checkbox>
      <tf-select data-role="queueType" label="${escapeAttr(TB('route.queue_type'))}" hint="${escapeAttr(TB('route.queue_type_hint'))}"></tf-select>
      <tf-input data-field="prefetch" label="${escapeAttr(TB('route.prefetch'))}" hint="${escapeAttr(TB('route.prefetch_hint'))}" inputmode="numeric" value="${escapeAttr(draft.prefetch)}"></tf-input>
      ${keyPart}
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_in_title'))}</div>
      <div class="muted">${escapeHtml(TB('route.in.stored_desc'))}</div>
      <div class="wizard-section-sub">${escapeHtml(TB('route.reject_title'))}</div>
      ${radio('onReject', draft.onReject, REJECT_MODES, 'route.reject')}` : `
      <tf-textarea data-field="filters" label="${escapeAttr(TB('route.filters'))}" rows="3" hint="${escapeAttr(TB('route.filters_hint'))}" spellcheck="false" value="${escapeAttr(draft.filters)}"></tf-textarea>
      ${keyPart}
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_in_title'))}</div>
      ${radio('confirmIn', draft.confirmIn, CONFIRM_IN, 'route.in')}
      <tf-select data-role="retained" label="${escapeAttr(TB('route.retained'))}" hint="${escapeAttr(TB('route.retained_hint'))}"></tf-select>
      <div class="wizard-section-sub">${escapeHtml(TB('route.reject_title'))}</div>
      ${radio('onReject', draft.onReject, REJECT_MODES, 'route.reject')}`;
  return `
    <tf-choice-group data-role="direction" value="${escapeAttr(draft.direction)}" columns="${directions.length}" aria-label="${escapeAttr(TB('route.direction'))}">
      ${directions.map((d) => `<tf-choice-card value="${d}" icon="${dirIcon[d]}" heading="${escapeAttr(TB(`route.dir_${d}`))}" description="${escapeAttr(TB(`route.dir_${d}_desc`))}"></tf-choice-card>`).join('')}
    </tf-choice-group>
    <div data-role="loop-alert" hidden><tf-alert tone="warning" title="${escapeAttr(TB('route.loop_title'))}" message="${escapeAttr(TB(kafka ? 'route.loop_text_kafka' : 'route.loop_text'))}"></tf-alert></div>
    <tf-select data-role="topic" label="${escapeAttr(TB('route.topic'))}" hint="${escapeAttr(TB('route.topic_hint'))}" searchable></tf-select>
    <div data-role="topic-env" hidden></div>
    ${hasOut ? `<div data-role="out-part" class="stack">${outPart}
    </div>` : ''}
    ${hasIn ? `<div data-role="in-part" class="stack">${inPart}
    </div>` : ''}
    <tf-select data-role="headers" label="${escapeAttr(TB('route.headers'))}" hint="${escapeAttr(TB('route.headers_hint'))}"></tf-select>
    <tf-textarea data-field="headerList" data-role="header-list" label="${escapeAttr(TB('route.header_list'))}" rows="2" hint="${escapeAttr(TB('route.header_list_hint'))}" value="${escapeAttr(draft.headerList)}"></tf-textarea>
    <tf-disclosure data-role="route-advanced" label="${escapeAttr(TB('route.advanced'))}" ${routeAdvancedSet(draft, hasOut) ? 'open' : ''}>
      ${hasOut ? `<div data-role="out-advanced" class="stack">
        <tf-input data-field="destination" label="${escapeAttr(TB('route.destination'))}" placeholder="'results/' + payload.ward" hint="${escapeAttr(TB(`route.destination_hint_${draft.kind}`))}" value="${escapeAttr(draft.destination)}" autocomplete="off" spellcheck="false"></tf-input>
        <tf-textarea data-field="extraHeaders" label="${escapeAttr(TB('route.extra_headers'))}" rows="2" placeholder="source = 'tentaflow'" hint="${escapeAttr(TB(`route.extra_headers_hint_${draft.kind}`))}" spellcheck="false" value="${escapeAttr(draft.extraHeaders)}"></tf-textarea>
        <tf-checkbox data-role="include-provenance" label="${escapeAttr(TB('route.include_provenance'))}" description="${escapeAttr(TB('route.include_provenance_hint'))}" ${draft.includeProvenance ? 'checked' : ''}></tf-checkbox>
      </div>` : ''}
      ${kafka && hasIn ? `<tf-input data-field="maxPartitions" data-role="max-partitions" label="${escapeAttr(TB('route.max_partitions'))}" hint="${escapeAttr(TB('route.max_partitions_hint'))}" placeholder="64" inputmode="numeric" value="${escapeAttr(draft.maxPartitions)}"></tf-input>` : ''}
      <div class="form-grid-2">
        <tf-select data-role="contentType" label="${escapeAttr(TB('route.content_type'))}" ${hasOut ? '' : 'hidden'}></tf-select>
        <tf-input data-field="contentFixed" data-role="content-fixed" label="${escapeAttr(TB('route.content_fixed'))}" placeholder="application/json" value="${escapeAttr(draft.contentFixed)}"></tf-input>
        <tf-input data-field="hopsMax" label="${escapeAttr(TB('route.hops_max'))}" hint="${escapeAttr(TB('route.hops_max_hint'))}" inputmode="numeric" value="${escapeAttr(draft.hopsMax)}"></tf-input>
      </div>
      <tf-checkbox data-role="allow-echo" label="${escapeAttr(TB('route.allow_echo'))}" description="${escapeAttr(TB('route.allow_echo_hint'))}" ${draft.allowEcho ? 'checked' : ''}></tf-checkbox>
    </tf-disclosure>
    ${switchable ? `<tf-checkbox data-role="enabled" label="${escapeAttr(TB('route.enabled'))}" description="${escapeAttr(TB('route.enabled_desc'))}" ${draft.enabled !== false ? 'checked' : ''}></tf-checkbox>` : ''}`;
}

/**
 * Wires the route fields. `ctx`: `topics` (names), `version` (the connection's
 * MQTT version, for the loop warning), `onChange`, `lockDirection`,
 * `topicEnvironment(name)` and `environment()` (the environment the bridge runs
 * in): a topic of another environment is said at the choice, not hidden.
 * Returns `{ problems(), show() }`.
 */
export function wireRouteFields(root, draft, ctx = {}) {
  const { onChange = () => {}, topics = [], queues = [], version = () => 'auto', lockDirection = false, topicEnvironment = null, environment = () => '' } = ctx;
  const fieldNames = routeFieldNames(draft.kind).filter((name) => name !== 'topic');
  // What "Dodaj trasę" marks when it is pressed too early: the place of the route.
  const firstFields = draft.kind === 'amqp' ? ['exchange', 'routingKey', 'queue', 'prefetch'] : ['place', 'filters'];
  const field = (name) => root.querySelector(`[data-field="${name}"]`);
  const touched = new Set();
  const topicSel = q(root, 'topic');
  topicSel.setOptions(topics.map((t) => ({ value: t, label: t })), draft.topic);
  topicSel.addEventListener('change', (e) => { draft.topic = e.detail.value; touched.add('topic'); mark(); show(); onChange(); });

  const select = (role, key, values, prefix, mapTo = (v) => v) => {
    const el = q(root, role);
    if (!el) return;
    el.setOptions(values.map((v) => ({ value: v, label: TB(`${prefix}.${v}`) })), draft[key]);
    el.addEventListener('change', (e) => { draft[key] = mapTo(e.detail.value); show(); onChange(); });
  };
  select('retain', 'retain', RETAIN_MODES, 'route.retain_opt');
  select('retained', 'retained', RETAINED_MODES, 'route.retained_opt');
  select('headers', 'headers', HEADER_MODES, 'route.headers_opt');
  select('contentType', 'contentType', ['topic', 'fixed'], 'route.content_opt');
  select('queueType', 'queueType', QUEUE_TYPES, 'route.queue_type_opt');
  select('partitioner', 'partitioner', PARTITIONERS, 'route.partitioner_opt');
  select('start', 'start', KAFKA_START, 'route.start_opt');
  const keyMode = q(root, 'keyMode');
  if (keyMode) {
    // `record` reads as the message id for AMQP, as "no key" for MQTT, whose messages carry none, and for Kafka as the key of the
    // Kafka record (inbound) or the key of the TentaBus message (outbound).
    const recordWord = () => (draft.kind === 'kafka' ? (draft.direction === 'out' ? 'record_out_kafka' : 'record_key_kafka') : `record_${draft.kind}`);
    const fillKeyModes = () => keyMode.setOptions(keyModes(draft.kind).map((v) => ({ value: v, label: TB(`route.key_opt.${v === 'record' ? recordWord() : v}`) })), draft.keyMode);
    fillKeyModes();
    if (draft.kind === 'kafka') keyMode.addEventListener('keymodes-refresh', fillKeyModes);
    keyMode.addEventListener('change', (e) => { draft.keyMode = e.detail.value; show(); mark(); onChange(); });
  }

  for (const role of ['confirmOut', 'confirmIn', 'onReject']) {
    q(root, role)?.addEventListener('change', (e) => { draft[role] = e.detail.value; onChange(); });
  }
  const direction = q(root, 'direction');
  if (lockDirection) direction.setAttribute('disabled', '');
  direction.addEventListener('change', (e) => { draft.direction = e.detail.value; keyMode?.dispatchEvent(new CustomEvent('keymodes-refresh')); show(); mark(); onChange(); });

  for (const name of fieldNames) {
    const el = field(name);
    if (!el) continue;
    const read = () => { draft[name] = el.value ?? ''; touched.add(name); mark(); show(); onChange(); };
    el.addEventListener('input', read);
    el.addEventListener('change', read);
  }
  q(root, 'include-provenance')?.addEventListener('change', (e) => { draft.includeProvenance = Boolean(e.detail?.checked ?? e.target.checked); onChange(); });
  q(root, 'allow-echo').addEventListener('change', (e) => { draft.allowEcho = Boolean(e.detail?.checked ?? e.target.checked); show(); onChange(); });
  q(root, 'enabled')?.addEventListener('change', (e) => { draft.enabled = Boolean(e.detail?.checked ?? e.target.checked); onChange(); });
  for (const [role, key] of [['mandatory', 'mandatory'], ['createQueue', 'createQueue']]) {
    q(root, role)?.addEventListener('change', (e) => { draft[key] = Boolean(e.detail?.checked ?? e.target.checked); show(); mark(); onChange(); });
  }

  const problemsNow = () => routeProblems(draft, { topics, queues: typeof queues === 'function' ? queues() : queues });
  function mark() {
    const p = problemsNow();
    const apply = (el, name) => {
      if (p[name] && touched.has(name)) el.setAttribute('error', TB(`route.err.${routeErrorKey(name, p[name], draft.kind)}`));
      else el.removeAttribute('error');
    };
    apply(topicSel, 'topic');
    for (const name of fieldNames) if (field(name)) apply(field(name), name);
    // A problem in a field behind the fold opens the fold, so the route is never refused without showing why.
    const fold = q(root, 'route-advanced');
    if (fold && !fold.open && fold.querySelector('[error]')) fold.open = true;
  }
  function show() {
    const outPart = q(root, 'out-part');
    const inPart = q(root, 'in-part');
    if (outPart) outPart.hidden = draft.direction === 'in';
    if (inPart) inPart.hidden = draft.direction === 'out';
    const keyExpr = field('keyExpr');
    if (keyExpr) keyExpr.hidden = draft.keyMode !== 'cel';
    const queueType = q(root, 'queueType');
    if (queueType) queueType.hidden = !draft.createQueue;
    // Kafka: the partition number only for "zawsze ta sama partycja", the date only for "od wybranej daty", and the limit of partitions belongs to an in route.
    const partition = field('partition');
    if (partition) partition.hidden = draft.partitioner !== 'fixed';
    // The sentence about keys is true of "według klucza" only; the other two choices say what they do in their own label.
    const partitioner = q(root, 'partitioner');
    if (partitioner) {
      const hint = draft.partitioner === 'key' ? TB('route.partitioner_hint') : '';
      if ((partitioner.getAttribute('hint') || '') !== hint) { if (hint) partitioner.setAttribute('hint', hint); else partitioner.removeAttribute('hint'); }
    }
    const startAt = field('startAt');
    if (startAt) startAt.hidden = draft.start !== 'timestamp';
    const maxPartitions = q(root, 'max-partitions');
    if (maxPartitions) maxPartitions.hidden = draft.direction === 'out';
    q(root, 'header-list').hidden = draft.headers !== 'list';
    // The content type is set on what leaves for the other system: an in route has none to set.
    q(root, 'contentType').hidden = draft.direction === 'in';
    q(root, 'content-fixed').hidden = draft.direction === 'in' || draft.contentType !== 'fixed';
    const outAdvanced = q(root, 'out-advanced');
    if (outAdvanced) outAdvanced.hidden = draft.direction === 'in';
    q(root, 'loop-alert').hidden = !draftLoop(draft, version());
    paintTopicEnvironmentAlert(q(root, 'topic-env'), draft.topic, topicEnvironment, environment());
  }
  show();
  return { problems: problemsNow, show, touch: () => { for (const n of ['topic', ...firstFields]) touched.add(n); mark(); } };
}

/** Says under the choice of a topic that it belongs to another environment than the bridge runs in, so its route would not start. */
export function paintTopicEnvironmentAlert(el, topic, topicEnvironment, environment) {
  const clash = topicEnvironmentClash(topic, topicEnvironment, environment);
  const html = clash ? `<tf-alert tone="warning" title="${escapeAttr(TB('route.env_clash_title'))}" message="${escapeAttr(TB('route.env_clash_text', { name: topic, topic: envWord(clash.topic), bridge: envWord(clash.bridge), state: stateLabel('environment_mismatch') }))}"></tf-alert>` : '';
  if (el.__html !== html) { el.__html = html; el.innerHTML = html; }
  el.hidden = !clash;
}

/**
 * Names the cells of the card tables (`table.tb-table--cards`) after their column headers, so that on a phone, where
 * a row becomes a card, every value says what it is. Idempotent: run it after each paint.
 */
export function labelCells(host) {
  if (!host?.querySelectorAll) return;
  for (const table of host.querySelectorAll('table.tb-table--cards')) {
    const heads = [...table.querySelectorAll('thead th')].map((th) => th.textContent.trim());
    for (const row of table.querySelectorAll('tbody tr')) {
      [...row.children].forEach((cell, i) => { if (heads[i] && cell.getAttribute('data-label') !== heads[i]) cell.setAttribute('data-label', heads[i]); });
    }
  }
}
