// ===== File: modules/tentabus/bridge-windows.js - the windows of a bridge's page (mockups x04-*) =====
//
// Change connection, change password, change certificate, pause, enable,
// delete, test the connection, add / change / remove a route. All of them go
// through the TentaBus window shapes (`windows.js`), say what will happen
// before anyone confirms and keep a refusal in the window. Every change is
// sent with the `updatedAtMs` the page last read (`bridge-api.js`); a refusal
// `bus.bridge_changed` says the page is old. The server holds the secrets:
// the windows only ever send one and never show one back.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { T, fmtDayTime, fmtCount } from '/js/modules/tentabus/format.js';
import { windowEl, openChangeWindow, openConfirmWindow, partialSave } from '/js/modules/tentabus/windows.js';
import { openRetypeDialog } from '/js/lib/retype-dialog.js';
import * as M from '/js/modules/tentabus/bridge-model.js';
import { connectionFieldsHtml, wireConnectionFields, routeFieldsHtml, wireRouteFields, labelCells } from '/js/modules/tentabus/bridge-forms.js';
import { messageFieldsHtml, wireMessageFields } from '/js/modules/tentabus/mllp-bridge.js';
import { setRoutesSequentially } from '/js/modules/tentabus/bridge-api.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-alert.js';

const { TB } = M;
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
// A typed password or a picked key file is a change too, though its value never goes into the draft that is compared.
const flat = (draft) => {
  const { secrets, ...rest } = draft;
  // The comparison is by value of each key: the list of servers is compared as the text it makes.
  return { ...rest, extraHosts: (rest.extraHosts || []).join('\n'), passwordTyped: Boolean(secrets?.password), keyPicked: Boolean(secrets?.clientKeyPem) };
};

// ---------------------------------------------------------------------------
// Test the connection
// ---------------------------------------------------------------------------

/** The result of a test as markup: one row per step with the verdict, the time and what to do about it. */
export function renderTestResult(result, routes = [], kind = '') {
  const rows = M.testRows(result?.steps, (ms) => fmtDayTime(ms), routes, kind);
  const summary = M.testSummary(result, kind);
  const where = result?.nodeLabel ? TB('test.where', { node: result.nodeLabel }) : '';
  const failedText = TB('test.failed_text', { step: TB(`test.step.${M.TEST_STEPS.includes(summary.step) ? summary.step : 'other'}`) });
  // The journal works and a table of its schema takes a name the traffic statistics need (TB-08 #2, mockup t14-kreator-krok2-kolizja-nazw).
  const taken = !summary.step && M.namesTaken(result);
  // Kafka answered and a topic of a route is wrong: the connection works, the route will report an error (mockup x02-krok3-brak-celu).
  const head = taken
    ? `<tf-alert tone="warning" title="${escapeAttr(M.TC('table_names.collision_title'))}" message="${escapeAttr(M.TC('table_names.collision', taken))}"></tf-alert>`
    : summary.places
    ? `<tf-alert tone="warning" title="${escapeAttr(TB(summary.missing ? 'test.places_title_missing' : 'test.places_title', { count: summary.places, n: summary.places }))}" message="${escapeAttr(TB('test.places_text'))}"></tf-alert>`
    : summary.step
      ? `<tf-alert tone="danger" title="${escapeAttr(TB('test.failed_title'))}" message="${escapeAttr(failedText)}"></tf-alert>`
      : `<tf-alert tone="${summary.ok ? 'success' : 'warning'}" title="${escapeAttr(TB(summary.ok ? 'test.ok_title' : 'test.none_title'))}" message="${escapeAttr(where)}"></tf-alert>`;
  const chip = (r) => `<span class="tf-chip tf-chip--outline ${r === 'ok' ? 'ok' : r === 'err' ? 'err' : r === 'warn' ? 'warn' : 'neutral'}">${escapeHtml(r === 'warn' ? M.TC('table_names.chip') : TB(`test.result_${r}`))}</span>`;
  return `${head}
    <table class="tb-test-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('test.col_step'))}</th><th>${escapeHtml(TB('test.col_result'))}</th><th>${escapeHtml(TB('test.col_time'))}</th><th>${escapeHtml(TB('test.col_detail'))}</th></tr></thead>
    <tbody>${rows.map((r) => `<tr><td>${escapeHtml(r.label)}</td><td>${chip(r.result)}</td><td>${r.result === 'skip' || r.ms == null ? '-' : escapeHtml(TB('test.ms', { ms: r.ms }))}</td><td>${escapeHtml(r.text)}${r.hint ? `<div class="muted">${escapeHtml(r.hint)}</div>` : ''}</td></tr>`).join('')}</tbody></table>`;
}

