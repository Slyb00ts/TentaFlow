// ===== File: modules/tentabus/bridge-wizard.js - "Nowy mostek" (mockups x02-krok1..6) =====
//
// The same window, header, progress rail and footer as "Nowy topik". Six
// steps: kind and name, connection, routes, data and access, summary,
// created. A message journal has no routes (a topic is switched on from its
// card): PostgreSQL goes kind, connection, table and retention, summary,
// created; a SQLite file skips the connection (`journal-bridge.js`). A hospital
// system carries the messages of one topic, so it has one step for them instead
// of a list of routes (`mllp-bridge.js`). Nothing is sent until the summary's "Utwórz mostek": then the
// config goes in one `BridgeCreate`, and the secrets (password, client key)
// follow as `BridgeSecretSet` calls - they are never part of the config. The
// bridge is created paused; "Włącz mostek" on the last page switches it on.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { T } from '/js/modules/tentabus/format.js';
import * as M from '/js/modules/tentabus/bridge-model.js';
import { kindCardsHtml, connectionFieldsHtml, wireConnectionFields, routeFieldsHtml, wireRouteFields, labelCells } from '/js/modules/tentabus/bridge-forms.js';
import { renderTestResult } from '/js/modules/tentabus/bridge-windows.js';
import { backendCardsHtml, tableFieldsHtml, wireTableFields, openScriptWindow, journalFile } from '/js/modules/tentabus/journal-bridge.js';
import { roleCardsHtml, messageFieldsHtml, wireMessageFields, mllpSummaryRows } from '/js/modules/tentabus/mllp-bridge.js';
import '/js/components/tf-window.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-alert.js';

const { TB } = M;
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const STEPS = ['kind', 'connection', 'routes', 'access', 'summary', 'created'];
const JOURNAL_STEPS = { postgres: ['kind', 'connection', 'table', 'summary', 'created'], sqlite: ['kind', 'table', 'summary', 'created'] };
const MLLP_STEPS = ['kind', 'connection', 'messages', 'summary', 'created'];
/** What the "table" step checks; the rest of a PostgreSQL journal is checked on "connection". */
const TABLE_FIELDS = ['table', 'retentionDays', 'maxFileMb'];

/**
 * Opens the wizard. `api` = `bridge-api.js`; `kinds` = `bridge_kinds` of the
 * capabilities; `topics` = names of the user topics a route can name and
 * `hl7Topics` = the ones of them for HL7 v2 messages;
 * `topicEnvironment(name)` = a topic's environment and `nodeEnvironment` = this
 * node's, which the new bridge takes (a topic of another one is warned about);
 * `existingNames` = bridges that exist; `blockers` = the list's blockers (a
 * node that cannot run a bridge). `onCreated(detail)` runs when the bridge
 * exists (the list reloads); `onOpen(detail)` opens its page.
 */
