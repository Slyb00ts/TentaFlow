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
import { TB, kindLabel, MQTT_VERSIONS, SECURITY_MODES, LOGIN_MODES, CONFIRM_OUT, CONFIRM_IN, RETAIN_MODES, RETAINED_MODES, HEADER_MODES, REJECT_MODES, connectionProblems, routeProblems, draftLoop, keyFileProblem, certFileProblem, ADVANCED_ENDPOINT, LIMIT_KEYS } from '/js/modules/tentabus/bridge-model.js';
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
const RANGE_FIELDS = new Set([...ADVANCED_ENDPOINT.map((a) => a[1]), ...LIMIT_KEYS.map((a) => a[1])]);
const q = (root, role) => root.querySelector(`[data-role="${role}"]`);

const readFile = (file) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => resolve(String(reader.result || ''));
  reader.onerror = () => reject(reader.error);
  reader.readAsText(file);
});

/** The kinds with a card: the ones the nodes can run are choosable, the rest are shown as "wkrótce". */
export function kindCardsHtml(draftKind, availableKinds) {
  const cards = [['mqtt', 'network'], ['kafka', 'broadcast'], ['amqp', 'share']].map(([kind, icon]) => {
    const on = (availableKinds || []).includes(kind);
    return `<tf-choice-card value="${kind}" icon="${icon}" heading="${escapeAttr(kindLabel(kind))}" description="${escapeAttr(TB(`kind.${kind}_blurb`))}" ${on ? '' : `disabled pill="${escapeAttr(TB('kind.soon'))}"`}></tf-choice-card>`;
  }).join('');
  return `<tf-choice-group data-role="kind" value="${escapeAttr(draftKind)}" columns="3" aria-label="${escapeAttr(TB('kind.label'))}">${cards}</tf-choice-group>`;
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/**
 * The connection fields. `opts`: `secretsSet` (names the server holds), `secrets`
 * (`false`: leave the secret rows out, a change window has its own), `files`
 * (`false`: leave the certificate files out).
 */
export function connectionFieldsHtml(draft, opts = {}) {
  const { secrets = true, files = true } = opts;
  const choice = (role, value, items, labelKey) => `
    <tf-choice-group data-role="${role}" value="${escapeAttr(value)}" columns="${items.length}" aria-label="${escapeAttr(TB(labelKey))}">
      ${items.map(([v, icon]) => `<tf-choice-card value="${v}" icon="${icon}" heading="${escapeAttr(TB(`form.${role}_${v}`))}" description="${escapeAttr(TB(`form.${role}_${v}_desc`))}"></tf-choice-card>`).join('')}
    </tf-choice-group>`;
  const advanced = `
    <tf-disclosure data-role="advanced" label="${escapeAttr(TB('form.advanced'))}">
      <div class="form-grid-2">
        ${ADVANCED_ENDPOINT.map(([, field, , , dflt]) => `<tf-input data-field="${field}" label="${escapeAttr(TB(`form.adv.${field}`))}" hint="${escapeAttr(TB(`form.adv.${field}_hint`))}" placeholder="${dflt}" inputmode="numeric" value="${escapeAttr(draft[field])}"></tf-input>`).join('')}
        ${LIMIT_KEYS.map(([, field, dflt]) => `<tf-input data-field="${field}" label="${escapeAttr(TB(`form.adv.${field}`))}" hint="${escapeAttr(TB(`form.adv.${field}_hint`))}" placeholder="${dflt}" inputmode="numeric" value="${escapeAttr(draft[field])}"></tf-input>`).join('')}
        <tf-input data-field="serverName" label="${escapeAttr(TB('form.server_name'))}" hint="${escapeAttr(TB('form.server_name_hint'))}" value="${escapeAttr(draft.serverName)}"></tf-input>
        <tf-input data-field="pin" label="${escapeAttr(TB('form.pin'))}" hint="${escapeAttr(TB('form.pin_hint'))}" value="${escapeAttr(draft.pin)}"></tf-input>
      </div>
    </tf-disclosure>`;
  const fileRow = (role, labelKey, hintKey, accept) => `
    <div data-role="${role}-row">
      <tf-file-input data-role="${role}" accept="${accept}" label="${escapeAttr(TB(labelKey))}"></tf-file-input>
      <div class="tb-vr-hint" data-role="${role}-name">${escapeHtml(TB(hintKey))}</div>
    </div>`;
  return `
    <div class="form-grid-2">
      <tf-input data-field="host" label="${escapeAttr(TB('form.host'))}" placeholder="mqtt.szpital.local" hint="${escapeAttr(TB('form.host_hint'))}" value="${escapeAttr(draft.host)}" autocomplete="off" spellcheck="false"></tf-input>
      <tf-input data-field="port" label="${escapeAttr(TB('form.port'))}" inputmode="numeric" value="${escapeAttr(draft.port)}"></tf-input>
    </div>
    <tf-select data-role="version" label="${escapeAttr(TB('form.version'))}" hint="${escapeAttr(TB('form.version_hint'))}"></tf-select>
    <div class="wizard-section-sub">${escapeHtml(TB('form.security'))}</div>
    ${choice('security', draft.security, [['off', 'unlock'], ['server', 'lock'], ['mutual', 'key']], 'form.security')}
    <div data-role="plain-warning"><tf-alert tone="warning" title="${escapeAttr(TB('form.plain_title'))}" message="${escapeAttr(TB('form.plain_text'))}"></tf-alert>
      <tf-checkbox data-role="plain-ok" label="${escapeAttr(TB('form.plain_confirm'))}"></tf-checkbox></div>
    <div data-role="tls-files" class="stack">
      ${files ? fileRow('ca', 'form.ca', 'form.ca_hint', '.pem,.crt,.cer') : ''}
      <div data-role="mutual-files" class="stack">
        ${files ? fileRow('cert', 'form.cert', 'form.cert_hint', '.pem,.crt,.cer') : ''}
        ${files && secrets ? fileRow('key', 'form.key', 'form.key_hint', '.pem,.key') : ''}
        <div class="muted" data-role="key-format">${escapeHtml(TB('form.key_format'))}</div>
      </div>
    </div>
    ${advanced}
    <div class="wizard-section-sub">${escapeHtml(TB('form.login'))}</div>
    <tf-select data-role="login" aria-label="${escapeAttr(TB('form.login'))}"></tf-select>
    <div data-role="plain-login" class="form-grid-2">
      <tf-input data-field="username" label="${escapeAttr(TB('form.username'))}" autocomplete="off" value="${escapeAttr(draft.username)}"></tf-input>
      ${secrets ? `<tf-input data-field="password" type="password" label="${escapeAttr(TB('form.password'))}" hint="${escapeAttr(TB('form.password_hint'))}" autocomplete="new-password"></tf-input>` : ''}
    </div>
    <div class="muted" data-role="external-note">${escapeHtml(TB('form.external_note'))}</div>`;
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
  version.setOptions(MQTT_VERSIONS.map((v) => ({ value: v, label: TB(`form.version_${v}`) })), draft.version);
  version.addEventListener('change', (e) => { draft.version = e.detail.value; onChange(); });
  const login = q(root, 'login');
  login.setOptions(LOGIN_MODES.map((v) => ({ value: v, label: TB(`form.login_${v}`) })), draft.login);
  login.addEventListener('change', (e) => { draft.login = e.detail.value; show(); onChange(); });

  const held = () => (typeof secretsSet === 'function' ? secretsSet() : secretsSet);
  const problemsNow = () => connectionProblems(draft, { secretsSet: held() });
  const mark = () => {
    const p = problemsNow();
    for (const name of ['host', 'port', 'username', 'password', 'pin', ...ADVANCED_ENDPOINT.map((a) => a[1]), ...LIMIT_KEYS.map((a) => a[1])]) {
      const el = field(name);
      if (!el) continue;
      const code = p[name];
      if (code && touched.has(name)) el.setAttribute('error', TB(RANGE_FIELDS.has(name) ? 'form.err.range' : `form.err.${name}_${code}`));
      else el.removeAttribute('error');
    }
  };
  for (const name of ['host', 'port', 'username', 'password', 'serverName', 'pin', ...ADVANCED_ENDPOINT.map((a) => a[1]), ...LIMIT_KEYS.map((a) => a[1])]) {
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
    // A new bridge's port follows the choice while nobody has typed one: 8883 is the encrypted default, 1883 the plain one.
    if (portFollowsSecurity && !touched.has('port')) {
      const next = draft.security === 'off' ? (draft.port === '8883' ? '1883' : null) : (draft.port === '1883' ? '8883' : null);
      if (next) { draft.port = next; const portEl = field('port'); if (portEl) portEl.value = next; }
    }
    if (draft.security !== 'mutual' && draft.login === 'external') { draft.login = 'plain'; login.value = 'plain'; }
    show();
    onChange();
  });
  const plainOk = q(root, 'plain-ok');
  if (draft.confirmPlain) plainOk.setAttribute('checked', '');
  const passwordEl = field('password');
  if (passwordEl && draft.secrets.password) passwordEl.value = draft.secrets.password;
  for (const [role, name] of [['ca', draft.caName], ['cert', draft.certName]]) {
    const label = q(root, `${role}-name`);
    if (label && name) label.textContent = TB('form.file_loaded', { name });
  }
  plainOk.addEventListener('change', (e) => { draft.confirmPlain = Boolean(e.detail?.checked ?? e.target.checked); onChange(); });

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
    q(root, 'tls-files').hidden = draft.security === 'off';
    q(root, 'mutual-files').hidden = draft.security !== 'mutual';
    q(root, 'plain-login').hidden = draft.login !== 'plain';
    q(root, 'external-note').hidden = draft.login !== 'external';
    // Without TLS there is nothing to pin: the field goes and its value is not sent.
    const pin = field('pin');
    if (pin) pin.hidden = draft.security === 'off';
    const serverName = field('serverName');
    if (serverName) serverName.hidden = draft.security === 'off';
    // A password the server already holds stays when the field is left empty (until the address changes and clears it).
    const pw = field('password');
    if (pw) pw.setAttribute('hint', TB(held().includes('password') ? 'form.password_kept' : 'form.password_hint'));
    const ext = login.querySelector?.('[data-v="external"]');
    if (ext) ext.hidden = draft.security !== 'mutual';
  }
  show();
  return { problems: problemsNow, show, touch: () => { for (const n of ['host', 'port', 'username', 'password']) touched.add(n); mark(); } };
}