/** "Sprawdź połączenie" of a stored bridge: runs on open and again on request. Only this node tests. */
export function openTestWindow({ api, detail, describeError }) {
  const win = windowEl({ title: TB('test.title', { name: detail.config.name }), icon: 'refresh', width: 720, cls: 'tb-test-window' });
  win.innerHTML = `
    <div slot="body" class="stack">
      <div class="muted">${escapeHtml(TB('test.lead'))}</div>
      <div data-role="result" aria-live="polite"></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-act="close">${escapeHtml(TB('test.close'))}</tf-button>
      <tf-button variant="primary" icon="refresh" data-act="run">${escapeHtml(TB('test.again'))}</tf-button>
    </div>`;
  document.body.appendChild(win);
  const out = win.querySelector('[data-role="result"]');
  const runBtn = win.querySelector('[data-act="run"]');
  let turn = 0;
  const run = async () => {
    const mine = ++turn;
    runBtn.setAttribute('disabled', '');
    out.innerHTML = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(TB('wizard.testing'))}</div>`;
    try {
      const result = await api.test({ bridgeId: detail.bridgeId });
      if (mine === turn && win.isConnected) { out.innerHTML = renderTestResult(result, detail.config.routes, detail.config.kind); labelCells(out); }
    } catch (err) {
      if (mine === turn && win.isConnected) out.innerHTML = `<div class="tb-window-error" role="alert">${sprite('alert')}<span>${escapeHtml(describeError(err))}</span></div>`;
    }
    if (win.isConnected) runBtn.removeAttribute('disabled');
  };
  win.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-act]');
    if (!btn || btn.hasAttribute('disabled')) return;
    if (btn.dataset.act === 'close') win.close(true);
    else if (btn.dataset.act === 'run') run();
  });
  run();
  return win;
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

/** "Zmień połączenie": address, version, security and login. A changed address clears the stored secrets, and says so first. */
export function openConnectionWindow({ api, detail, describeError, onDone }) {
  const stored = M.connectionDraftFromConfig(detail.config);
  const draft = M.connectionDraftFromConfig(detail.config);
  // A bridge that is stored without encryption was confirmed once: the consent stays ticked, and keeping it is not a change.
  // A PostgreSQL journal's consent is its leave to connect without TLS (`allowPlain`), which a bridge saved before it lacks.
  draft.confirmPlain = stored.confirmPlain = M.isUnencrypted(stored) && (stored.kind !== 'message_log' || stored.allowPlain);
  // The names of the secrets that ARE set (`secretNames` lists every name a secret can have). A changed address clears them all.
  const held = (detail.secrets || []).map((s) => s.name);
  const before = M.connectionSections(stored, detail.config);
  // The servers are compared with what the server holds, not with a rebuilt draft: the server decides on its own copy whether the secrets go.
  const storedEndpoint = M.endpointOf(detail.config);
  const hostsMoved = () => M.hostsChanged(storedEndpoint, M.connectionSections(draft, detail.config).endpoint);
  const secretsSet = () => (hostsMoved() ? [] : held);
  let form = null;
  return openChangeWindow({
    title: TB('connection.title', { name: detail.config.name }),
    icon: 'settings',
    width: 760,
    cls: 'tb-change-window tb-bridge-window',
    fields: () => `<div class="muted">${escapeHtml(TB(M.listens(draft) ? 'mllp.change_lead' : 'connection.lead'))}</div>${connectionFieldsHtml(draft)}`,
    wire: (win, sync) => { form = wireConnectionFields(win.querySelector('[slot="body"]'), draft, { secretsSet, onChange: sync }); },
    draft: () => flat(draft),
    current: flat(stored),
    problem: () => {
      const p = form?.problems() || {};
      const first = Object.keys(p)[0];
      if (first) return TB(`${draft.kind === 'mllp' && MLLP_LACKS.has(first) ? 'mllp' : 'connection'}.lacks.${first in LACKS ? first : 'other'}`);
      if (draft.security === 'off' && !draft.confirmPlain) return draft.kind === 'message_log' ? M.TC('encryption.not_allowed') : TB('connection.lacks.plain');
      return null;
    },
    impact: () => {
      const after = M.connectionSections(draft, detail.config);
      const lines = [TB('connection.will_reconnect')];
      if (M.hostsChanged(storedEndpoint, after.endpoint) && held.length) lines.push(...M.connectionClearLines(held, draft));
      return lines;
    },
    saveLabel: TB('connection.save'),
    save: async () => {
      const sections = M.connectionSections(draft, detail.config);
      // Only a password or a key was typed: the connection itself is left alone (no new generation, no reconnect for nothing).
      const same = JSON.stringify(sections) === JSON.stringify(before);
      let result = same ? {} : await api.update(detail, sections, M.isUnencrypted(draft) && draft.confirmPlain);
      const secrets = M.draftSecrets(draft);
      const sent = same ? [] : ['connection'];
      for (let i = 0; i < secrets.length; i += 1) {
        try {
          await api.secretSet(detail.bridgeId, secrets[i].name, secrets[i].value);
        } catch (err) {
          if (!sent.length) throw err;
          throw partialSave(result, sent, secrets.slice(i).map((s) => s.name), err);
        }
        sent.push(secrets[i].name);
      }
      draft.secrets = { password: '', clientKeyPem: '', clientKeyPassword: '' };
      const sentNames = secrets.map((x) => x.name);
      // The secrets that were held, went with the old address and were not typed again.
      const lost = result?.secretsCleared ? held.filter((n) => !sentNames.includes(n)) : [];
      return { ...result, ...(sentNames.length ? { secretChanged: sentNames[sentNames.length - 1], secretsSent: sentNames } : {}), secretsLost: lost };
    },
    describeError,
    onSaved: (_d, result) => onDone?.(result),
  });
}
const LACKS = { host: 1, extraHosts: 1, port: 1, username: 1, password: 1, login: 1, cert: 1, clientKey: 1, pin: 1, allow: 1, ca: 1 };
// What a hospital system lacks in words of its own: whose certificate it is, and who may connect.
const MLLP_LACKS = new Set(['host', 'allow', 'ca', 'cert', 'clientKey']);

/** "Zmień hasło": write-only. */
export function openPasswordWindow({ api, detail, describeError, onDone }) {
  const draft = { password: '' };
  return openChangeWindow({
    title: TB('password.title'),
    icon: 'key',
    width: 560,
    cls: 'tb-change-window tb-bridge-window',
    fields: () => `<div class="muted">${escapeHtml(TB('password.lead'))}</div>
      <tf-input data-role="password" type="password" label="${escapeAttr(TB('form.password'))}" autocomplete="new-password"></tf-input>`,
    wire: (win, sync) => {
      const el = win.querySelector('[data-role="password"]');
      const read = () => { draft.password = el.value ?? ''; sync(); };
      el.addEventListener('input', read);
      el.addEventListener('change', read);
    },
    draft: () => ({ filled: draft.password !== '' }),
    current: { filled: false },
    impact: () => [TB('password.will')],
    saveLabel: TB('password.save'),
    save: async () => {
      const secrets = await api.secretSet(detail.bridgeId, 'password', draft.password);
      draft.password = '';
      return secrets;
    },
    describeError,
    onSaved: () => onDone?.({ secretChanged: 'password' }),
  });
}

/** "Zmień certyfikat": CA, client certificate and its key. The key is a secret, the certificates are part of the connection. */
export function openCertificateWindow({ api, detail, describeError, onDone }) {
  const stored = M.connectionDraftFromConfig(detail.config);
  const state = { ca: '', cert: '', key: '', caName: '', certName: '', keyName: '' };
  const own = M.hasOwnCertificate(stored);
  const mllp = stored.kind === 'mllp';
  // A port of ours checks the certificates of the others only when they have to show one.
  const checks = stored.security !== 'off' && (!M.listens(stored) || stored.security === 'mutual');
  const fileRow = (role, labelKey, accept) => `
    <div><tf-file-input data-role="${role}" accept="${accept}" label="${escapeAttr(TB(labelKey))}"></tf-file-input>
    <div class="tb-vr-hint" data-role="${role}-name">${escapeHtml(TB('certificate.keep'))}</div></div>`;
  return openChangeWindow({
    title: TB('certificate.title'),
    icon: 'shield',
    width: 640,
    cls: 'tb-change-window tb-bridge-window',
    fields: () => `<div class="muted">${escapeHtml(TB(stored.security === 'off' ? 'certificate.off' : 'certificate.lead'))}</div>
      ${checks ? fileRow('ca', M.listens(stored) ? 'mllp.their_ca' : 'form.ca', '.pem,.crt,.cer') : ''}
      ${own ? `${fileRow('cert', mllp ? 'mllp.own_cert' : 'form.cert', '.pem,.crt,.cer')}${fileRow('key', mllp ? 'mllp.own_key' : 'form.key', '.pem,.key')}<div class="muted">${escapeHtml(TB('form.key_format'))}</div>` : ''}`,
    wire: (win, sync) => {
      const bind = (role, field, check) => {
        const input = win.querySelector(`[data-role="${role}"]`);
        if (!input) return;
        input.addEventListener('change', async (e) => {
          const file = e.detail?.files?.[0];
          const label = win.querySelector(`[data-role="${role}-name"]`);
          if (!file) return;
          let text = '';
          try { text = await file.text(); } catch { text = ''; }
          const problem = check(text);
          label.classList.toggle('tb-warn-text', Boolean(problem));
          label.textContent = problem ? TB(`form.file_${problem}`) : TB('form.file_loaded', { name: file.name });
          state[field] = problem ? '' : text;
          sync();
        });
      };
      bind('ca', 'ca', M.certFileProblem);
      bind('cert', 'cert', M.certFileProblem);
      bind('key', 'key', M.keyFileProblem);
    },
    draft: () => ({ ca: state.ca !== '', cert: state.cert !== '', key: state.key !== '' }),
    current: { ca: false, cert: false, key: false },
    impact: () => [TB('certificate.will')],
    saveLabel: TB('certificate.save'),
    save: async () => {
      let result = null;
      const updated = Boolean(state.ca || state.cert);
      if (updated) {
        const next = { ...stored, caPem: state.ca || stored.caPem, certPem: state.cert || stored.certPem };
        result = await api.update(detail, { tls: M.buildTls(next, M.connectionSections(stored, detail.config).tls) }, false);
      }
      if (state.key) {
        try {
          await api.secretSet(detail.bridgeId, 'client_key_pem', state.key);
        } catch (err) {
          if (!updated) throw err;
          throw partialSave(result, ['certificate'], ['client_key_pem'], err);
        }
      }
      state.key = '';
      return result;
    },
    describeError,
    onSaved: (_d, result) => onDone?.({ ...(result || {}), secretChanged: 'client_key_pem' }),
  });
}

// ---------------------------------------------------------------------------
// Pause, enable, delete
// ---------------------------------------------------------------------------

/** "Wstrzymaj mostek". */
export function openPauseWindow({ api, detail, describeError, onDone }) {
  return openConfirmWindow({
    title: TB('pause.title', { name: detail.config.name }),
    icon: 'pause',
    lead: `<div class="muted">${escapeHtml(TB('pause.lead'))}</div>`,
    impactTitle: TB('pause.impact_title'),
    impact: [TB('pause.impact_1'), TB('pause.impact_2')],
    audit: TB('pause.audit'),
    button: TB('pause.button'),
    buttonIcon: 'pause',
    cls: 'tb-unp-confirm tb-bridge-window',
    run: () => api.setEnabled(detail.bridgeId, false),
    describeError,
    onDone,
  });
}

/** "Włącz mostek". */
export function openEnableWindow({ api, detail, describeError, onDone }) {
  const unencrypted = M.configUnencrypted(detail.config);
  return openConfirmWindow({
    title: TB('enable.title', { name: detail.config.name }),
    icon: 'play',
    lead: `<div class="muted">${escapeHtml(TB('enable.lead'))}</div>`,
    impactTitle: TB('enable.impact_title'),
    // A route that has run goes on where it stood; one that never ran starts at the moment it was added (`created_at_ms`), not at the start of the topic.
    impact: [TB('enable.impact_1'), TB('enable.impact_2'), ...((detail.config.routes || []).some((r) => r.direction === 'out') ? [TB('enable.impact_new_out')] : [])],
    info: unencrypted ? TB('enable.plain') : null,
    audit: TB('enable.audit'),
    button: TB('enable.button'),
    buttonIcon: 'play',
    cls: 'tb-unp-confirm tb-bridge-window',
    run: () => api.setEnabled(detail.bridgeId, true),
    describeError,
    onDone,
  });
}

/** "Usuń mostek": the name is retyped; the result says what went with it (the key, its rights and rules). */
export function openDeleteWindow({ api, detail, describeError, onDone }) {
  const name = detail.config.name;
  const rows = M.rightsOf(detail.config.routes);
  // The server counts (topic, right) pairs: a topic read and written is two.
  const rightPairs = rows.reduce((sum, r) => sum + (r.read ? 1 : 0) + (r.write ? 1 : 0), 0);
  return openRetypeDialog({
    title: TB('delete.title', { name }),
    icon: 'alert',
    name,
    modal: true,
    className: 'tb-window tb-delete-window tb-bridge-window',
    width: 620,
    bodyHtml: `
      <div class="tb-danger-box">${sprite('alert')}<div><b>${escapeHtml(TB('delete.irreversible'))}</b> ${escapeHtml(TB('delete.everything', { name }))}</div></div>
      <ul class="tb-impact-list">
        <li>${escapeHtml(TB('delete.impact_key'))}</li>
        <li>${escapeHtml(TB('delete.impact_rights', { count: rightPairs, n: rightPairs }))}</li>
        <li>${escapeHtml(TB('delete.impact_secrets'))}</li>
        <li>${escapeHtml(TB('delete.impact_consumers'))}</li>
        <li>${escapeHtml(TB('delete.impact_topics'))}</li>
        ${detail.config.kind === 'amqp' ? `<li>${escapeHtml(TB('delete.impact_queues'))}</li>` : ''}
        ${detail.config.kind === 'kafka' && (detail.config.routes || []).some((r) => r.direction === 'in') ? `<li>${escapeHtml(TB('delete.cursor_kafka'))}</li>` : ''}
      </ul>`,
    retypeLabel: `${escapeHtml(TB('delete.retype'))} <code class="tb-retype-name">${escapeHtml(name)}</code>`,
    confirmLabel: TB('delete.confirm', { name }),
    describeError,
    onConfirm: async () => {
      const removal = await api.remove(detail.bridgeId, name);
      onDone?.(removal);
    },
  });
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

const routeSummary = (draft) => (draft.kind === 'amqp' ? M.routeDraftPlace(draft) : draft.direction === 'in' ? M.filtersOf(draft.filters).join(', ') : M.routeDraftPlace({ ...draft, direction: 'out' }));

/**
 * "Dodaj trasę" (`route` null) and "Zmień trasę" (`route` = the stored route;
 * its direction stays). "W obie strony" makes two routes, saved one after the
 * other. A route that would make a loop with another one is refused before it
 * is sent.
 */
export function openRouteWindow({ api, detail, route = null, topics, topicEnvironment = null, nodeEnvironment = '', describeError, onDone }) {
  const editing = Boolean(route);
  const kind = detail.config.kind;
  const mllp = kind === 'mllp';
  const draft = editing ? M.routeToDraft(route, kind) : M.newRouteDraft(mllp ? M.mllpDirection(M.connectionDraftFromConfig(detail.config)) : 'out', kind);
  const initial = { ...draft };
  const version = () => M.connectionDraftFromConfig(detail.config).version;
  const others = (detail.config.routes || []).filter((r) => !editing || r.routeId !== route.routeId);
  // The queues the other routes of this bridge read: a queue is read by one route only.
  const otherQueues = others.filter((r) => r.direction === 'in').map((r) => M.routePlace(r));
  const wireRoutes = () => M.routesFromDraft(draft, editing ? { [route.direction]: route } : {});
  let form = null;
  return openChangeWindow({
    title: TB(editing ? 'route.change_title' : 'route.add_title', { name: detail.config.name }),
    icon: 'share',
    width: 760,
    cls: 'tb-change-window tb-bridge-window',
    fields: () => (mllp ? messageFieldsHtml(draft, { topics, switchable: editing }) : routeFieldsHtml(draft, { directions: editing ? [route.direction] : ['out', 'in', 'both'], switchable: editing })),
    wire: (win, sync) => { form = (mllp ? wireMessageFields : wireRouteFields)(win.querySelector('[slot="body"]'), draft, { topics, queues: otherQueues, version, onChange: sync, lockDirection: editing, topicEnvironment, environment: () => nodeEnvironment }); },
    draft: () => ({ ...draft }),
    current: initial,
    problem: (d) => {
      const problems = form?.problems() || {};
      const first = M.routeFieldNames(kind).find((name) => problems[name]);
      if (first) return M.routeLackText(draft, first, problems[first]);
      if (M.routeLoop([...others, ...wireRoutes().map(M.asStored)], version()) || M.draftLoop(d, version())) return TB('route.lacks.loop');
      return null;
    },
    impact: (d) => [
      mllp ? TB(`mllp.will_route_${d.direction}`, { topic: d.topic }) : TB(editing ? 'route.will_change' : 'route.will_add', { topic: d.topic, place: routeSummary(d) }),
      // A new route, or one moved to another topic, sends only what is published after it is saved.
      ...((d.direction === 'out' || d.direction === 'both') && (!editing || d.topic !== initial.topic) ? [TB('route.from_newest')] : []),
      ...(d.enabled === false && initial.enabled !== false ? [TB('route.enabled_desc')] : []),
      // A route that was off resumes where its last confirmed message stood: everything published while it was off goes out.
      ...(editing && d.enabled !== false && initial.enabled === false && d.direction !== 'in' ? [TB('route.enable_resumes')] : []),
    ],
    saveLabel: TB(editing ? 'route.save_change' : 'route.save_add'),
    save: async () => setRoutesSequentially(api, detail, wireRoutes()),
    describeError,
    onSaved: (_d, result) => onDone?.(result),
  });
}

// ---------------------------------------------------------------------------
// The read position of an in route of a Kafka bridge (mockup x04-przesun-czytanie)
// ---------------------------------------------------------------------------

const CURSOR_TARGETS = [['end', 'latest', 'chevron-right'], ['start', 'earliest', 'refresh'], ['date', 'timestamp', 'clock']];

/** A time as the card words it ("29.11 14:19") or "-" when the route has read nothing yet. */
export const cursorWhen = (ms) => (Number(ms) > 0 ? fmtDayTime(Number(ms)) : '-');

/**
 * "Przesuń miejsce czytania": all partitions of one in route at once, to the end, to the beginning or to a time. `route` = the
 * stored route, `figure` = its figures (`routeFigures`: the positions and what is waiting), `state` = the state of the bridge:
 * a bridge whose login Kafka refuses cannot move anything (the window says so and holds the button). The numbers come from a
 * dry run on the server (`preview`: Kafka is asked, nothing is written), not from the card, which may be a stopped route's
 * old figures. The server asks Kafka first and writes nothing when it cannot be reached.
 */
export function openCursorMoveWindow({ api, detail, route, figure = null, state = '', describeError, onDone }) {
  const view = M.cursorFigures(figure);
  const blocked = state === 'access_refused' || view.state === 'access_refused';
  const draft = { to: 'end', at: '' };
  const place = M.routePlace(route);
  const partitions = view.positions.length;
  // The dry run of the target the fields hold now: `{ key, status: 'loading' | 'ok' | 'error', figures, error }`.
  const dry = { key: '', status: 'idle', figures: null, error: null };
  const count = (n) => fmtCount(n);
  const endText = () => (dry.key.startsWith('latest') && dry.status === 'ok' && dry.figures.known
    ? TB('cursor.to_end_desc', { count: count(dry.figures.skipped), partitions: dry.figures.partitions })
    : TB('cursor.to_end_desc_plain'));
  const card = ([value, , icon]) => `<tf-choice-card value="${value}" icon="${icon}" heading="${escapeAttr(TB(`cursor.to_${value}`))}" description="${escapeAttr(value === 'end' ? endText() : TB(`cursor.to_${value}_desc`))}"></tf-choice-card>`;
  const nowLine = view.positions.length
    ? `${escapeHtml(TB('cursor.col_at'))}: <b>${escapeHtml(M.cursorNowLine(view, cursorWhen))}</b>${view.waiting == null ? '' : ` · ${escapeHtml(TB('cursor.col_waiting'))}: <b>${escapeHtml(fmtCount(view.waiting))}</b>${view.live ? '' : ` (${escapeHtml(TB('cursor.waiting_then'))})`}`}<div class="tb-vr-hint">${escapeHtml(M.positionsText(view.positions, fmtCount))}</div>`
    : '';
  const blockedText = () => TB('cursor.blocked_text', { since: figure?.sinceMs > 0 ? fmtDayTime(Number(figure.sinceMs)) : '-' });
  const counted = () => {
    if (dry.status === 'loading') return TB('cursor.preview_loading');
    if (dry.status !== 'ok') return '';
    const f = dry.figures;
    if (!f.known) return TB('cursor.preview_unknown', { partitions: f.partitions });
    if (!f.skipped && !f.again) return TB('cursor.preview_none');
    return [f.skipped ? TB('cursor.preview_skip', { count: count(f.skipped), n: f.skipped, partitions: f.partitions }) : '', f.again ? TB('cursor.preview_again', { count: count(f.again), n: f.again, partitions: f.partitions }) : ''].filter(Boolean).join(' ');
  };
  return openChangeWindow({
    title: TB('cursor.window_title', { name: detail.config.name }),
    icon: 'layers',
    width: 680,
    cls: 'tb-change-window tb-bridge-window',
    keepImpact: true,
    fields: () => `
      ${blocked ? `<tf-alert tone="danger" title="${escapeAttr(TB('cursor.blocked_title'))}" message="${escapeAttr(blockedText())}"></tf-alert>` : ''}
      <div class="muted">${escapeHtml(M.routeLine(route))}</div>
      ${nowLine ? `<div class="tb-will-happen" data-role="now">${sprite('info')}<div>${nowLine}</div></div>` : ''}
      <div class="wizard-section-sub">${escapeHtml(TB('cursor.to'))}</div>
      <tf-choice-group data-role="to" value="${draft.to}" columns="1" aria-label="${escapeAttr(TB('cursor.to'))}">${CURSOR_TARGETS.map(card).join('')}</tf-choice-group>
      <tf-input data-field="at" data-role="at" label="${escapeAttr(TB('route.start_at'))}" placeholder="2026-11-29 14:19" hint="${escapeAttr(TB('route.start_at_hint', { zone: M.timeZoneName() }))}" autocomplete="off" spellcheck="false" hidden></tf-input>
      <tf-alert tone="warning" title="${escapeAttr(TB('cursor.warn_title'))}" message="${escapeAttr(TB('cursor.warn_text', { topic: route.topic }))}"></tf-alert>`,
    wire: (win, sync) => {
      const at = win.querySelector('[data-role="at"]');
      const endCard = win.querySelector('tf-choice-card[value="end"]');
      const target = () => CURSOR_TARGETS.find(([value]) => value === draft.to);
      const ask = () => {
        const atMs = draft.to === 'date' && !M.startTimeProblem(draft.at) ? M.parseLocalDateTime(draft.at) : null;
        const valid = !blocked && (draft.to !== 'date' || atMs != null);
        const key = `${target()[1]}:${atMs ?? ''}`;
        if (!valid) { dry.key = key; dry.status = 'idle'; sync(); return; }
        dry.key = key;
        dry.status = 'loading';
        sync();
        api.cursorReset(detail.bridgeId, route.routeId, target()[1], atMs, true).then((answer) => {
          if (dry.key !== key) return;
          dry.status = 'ok';
          dry.figures = M.cursorPreview(answer);
        }, (err) => {
          if (dry.key !== key) return;
          dry.status = 'error';
          dry.error = err;
        }).finally(() => { if (dry.key === key) { endCard?.setAttribute('description', endText()); sync(); } });
      };
      win.querySelector('[data-role="to"]').addEventListener('change', (e) => { draft.to = e.detail.value; at.hidden = draft.to !== 'date'; ask(); });
      const read = () => {
        const next = (at.value ?? '').trim();
        if (next === draft.at) return;
        draft.at = next;
        ask();
      };
      at.addEventListener('input', read);
      at.addEventListener('change', read);
      ask();
    },
    draft: () => ({ ...draft }),
    current: { to: '', at: '' },
    problem: (d) => {
      if (blocked) return TB('cursor.blocked_note');
      if (d.to === 'date' && M.startTimeProblem(d.at)) return TB(`route.err.${M.startTimeProblem(d.at) === 'future' ? 'start_at_future' : 'start_at_invalid'}`);
      return dry.status === 'error' ? TB('cursor.preview_failed', { why: describeError(dry.error) }) : null;
    },
    impact: () => {
      const will = TB(view.live ? 'cursor.will' : 'cursor.will_stopped', { route: place });
      const first = counted();
      // The counted sentence comes first, so the one about the stop starts a sentence of its own.
      return first ? [first, will.charAt(0).toUpperCase() + will.slice(1)] : [will];
    },
    saveLabel: TB('cursor.save'),
    saveIcon: 'layers',
    save: async (d) => {
      const target = CURSOR_TARGETS.find(([value]) => value === d.to);
      return api.cursorReset(detail.bridgeId, route.routeId, target[1], d.to === 'date' ? M.parseLocalDateTime(d.at) : null);
    },
    describeError,
    onSaved: (_d, result) => onDone?.(result),
  });
}

/** "Usuń trasę". */
export function openRouteRemoveWindow({ api, detail, route, describeError, onDone }) {
  return openConfirmWindow({
    title: TB('route.remove_title', { topic: route.topic }),
    icon: 'trash',
    lead: `<div class="muted">${escapeHtml(M.routeLine(route, detail.config.kind))}</div>`,
    impactTitle: TB('route.remove_impact_title'),
    // Only a route that sends out reads the topic as a consumer; its consumer goes with it.
    impact: route.direction === 'in' ? [TB('route.remove_impact_in')] : [TB('route.remove_impact_out'), TB('route.remove_impact_consumer')],
    audit: TB('pause.audit'),
    button: TB('route.remove_button'),
    buttonIcon: 'trash',
    danger: true,
    cls: 'tb-unp-confirm tb-bridge-window',
    run: () => api.routeRemove(detail, route.routeId),
    describeError,
    onDone,
  });
}


// ---------------------------------------------------------------------------
// A topic that bridges use cannot be deleted (mockup x05-topik-usun-zablokowane)
// ---------------------------------------------------------------------------

/** The delete window of a topic that bridge routes use: it says so before anything is typed, and has nothing to confirm. `users` = `bridgesUsingTopic`. */
export function openTopicDeleteBlocked({ topic, users }) {
  const win = windowEl({ title: T('topics.delete.title', { name: topic }), icon: 'alert', width: 600, cls: 'tb-delete-window tb-bridge-window' });
  const rows = users.flatMap((u) => u.routes.map((r) => `
    <div class="k">${escapeHtml(u.bridge)}</div>
    <div class="v"><span class="mono">${escapeHtml(r.line)}</span><div class="muted">${escapeHtml(TB(`topic_block.${r.direction === 'in' ? 'in' : 'out'}`))}</div></div>`)).join('');
  win.innerHTML = `
    <div slot="body" class="stack">
      <tf-alert tone="danger" title="${escapeAttr(TB('topic_block.title'))}" message="${escapeAttr(TB('topic_block.text', { count: users.length, n: users.length }))}"></tf-alert>
      <div class="tb-kv-grid" data-role="users">${rows}</div>
      <div class="tb-will-happen">${sprite('info')}<div>${escapeHtml(TB('topic_block.hint'))}</div></div>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" data-act="close">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="danger" icon="trash" disabled>${escapeHtml(T('topics.delete.confirm', { name: topic }))}</tf-button>
    </div>`;
  win.addEventListener('click', (e) => { if (e.target.closest('[data-act="close"]')) win.close(true); });
  document.body.appendChild(win);
  return win;
}

// ---------------------------------------------------------------------------
// "Wyłącz klucz mostka" (Dostęp i klucze API): the key stops working at once, the bridge says so and the key can be enabled again
// ---------------------------------------------------------------------------

/**
 * Asks before a bridge's key is disabled. `disable()` sends the server's request (it may throw: the window stays with the
 * refusal); `onDone(result)` runs after the window closed.
 */
export function openBridgeKeyDisableWindow({ bridgeName, disable, describeError, onDone }) {
  return openConfirmWindow({
    title: TB('key_disable.title', { name: bridgeName }),
    icon: 'pause',
    lead: `<div class="muted">${escapeHtml(TB('key_disable.lead'))}</div>`,
    impactTitle: TB('key_disable.impact_title'),
    impact: [TB('key_disable.impact_1'), TB('key_disable.impact_2')],
    audit: TB('key_disable.audit'),
    button: TB('key_disable.button'),
    buttonIcon: 'pause',
    cls: 'tb-unp-confirm tb-bridge-window',
    run: disable,
    describeError,
    onDone,
  });
}