export function openBridgeWizard({ instanceLabel, api, kinds, topics, hl7Topics = [], topicEnvironment = null, nodeEnvironment = '', existingNames, blockers = [], nodeName = (id) => id, describeError, onCreated, onOpen, onHiding, initialKind = null, call = null, instanceId = () => '' }) {
  const firstKind = initialKind && (kinds || []).includes(initialKind) ? initialKind : (kinds || []).includes('mqtt') ? 'mqtt' : (kinds || [])[0] || 'mqtt';
  const draft = {
    kind: firstKind,
    name: '',
    connection: M.newConnectionDraft(firstKind),
    routes: [],
    routeDraft: firstRoute(firstKind),
    visibility: 'everyone',
  };
  const st = { step: 0, editing: null, busy: false, error: '', nameTouched: false, test: null, created: null, secretFault: false, discard: false, testTurn: 0 };
  const blocked = M.blockingBlockers(blockers);

  const win = document.createElement('tf-window');
  win.className = 'tb-window tb-creator tb-bridge-window';
  win.setAttribute('title', TB('wizard.title'));
  win.setAttribute('icon', 'network');
  win.setAttribute('buttons', 'close');
  win.setAttribute('modal', '');
  win.setAttribute('draggable', '');
  win.setAttribute('width', '820');
  win.setAttribute('min-width', '360');
  win.setAttribute('initial-x', 'center');
  win.setAttribute('initial-y', 'center');

  // A hospital system has one route, whose direction follows from who connects; a new connection waits for the other side.
  function firstRoute(kind) { return M.newRouteDraft(kind === 'mllp' ? 'in' : 'out', kind); }
  const nameProblem = () => M.bridgeNameProblem(draft.name, existingNames);
  const wireRoutes = () => (mllp() ? M.routesFromDraft(draft.routeDraft) : draft.routes.flatMap((r) => r.wire));
  // Only MQTT has a protocol version, and the loop rules of AMQP and Kafka do not look at one.
  const versionNow = () => (draft.kind === 'mqtt' ? draft.connection.version : undefined);
  const loop = () => M.routeLoop(wireRoutes().map(M.asStored), versionNow());
  const connProblems = () => M.connectionProblems(draft.connection);
  const journal = () => draft.kind === 'message_log';
  const mllp = () => draft.kind === 'mllp';
  const steps = () => (journal() ? JOURNAL_STEPS[draft.connection.backend] : mllp() ? MLLP_STEPS : STEPS);
  const stepName = () => steps()[st.step];
  const problemsOn = (name) => {
    const found = Object.keys(connProblems());
    return found.filter((field) => (name === 'table' ? TABLE_FIELDS.includes(field) : !journal() || !TABLE_FIELDS.includes(field)));
  };

  const canNext = () => {
    if (st.busy) return false;
    const name = stepName();
    if (name === 'kind') return !nameProblem() && (kinds || []).includes(draft.kind) && !blocked.length;
    if (name === 'connection') return !problemsOn(name).length && (draft.connection.security !== 'off' || draft.connection.confirmPlain);
    if (name === 'routes') return draft.routes.length > 0 && !loop() && !st.editing;
    if (name === 'messages') return !Object.keys(M.routeProblems(draft.routeDraft, { topics: hl7Topics })).length;
    if (name === 'table') return !problemsOn(name).length;
    return true;
  };

  const header = () => `
    <div class="install-header">
      <div class="big-ico">${sprite(journal() ? 'database' : mllp() ? 'building' : 'network')}</div>
      <div class="install-header-meta">
        <h1><span class="mono">${escapeHtml(draft.name || TB('wizard.heading_placeholder'))}</span> <span class="version">${escapeHtml(TB('wizard.instance_tag', { name: instanceLabel }))}</span></h1>
        <div class="sub">${escapeHtml(TB(journal() ? 'journal.wizard_sub' : 'wizard.sub'))}</div>
      </div>
    </div>
    <div class="install-progress">${steps().map((s, i) => `<div class="install-step ${i === st.step ? 'active' : i < st.step ? 'done' : ''}"><span class="num">${i < st.step ? sprite('check') : i + 1}</span><span class="label">${escapeHtml(TB(s === 'table' && draft.connection.backend === 'sqlite' ? 'wizard.step_file' : `wizard.step_${s}`))}</span></div>`).join('')}</div>`;

  const heading = (key) => `<h2 class="wizard-section-title">${escapeHtml(TB(`${key}_title`))}</h2><p class="wizard-section-sub">${escapeHtml(TB(`${key}_sub`))}</p>`;
  const title = (key) => heading(`wizard.${key}`);
  // What only the first step of a kind asks for.
  const kindQuestion = () => (journal() ? backendCardsHtml(draft.connection) : mllp() ? roleCardsHtml(draft.connection) : '');
  const keyInfo = () => (journal() ? ['journal.key_info_a', 'journal.key_info_b'] : ['wizard.key_info_a', mllp() ? 'mllp.key_info_b' : 'wizard.key_info_b']);

  const blockerAlert = () => (blocked.length
    ? `<tf-alert tone="warning" title="${escapeAttr(TB('list.blocked_title'))}" message="${escapeAttr(`${blocked.map((b) => M.blockerLine(b, nodeName)).join(' ')} ${TB('list.blocked_text')}`)}"></tf-alert>`
    : '');

  const stepKind = () => `
    ${title('kind')}
    ${blockerAlert()}
    ${kindCardsHtml(draft.kind, kinds)}
    ${kindQuestion()}
    <div class="tb-name-field"><tf-input data-role="name" label="${escapeAttr(TB('wizard.name'))}" hint="${escapeAttr(TB('wizard.name_hint'))}" value="${escapeAttr(draft.name)}" maxlength="${M.BRIDGE_NAME_MAX}" autocomplete="off" spellcheck="false"></tf-input></div>
    <div class="tb-will-happen">${sprite('key')}<div>${escapeHtml(TB(keyInfo()[0]))}<b class="mono" data-role="key-name">${escapeHtml(draft.name || TB('wizard.heading_placeholder'))}</b>${escapeHtml(TB(keyInfo()[1]))}</div></div>`;

  const stepTable = () => `
    <h2 class="wizard-section-title">${escapeHtml(TB(draft.connection.backend === 'sqlite' ? 'journal.file_title' : 'journal.table_title'))}</h2>
    <p class="wizard-section-sub">${escapeHtml(TB(draft.connection.backend === 'sqlite' ? 'journal.file_sub' : 'journal.table_sub'))}</p>
    ${tableFieldsHtml(draft.connection)}`;

  const stepConnection = () => `
    ${mllp() ? heading(`mllp.${draft.connection.role}`) : title('connection')}
    ${connectionFieldsHtml(draft.connection)}
    <div class="tb-test-row"><tf-button variant="secondary" icon="refresh" data-act="test">${escapeHtml(TB('wizard.test'))}</tf-button> <span class="muted">${escapeHtml(TB('wizard.test_hint'))}</span></div>
    <div data-role="test-result"></div>`;

  const stepMessages = () => `
    ${heading(`mllp.messages_${draft.connection.role}`)}
    <div class="stack" data-role="message-form">${messageFieldsHtml(draft.routeDraft, { topics: hl7Topics })}</div>`;

  const arrowOf = (d) => (d === 'in' ? '←' : d === 'out' ? '→' : '↔');
  const placeOf = (r) => M.routeDraftPlace(r.draft);
  const routeListHtml = () => (draft.routes.length
    ? `<table class="tb-rights tb-table--cards"><thead><tr><th>${escapeHtml(TB('list.col_direction'))}</th><th>${escapeHtml(TB('route.topic'))}</th><th>${escapeHtml(TB('route.place'))}</th><th></th></tr></thead>
      <tbody>${draft.routes.map((r, i) => `<tr><td>${escapeHtml(TB(`route.dir_${r.draft.direction}`))}</td><td class="mono">${escapeHtml(r.draft.topic)}</td><td class="mono">${escapeHtml(placeOf(r))}</td>
        <td class="tb-row-actions"><tf-button variant="secondary" size="sm" data-edit="${i}" ${st.editing ? 'disabled' : ''}>${escapeHtml(TB('routes.edit'))}</tf-button> <tf-button variant="ghost" size="sm" data-remove="${i}" aria-label="${escapeAttr(TB('wizard.route_remove'))}">${escapeHtml(TB('routes.remove'))}</tf-button></td></tr>`).join('')}</tbody></table>`
    : `<div class="muted">${escapeHtml(TB('wizard.routes_none'))}</div>`);

  const stepRoutes = () => `
    ${title('routes')}
    <div data-role="route-list">${routeListHtml()}</div>
    <div data-role="loop-error">${loop() ? `<tf-alert tone="danger" title="${escapeAttr(TB('route.loop_title'))}" message="${escapeAttr(TB(draft.kind === 'kafka' ? 'route.loop_text_kafka' : 'route.loop_text'))}"></tf-alert>` : ''}</div>
    <div class="section-card"><div class="section-card-head"><div class="title">${escapeHtml(TB(st.editing ? 'wizard.route_change_title' : 'wizard.route_add_title'))}</div></div>
      <div class="stack" data-role="route-form">${routeFieldsHtml(draft.routeDraft)}</div>
      <div data-role="route-lack" aria-live="polite"></div>
      <div class="tb-form-actions">${st.editing ? `<tf-button variant="ghost" data-act="route-cancel">${escapeHtml(TB('wizard.route_cancel_edit'))}</tf-button> ` : ''}<tf-button variant="secondary" icon="${st.editing ? 'check' : 'plus'}" data-act="route-add" disabled>${escapeHtml(TB(st.editing ? 'wizard.route_save' : 'wizard.route_add'))}</tf-button>${draft.kind !== 'mqtt' ? ` <tf-button variant="ghost" icon="refresh" data-act="probe" ${draft.routes.length && !st.editing ? '' : 'disabled'}>${escapeHtml(TB('wizard.probe'))}</tf-button>` : ''}</div>
      <div data-role="probe-result"></div>
    </div>`;

  const visibilityHtml = () => `
    <div class="wizard-section-sub">${escapeHtml(TB('wizard.vis_title'))}</div>
    <tf-radio-group cards data-role="visibility" name="tb-br-visibility" value="${escapeAttr(draft.visibility)}" aria-label="${escapeAttr(TB('wizard.vis_title'))}">
      ${['everyone', 'own'].map((v) => `<tf-radio card value="${v}"><div><div class="tb-rc-name">${escapeHtml(TB(`wizard.vis.${v}`))}</div><div class="tb-rc-sub">${escapeHtml(TB(`wizard.vis.${v}_desc`))}</div></div></tf-radio>`).join('')}
    </tf-radio-group>`;

  const rightsText = (r) => [r.read ? TB('integ.access.reads') : '', r.write ? TB('integ.access.writes') : ''].filter(Boolean).join(' + ');

  const stepAccess = () => {
    const rights = M.rightsOf(wireRoutes());
    const outs = M.outTopics(wireRoutes());
    return `
    ${title('access')}
    ${outs.length ? visibilityHtml() : ''}
    <div class="section-card"><table class="tb-rights tb-table--cards"><thead><tr><th>${escapeHtml(TB('access.col_topic'))}</th><th>${escapeHtml(TB('access.col_read'))}</th><th>${escapeHtml(TB('access.col_write'))}</th><th>${escapeHtml(TB('access.col_sees'))}</th></tr></thead>
      <tbody>${rights.map((r) => `<tr><td class="mono">${escapeHtml(r.topic)}</td><td>${r.read ? '✓' : '-'}</td><td>${r.write ? '✓' : '-'}</td><td>${escapeHtml(TB(r.read ? (draft.visibility === 'own' ? 'wizard.vis_sees_own' : 'access.sees_policy') : 'access.sees_none'))}</td></tr>`).join('')}</tbody></table></div>
    <tf-alert tone="info" title="${escapeAttr(TB('access.key_title'))}" message="${escapeAttr(TB('access.key_text'))}"></tf-alert>
    ${outs.length ? `<tf-alert tone="warning" title="${escapeAttr(TB('access.hiding_title'))}" message="${escapeAttr(TB('access.hiding_text', { topics: outs.join(', ') }))}"></tf-alert>` : ''}`;
  };

  const journalSummary = () => {
    const c = draft.connection;
    const sqlite = c.backend === 'sqlite';
    const rows = [
      [TB('summary.name'), draft.name],
      [TB('summary.kind'), M.kindLabel(draft.kind)],
      ...(sqlite
        ? [[TB('journal.file_label'), journalFile()], [TB('journal.max_file'), `${c.maxFileMb} MB`]]
        : [
          [TB('summary.address'), TB('journal.summary_address', { address: M.draftAddresses(c).join(', '), database: c.database, user: c.username })],
          [TB('summary.security'), TB(`form.security_${c.security}`)],
          [TB('journal.table'), TB(`journal.summary_table_${c.schemaMode}`, { table: `${c.schema}.${c.table}` })],
        ]),
      [TB('journal.retention'), TB('journal.days', { count: c.retentionDays, n: Number(c.retentionDays) })],
      [TB('summary.key'), TB('journal.summary_key', { name: draft.name })],
      [TB('summary.state'), TB('summary.state_paused')],
    ];
    return `
    ${title('summary')}
    <div class="tb-will-happen">${sprite('info')}<div><b>${escapeHtml(TB('summary.will_happen'))}</b> ${escapeHtml(TB(sqlite ? 'journal.will_sqlite' : 'journal.will_postgres', { name: draft.name }))}</div></div>
    <div class="tb-kv-grid">${rows.map(([k, v]) => `<div class="k">${escapeHtml(k)}</div><div class="v">${escapeHtml(v)}</div>`).join('')}</div>
    <div class="muted">${escapeHtml(TB('summary.audit_note'))}</div>`;
  };

  const leavesAlert = (outs) => (outs.length ? `<tf-alert tone="warning" title="${escapeAttr(TB('summary.leaves_title'))}" message="${escapeAttr(TB('summary.leaves_text', { topics: outs.join(', '), host: M.draftAddresses(draft.connection).join(', ') }))}"></tf-alert>` : '');

  const mllpSummary = () => {
    const rows = [
      [TB('summary.name'), draft.name],
      [TB('summary.kind'), M.kindLabel(draft.kind)],
      ...mllpSummaryRows(draft.connection, draft.routeDraft),
      [TB('summary.key'), TB('summary.key_value', { name: draft.name })],
      [TB('summary.state'), TB('summary.state_paused')],
    ];
    return `
    ${title('summary')}
    <div class="tb-will-happen">${sprite('info')}<div><b>${escapeHtml(TB('summary.will_happen'))}</b> ${escapeHtml(TB(`mllp.will_${draft.connection.role}`))}</div></div>
    <div class="tb-kv-grid">${rows.map(([k, v]) => `<div class="k">${escapeHtml(k)}</div><div class="v">${escapeHtml(v)}</div>`).join('')}</div>
    ${leavesAlert(M.outTopics(wireRoutes()))}
    <div class="muted">${escapeHtml(TB('summary.audit_note'))}</div>`;
  };

  const stepSummary = () => {
    if (journal()) return journalSummary();
    if (mllp()) return mllpSummary();
    const c = draft.connection;
    const rights = M.rightsOf(wireRoutes());
    const outs = M.outTopics(wireRoutes());
    const rows = [
      [TB('summary.name'), draft.name],
      [TB('summary.kind'), M.kindLabel(draft.kind)],
      [TB('summary.address'), [M.draftAddresses(c).join(', '), draft.kind === 'amqp' ? c.vhost : draft.kind === 'mqtt' ? TB(`form.version_${c.version}`) : '', TB(`form.security_${c.security}`)].filter(Boolean).join(' · ')],
      [TB('summary.login'), M.loginText(c)],
      [TB('summary.routes'), draft.routes.map((r) => `${r.draft.direction === 'in' ? '↓' : r.draft.direction === 'out' ? '↑' : '↕'} ${r.draft.topic} ${arrowOf(r.draft.direction)} ${placeOf(r)}`).join('\n')],
      [TB('summary.key'), TB('summary.key_value', { name: draft.name })],
      [TB('summary.rights'), rights.map((r) => `${r.topic}: ${rightsText(r)}`).join('\n')],
      [TB('summary.visibility'), outs.length ? TB(`summary.visibility_${draft.visibility}`) : TB('summary.visibility_none')],
      [TB('summary.state'), TB('summary.state_paused')],
    ];
    return `
    ${title('summary')}
    <div class="tb-will-happen">${sprite('info')}<div><b>${escapeHtml(TB('summary.will_happen'))}</b> ${escapeHtml(TB('summary.will_text'))}</div></div>
    <div class="tb-kv-grid">${rows.map(([k, v]) => `<div class="k">${escapeHtml(k)}</div><div class="v">${escapeHtml(v)}</div>`).join('')}</div>
    ${leavesAlert(outs)}
    <div class="muted">${escapeHtml(TB('summary.audit_note'))}</div>`;
  };

  const stepCreated = () => `
    <div class="tb-created">
      <div class="big-ico ok">${sprite('check')}</div>
      <h2 class="wizard-section-title">${escapeHtml(TB('created.title', { name: draft.name }))}</h2>
      <p class="wizard-section-sub">${escapeHtml(mllp() ? TB(`mllp.created_${draft.connection.role}`, { address: M.draftAddresses(draft.connection).join(', ') }) : TB(journal() ? 'journal.created_sub' : 'created.sub'))}</p>
      ${st.secretFault ? `<tf-alert tone="warning" title="${escapeAttr(TB('created.secret_fault_title'))}" message="${escapeAttr(TB('created.secret_fault_text'))}"></tf-alert>` : ''}
      <div class="tb-will-happen">${sprite('info')}<div>${escapeHtml(TB('created.paused'))}</div></div>
      ${journal() ? `<div class="tb-will-happen">${sprite('database')}<div>${escapeHtml(TB('journal.created_next'))}</div></div>` : ''}
      ${draft.visibility === 'own' && M.outTopics(wireRoutes()).length ? `<div class="tb-will-happen">${sprite('shield')}<div>${escapeHtml(TB('created.hiding_text'))} <tf-button variant="secondary" size="sm" data-act="hiding">${escapeHtml(TB('created.hiding'))}</tf-button></div></div>` : ''}
    </div>`;

  const bodies = { kind: stepKind, connection: stepConnection, routes: stepRoutes, access: stepAccess, table: stepTable, messages: stepMessages, summary: stepSummary, created: stepCreated };

  const footer = () => {
    if (stepName() === 'created') {
      return `
      <tf-button variant="ghost" data-act="close">${escapeHtml(TB('created.close'))}</tf-button>
      <tf-button variant="secondary" data-act="open" ${st.busy ? 'disabled' : ''}>${escapeHtml(TB('created.open'))}</tf-button>
      <tf-button variant="primary" icon="play" data-act="enable" ${st.busy ? 'disabled' : ''}>${escapeHtml(TB('created.enable'))}</tf-button>`;
    }
    const last = stepName() === 'summary';
    return `
      ${stepName() === 'connection' ? `<span class="tb-foot-note tb-warn-text" role="status" data-role="test-warn" ${testFailed() ? '' : 'hidden'}>${sprite('alert')}${escapeHtml(TB('wizard.test_failed_warn'))}</span>` : ''}
      <tf-button variant="ghost" data-act="cancel" ${st.busy ? 'disabled' : ''}>${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button variant="ghost" icon="chevron-left" data-act="back" ${st.step === 0 || st.busy ? 'disabled' : ''}>${escapeHtml(I18n.t('common.back'))}</tf-button>
      <tf-button variant="primary" ${last ? 'icon="check"' : 'trailing-icon="chevron-right"'} data-act="next" ${canNext() ? '' : 'disabled'}>${escapeHtml(last ? TB('wizard.create') : I18n.t('common.next'))}</tf-button>`;
  };

  // The bridge is created paused, so a failed test does not stop "Dalej"; the line next to it says the test did not pass.
  const testFailed = () => Boolean(st.test) && st.test.ok === false;
  const syncTestWarn = () => {
    const warn = win.querySelector('[data-role="test-warn"]');
    if (warn) warn.hidden = !testFailed();
  };

  const syncNext = () => {
    syncTestWarn();
    const btn = win.querySelector('[data-act="next"]');
    if (!btn) return;
    btn.toggleAttribute('disabled', !canNext());
    win.querySelector('[data-role="discard"]').hidden = true;
    st.discard = false;
  };

  const draw = () => {
    win.innerHTML = `
      <div slot="body">
        ${header()}
        <div class="install-step-body">${bodies[stepName()]()}</div>
        <div class="tb-window-error" role="alert" data-role="error" ${st.error ? '' : 'hidden'}>${sprite('alert')}<span>${escapeHtml(st.error)}</span></div>
        <div class="tb-window-error" role="alert" data-role="discard" ${st.discard ? '' : 'hidden'}>${sprite('alert')}<span>${escapeHtml(T('settings.discard_confirm'))}</span></div>
      </div>
      <div slot="footer">${footer()}</div>`;
    labelCells(win);
    wire();
  };

  // The connection and the routes are made of the fields of one kind: another kind starts them over.
  function chooseKind(kind) {
    if (kind === draft.kind) return;
    draft.kind = kind;
    draft.connection = M.newConnectionDraft(kind);
    draft.routes = [];
    draft.routeDraft = firstRoute(kind);
    st.editing = null;
    st.test = null;
  }

  // An address and certificates typed for one direction mean something else in the other.
  function chooseRole(role) {
    if (role === draft.connection.role) return;
    draft.connection = { ...M.newConnectionDraft('mllp'), role };
    draft.routeDraft = M.newRouteDraft(M.mllpDirection(draft.connection), 'mllp');
    st.test = null;
  }

  function wire() {
    const current = stepName();
    if (current === 'kind') {
      // Another kind has other fields below the cards and other steps in the rail.
      win.querySelector('[data-role="kind"]')?.addEventListener('change', (e) => { chooseKind(e.detail.value); draw(); });
      win.querySelector('[data-role="backend"]')?.addEventListener('change', (e) => { draft.connection.backend = e.detail.value; st.test = null; draw(); });
      win.querySelector('[data-role="mllp-role"]')?.addEventListener('change', (e) => chooseRole(e.detail.value));
      const name = win.querySelector('[data-role="name"]');
      const read = () => {
        draft.name = name.value.trim();
        st.nameTouched = true;
        const problem = nameProblem();
        if (problem && problem !== 'empty') name.setAttribute('error', TB(`wizard.name_${problem}`));
        else name.removeAttribute('error');
        const h = win.querySelector('.install-header .mono');
        if (h) h.textContent = draft.name || TB('wizard.heading_placeholder');
        const k = win.querySelector('[data-role="key-name"]');
        if (k) k.textContent = draft.name || TB('wizard.heading_placeholder');
        syncNext();
      };
      name.addEventListener('input', read);
      name.addEventListener('change', read);
      name.addEventListener('keydown', (e) => { if (e.key === 'Enter' && canNext()) advance(); });
    } else if (current === 'table') {
      wireTableFields(win.querySelector('.install-step-body'), draft.connection, {
        onChange: syncNext,
        onScript: () => openScriptWindow({ call, instanceId: instanceId(), schema: draft.connection.schema, table: draft.connection.table, role: draft.connection.username, describeError }),
      });
    } else if (current === 'messages') {
      wireMessageFields(win.querySelector('[data-role="message-form"]'), draft.routeDraft, { topics: hl7Topics, topicEnvironment, environment: () => nodeEnvironment, onChange: syncNext });
    } else if (current === 'connection') {
      const form = win.querySelector('.install-step-body');
      // A result shown for the connection as it was says nothing about the one that is typed now: it goes with the first change.
      wireConnectionFields(form, draft.connection, { portFollowsSecurity: true, onChange: () => { clearTest(); syncNext(); } });
    } else if (current === 'access') {
      win.querySelector('[data-role="visibility"]')?.addEventListener('change', (e) => { draft.visibility = e.detail.value; draw(); });
    } else if (current === 'routes') {
      const formRoot = win.querySelector('[data-role="route-form"]');
      const addBtn = win.querySelector('[data-act="route-add"]');
      const lackEl = win.querySelector('[data-role="route-lack"]');
      // Why "Dodaj trasę" waits: a loop with a route already added, or the first thing the form still lacks.
      const lack = () => {
        const version = versionNow();
        if (!M.draftLoop(draft.routeDraft, version) && M.routeLoop([...wireRoutes(), ...M.routesFromDraft(draft.routeDraft)].map(M.asStored), version)) return { kind: 'loop' };
        const d = draft.routeDraft;
        const started = d.topic || (d.kind === 'amqp' ? d.exchange || d.routingKey || d.queue : d.place || d.filters);
        const problems = fields.problems();
        const first = M.routeFieldNames(d.kind).find((name) => problems[name]);
        return first && started ? { kind: 'field', name: first, code: problems[first] } : null;
      };
      const paintLack = () => {
        const why = lack();
        const html = !why ? '' : why.kind === 'loop'
          ? `<tf-alert tone="warning" title="${escapeAttr(TB('route.loop_title'))}" message="${escapeAttr(TB(draft.kind === 'kafka' ? 'route.loop_cross_text_kafka' : 'route.loop_cross_text'))}"></tf-alert>`
          : `<div class="muted">${sprite('info')} ${escapeHtml(M.routeLackText(draft.routeDraft, why.name, why.code))}</div>`;
        if (lackEl.__html !== html) { lackEl.__html = html; lackEl.innerHTML = html; }
      };
      const routeAddable = () => Object.keys(fields.problems()).length === 0 && lack()?.kind !== 'loop' && !M.draftLoop(draft.routeDraft, versionNow());
      const fields = wireRouteFields(formRoot, draft.routeDraft, {
        topics,
        topicEnvironment,
        environment: () => nodeEnvironment,
        queues: () => draft.routes.filter((r) => r.draft.direction !== 'out').map((r) => String(r.draft.queue).trim()),
        version: versionNow,
        onChange: () => { addBtn.toggleAttribute('disabled', !routeAddable()); paintLack(); if (st.error === TB('wizard.route_pending')) showError(''); },
      });
      addBtn.toggleAttribute('disabled', !routeAddable());
      paintLack();
      addBtn.addEventListener('click', () => {
        if (!routeAddable()) { fields.touch(); paintLack(); return; }
        const entry = { draft: { ...draft.routeDraft }, wire: M.routesFromDraft(draft.routeDraft) };
        draft.routes.splice(st.editing ? st.editing.index : draft.routes.length, 0, entry);
        st.editing = null;
        draft.routeDraft = M.newRouteDraft(entry.draft.direction, draft.kind);
        draw();
      });
      win.querySelector('[data-act="route-cancel"]')?.addEventListener('click', () => {
        if (st.editing) draft.routes.splice(st.editing.index, 0, st.editing.route);
        st.editing = null;
        draft.routeDraft = M.newRouteDraft('out', draft.kind);
        draw();
      });
      win.querySelectorAll('[data-remove]').forEach((b) => b.addEventListener('click', () => { draft.routes.splice(Number(b.dataset.remove), 1); draw(); }));
      // "Zmień" takes the route out of the list into the form; "Anuluj zmianę" puts it back where it was.
      win.querySelectorAll('[data-edit]').forEach((b) => b.addEventListener('click', () => {
        const at = Number(b.dataset.edit);
        const [route] = draft.routes.splice(at, 1);
        st.editing = { index: at, route };
        draft.routeDraft = { ...route.draft };
        draw();
      }));
    }
  }

  const showError = (text) => {
    st.error = text;
    const el = win.querySelector('[data-role="error"]');
    if (!el) return;
    el.querySelector('span').textContent = text;
    el.hidden = !text;
  };

  const advance = async () => {
    if (!canNext()) return;
    st.error = '';
    // What is typed in the route form and not added yet would be lost: it is said, not dropped.
    if (stepName() === 'routes' && M.routeDraftStarted(draft.routeDraft)) { showError(TB('wizard.route_pending')); return; }
    if (stepName() !== 'summary') { st.step += 1; draw(); return; }
    await create();
  };

  async function create() {
    st.busy = true;
    draw();
    const c = draft.connection;
    try {
      const config = M.buildCreateConfig({ name: draft.name, kind: draft.kind, connection: c, routes: wireRoutes() });
      const bridge = await api.create(config, M.isUnencrypted(c) && c.confirmPlain);
      st.created = bridge;
      for (const secret of M.draftSecrets(c)) {
        try { await api.secretSet(bridge.bridgeId, secret.name, secret.value); } catch { st.secretFault = true; }
      }
      c.secrets = { password: '', clientKeyPem: '', clientKeyPassword: '' };
      st.step = steps().length - 1;
      onCreated?.(bridge);
    } catch (err) {
      st.error = describeError(err);
    }
    st.busy = false;
    draw();
  }

  // Forgets the shown test result, and any test still on its way (it was asked about the connection as it was).
  const clearTest = () => {
    st.testTurn += 1;
    st.test = null;
    const out = win.querySelector('[data-role="test-result"]');
    if (out) out.textContent = '';
  };

  const runTest = async () => {
    const out = win.querySelector('[data-role="test-result"]');
    const c = draft.connection;
    const lacking = Object.keys(connProblems());
    if (lacking.length) {
      // Say what is missing: a client certificate is not an address or a login.
      const cert = lacking.filter((k) => k === 'cert' || k === 'clientKey').length;
      out.textContent = TB(mllp() ? 'mllp.test_incomplete' : cert === 0 ? 'wizard.test_incomplete' : cert === lacking.length ? 'wizard.test_incomplete_cert' : 'wizard.test_incomplete_all');
      return;
    }
    out.textContent = TB('wizard.testing');
    const mine = ++st.testTurn;
    const config = M.buildCreateConfig({ name: draft.name, kind: draft.kind, connection: c, routes: [] });
    try {
      const result = await api.test({ draft: config, secrets: M.draftSecrets(c) });
      if (mine !== st.testTurn) return;
      st.test = result;
      out.innerHTML = renderTestResult(result, [], draft.kind);
      labelCells(out);
      syncTestWarn();
    } catch (err) {
      if (mine === st.testTurn) out.textContent = describeError(err);
    }
  };

  // The destinations of the routes added so far (an exchange or a queue the other system must have), asked of the other system.
  const runProbe = async () => {
    const out = win.querySelector('[data-role="probe-result"]');
    const c = draft.connection;
    out.textContent = TB('wizard.testing');
    // The routes have no id yet (the server gives one at the create): the test gets stable ones so that a failure can name its route.
    const probed = wireRoutes().map((r, i) => ({ ...r, routeId: `00000000-0000-4000-8000-${String(i + 1).padStart(12, '0')}` }));
    const config = M.buildCreateConfig({ name: draft.name, kind: draft.kind, connection: c, routes: probed });
    try {
      out.innerHTML = renderTestResult(await api.test({ draft: config, secrets: M.draftSecrets(c) }), probed, draft.kind);
      labelCells(out);
    } catch (err) {
      out.textContent = describeError(err);
    }
  };

  const dirty = () => st.step > 0 && stepName() !== 'created';
  const requestClose = () => {
    if (st.busy) return;
    if (dirty() && !st.discard) { st.discard = true; draw(); return; }
    win.close(true);
  };

  win.addEventListener('close-request', (e) => {
    if (st.busy) { e.preventDefault(); return; }
    if (dirty() && !st.discard) { e.preventDefault(); st.discard = true; draw(); }
  });
  win.addEventListener('click', async (e) => {
    const btn = e.target.closest('[data-act]');
    if (!btn || btn.hasAttribute('disabled')) return;
    switch (btn.dataset.act) {
      case 'cancel': requestClose(); break;
      case 'close': win.close(true); break;
      case 'back': st.error = ''; st.step -= 1; draw(); break;
      case 'next': await advance(); break;
      case 'test': await runTest(); break;
      case 'probe': await runProbe(); break;
      case 'open': win.close(true); onOpen?.(st.created); break;
      case 'hiding': win.close(true); onHiding?.(M.outTopics(wireRoutes())[0], st.created); break;
      case 'enable':
        st.busy = true; draw();
        try { st.created = await api.setEnabled(st.created.bridgeId, true); win.close(true); onCreated?.(st.created); onOpen?.(st.created); } catch (err) { st.error = describeError(err); st.busy = false; draw(); }
        break;
      default: break;
    }
  });
  document.body.appendChild(win);
  draw();
  return win;
}