// ---------------------------------------------------------------------------
// Route
// ---------------------------------------------------------------------------

/**
 * The route fields. `topics` = the topics a route can name (user topics of the
 * instance); `directions` = the choosable directions (a stored route keeps its
 * own: its direction is not changed in place).
 */
export function routeFieldsHtml(draft, { directions = ['out', 'in', 'both'] } = {}) {
  const dirIcon = { out: 'arrow-up', in: 'download', both: 'refresh' };
  const radio = (role, value, items, keyPrefix) => `
    <tf-radio-group cards data-role="${role}" name="tb-br-${role}" value="${escapeAttr(value)}" aria-label="${escapeAttr(TB(`${keyPrefix}.label`))}">
      ${items.map((v) => `<tf-radio card value="${v}"><div><div class="tb-rc-name">${escapeHtml(TB(`${keyPrefix}.${v}`))}</div><div class="tb-rc-sub">${escapeHtml(TB(`${keyPrefix}.${v}_desc`))}</div></div></tf-radio>`).join('')}
    </tf-radio-group>`;
  // A stored route keeps its direction: only the half of the form that its direction uses is drawn.
  const hasOut = directions.some((d) => d !== 'in');
  const hasIn = directions.some((d) => d !== 'out');
  return `
    <tf-choice-group data-role="direction" value="${escapeAttr(draft.direction)}" columns="${directions.length}" aria-label="${escapeAttr(TB('route.direction'))}">
      ${directions.map((d) => `<tf-choice-card value="${d}" icon="${dirIcon[d]}" heading="${escapeAttr(TB(`route.dir_${d}`))}" description="${escapeAttr(TB(`route.dir_${d}_desc`))}"></tf-choice-card>`).join('')}
    </tf-choice-group>
    <div data-role="loop-alert" hidden><tf-alert tone="warning" title="${escapeAttr(TB('route.loop_title'))}" message="${escapeAttr(TB('route.loop_text'))}"></tf-alert></div>
    <tf-select data-role="topic" label="${escapeAttr(TB('route.topic'))}" hint="${escapeAttr(TB('route.topic_hint'))}" searchable></tf-select>
    ${hasOut ? `<div data-role="out-part" class="stack">
      <tf-input data-field="place" label="${escapeAttr(TB('route.place'))}" placeholder="szpital/wyniki" hint="${escapeAttr(TB('route.place_hint'))}" value="${escapeAttr(draft.place)}" spellcheck="false"></tf-input>
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_out_title'))}</div>
      ${radio('confirmOut', draft.confirmOut, CONFIRM_OUT, 'route.out')}
      <tf-select data-role="retain" label="${escapeAttr(TB('route.retain'))}" hint="${escapeAttr(TB('route.retain_hint'))}"></tf-select>
    </div>` : ''}
    ${hasIn ? `<div data-role="in-part" class="stack">
      <tf-textarea data-field="filters" label="${escapeAttr(TB('route.filters'))}" rows="3" hint="${escapeAttr(TB('route.filters_hint'))}" spellcheck="false" value="${escapeAttr(draft.filters)}"></tf-textarea>
      <div class="wizard-section-sub">${escapeHtml(TB('route.confirm_in_title'))}</div>
      ${radio('confirmIn', draft.confirmIn, CONFIRM_IN, 'route.in')}
      <tf-select data-role="retained" label="${escapeAttr(TB('route.retained'))}" hint="${escapeAttr(TB('route.retained_hint'))}"></tf-select>
      <div class="wizard-section-sub">${escapeHtml(TB('route.reject_title'))}</div>
      ${radio('onReject', draft.onReject, REJECT_MODES, 'route.reject')}
    </div>` : ''}
    <tf-select data-role="headers" label="${escapeAttr(TB('route.headers'))}" hint="${escapeAttr(TB('route.headers_hint'))}"></tf-select>
    <tf-textarea data-field="headerList" data-role="header-list" label="${escapeAttr(TB('route.header_list'))}" rows="2" hint="${escapeAttr(TB('route.header_list_hint'))}" value="${escapeAttr(draft.headerList)}"></tf-textarea>
    <tf-disclosure data-role="route-advanced" label="${escapeAttr(TB('route.advanced'))}">
      <div class="form-grid-2">
        <tf-select data-role="contentType" label="${escapeAttr(TB('route.content_type'))}"></tf-select>
        <tf-input data-field="contentFixed" data-role="content-fixed" label="${escapeAttr(TB('route.content_fixed'))}" placeholder="application/json" value="${escapeAttr(draft.contentFixed)}"></tf-input>
        <tf-input data-field="hopsMax" label="${escapeAttr(TB('route.hops_max'))}" hint="${escapeAttr(TB('route.hops_max_hint'))}" inputmode="numeric" value="${escapeAttr(draft.hopsMax)}"></tf-input>
      </div>
      <tf-checkbox data-role="allow-echo" label="${escapeAttr(TB('route.allow_echo'))}" description="${escapeAttr(TB('route.allow_echo_hint'))}" ${draft.allowEcho ? 'checked' : ''}></tf-checkbox>
    </tf-disclosure>`;
}

/**
 * Wires the route fields. `ctx`: `topics` (names), `version` (the connection's
 * MQTT version, for the loop warning), `onChange`, `lockDirection`.
 * Returns `{ problems(), show() }`.
 */
export function wireRouteFields(root, draft, ctx = {}) {
  const { onChange = () => {}, topics = [], version = () => 'auto', lockDirection = false } = ctx;
  const field = (name) => root.querySelector(`[data-field="${name}"]`);
  const touched = new Set();
  const topicSel = q(root, 'topic');
  topicSel.setOptions(topics.map((t) => ({ value: t, label: t })), draft.topic);
  topicSel.addEventListener('change', (e) => { draft.topic = e.detail.value; touched.add('topic'); mark(); onChange(); });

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

  for (const role of ['confirmOut', 'confirmIn', 'onReject']) {
    q(root, role)?.addEventListener('change', (e) => { draft[role] = e.detail.value; onChange(); });
  }
  const direction = q(root, 'direction');
  if (lockDirection) direction.setAttribute('disabled', '');
  direction.addEventListener('change', (e) => { draft.direction = e.detail.value; show(); mark(); onChange(); });

  for (const name of ['place', 'filters', 'headerList', 'contentFixed', 'hopsMax']) {
    const el = field(name);
    if (!el) continue;
    const read = () => { draft[name] = el.value ?? ''; touched.add(name); mark(); show(); onChange(); };
    el.addEventListener('input', read);
    el.addEventListener('change', read);
  }
  q(root, 'allow-echo').addEventListener('change', (e) => { draft.allowEcho = Boolean(e.detail?.checked ?? e.target.checked); show(); onChange(); });

  const problemsNow = () => routeProblems(draft, { topics });
  function mark() {
    const p = problemsNow();
    const apply = (el, name) => {
      if (p[name] && touched.has(name)) el.setAttribute('error', TB(`route.err.${name}_${p[name]}`));
      else el.removeAttribute('error');
    };
    apply(topicSel, 'topic');
    for (const name of ['place', 'filters', 'headerList', 'contentFixed', 'hopsMax']) if (field(name)) apply(field(name), name);
  }
  function show() {
    const outPart = q(root, 'out-part');
    const inPart = q(root, 'in-part');
    if (outPart) outPart.hidden = draft.direction === 'in';
    if (inPart) inPart.hidden = draft.direction === 'out';
    q(root, 'header-list').hidden = draft.headers !== 'list';
    q(root, 'content-fixed').hidden = draft.contentType !== 'fixed';
    q(root, 'loop-alert').hidden = !draftLoop(draft, version());
  }
  show();
  return { problems: problemsNow, show, touch: () => { for (const n of ['topic', 'place', 'filters']) touched.add(n); mark(); } };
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
