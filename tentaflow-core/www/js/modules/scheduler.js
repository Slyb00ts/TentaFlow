// =============================================================================
// File: modules/scheduler.js
// Description: Scheduler screen: flows and addon actions the server starts at
//              set times. The list first; one schedule on a page of its own
//              (`#/scheduler?job=<id>`, `?new=1`, `?flow=<id>`) with what it
//              starts, when, and its last runs. Every server shows every
//              schedule, but only the one it belongs to starts it and has its
//              runs. The server refuses with a code (`scheduler.error.<code>`).
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { failureReason } from '/js/lib/failure-reason.js';
import { lockForReaders, readsOnly } from '/js/lib/read-only.js';
import { blockTypeName } from '/js/lib/run-events.js';
import {
  inWeekOrder, LAST_SAFE_DAY, moment, NEW_TIMES, ownZone, ruleOf, timesInWords, timesOf, UNITS, weekdayName, WHENS,
} from '/js/modules/scheduler/times.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-input.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-toggle.js';

const T = (key, params) => I18n.t(`scheduler.${key}`, params);

// The kinds of things a schedule starts (scheduler/action.rs), in the order the page offers them.
const FLOW = 'flow';
const ADDON = 'addon_action';
const KINDS = [FLOW, ADDON];
const FIELDS = 'tf-input, tf-select, tf-toggle, tf-checkbox, tf-segmented';

const RUNS_SHOWN = 20;
const POLL_MS = 3000;
/** How soon a run that starts by itself shows on a page left open. */
const LOOK_AGAIN_MS = 10_000;
const PREVIEW_PAUSE_MS = 250;
// A start this long after its time is worth a word: the server was off or busy.
const LATE_MS = 2 * 60 * 1000;
const DEFAULT_LIMIT_MINUTES = 30;

const STATUS = {
  running: 'info', success: 'ok', failed: 'err', timeout: 'err', interrupted: 'warn', skipped: 'neutral',
};

let jobs = [];
let choices = [];
// The schedule on its page: a stored one, or a blank one without an id. Null shows the list.
let open = null;
let root = null;
let timer = 0;

// Which field of the page a refusal of the server is about.
const FIELD_OF = {
  name: 'name', input: 'data', flow: 'flow', action: 'action', rule: 'when', past: 'at', flow_gone: 'flow', flow_off: 'flow', no_right: 'flow',
};

const codeOf = (text) => /^scheduler\.([a-z_]+)$/.exec(String(text ?? '').trim())?.[1] ?? '';

/** Why the server refused, or why a run failed, in words. */
export function scheduleErrorText(text) {
  const code = codeOf(text);
  return code ? T(`error.${code}`) : String(text ?? '');
}

const isSystem = (job) => job.created_by_user_id === 'system';

const targetOf = (job) => choices.find((choice) => choice.target_type === job.target_type
  && choice.addon_id === job.target_addon_id && choice.action_id === job.target_action_id);

function targetName(job) {
  if (job.target_type === ADDON) return `${job.target_addon_id}: ${job.target_action_id}`;
  if (job.target_type === FLOW) return targetOf(job)?.display_name ?? T('flow_missing');
  return T('kind_unknown');
}

const statusChip = (run) => ({ status: STATUS[run.status] ?? 'neutral', label: T(`run_status_${run.status}`) });

async function read() {
  const [list, actions] = await Promise.all([
    ApiBinary.one('schedulerJobsListRequest').then((answer) => JSON.parse(answer.jobsJson)),
    ApiBinary.one('schedulerActionsListRequest').then((answer) => JSON.parse(answer.actionsJson)),
  ]);
  jobs = list;
  choices = actions;
}

const blank = (flowId) => {
  const flow = choices.find((choice) => choice.target_type === FLOW && choice.action_id === flowId);
  return {
    id: null, name: flow?.display_name ?? '', enabled: true, target_type: FLOW, target_addon_id: '',
    target_action_id: flow?.action_id ?? '', payload_json: 'null', timezone: ownZone(),
    max_runtime_seconds: DEFAULT_LIMIT_MINUTES * 60, runs_here: true,
  };
};

const SchedulerScreen = {
  get title() { return I18n.t('nav.scheduler'); },

  render() {
    return `<div class="scheduler" data-role="scheduler"></div>`;
  },

  async mount(params = {}) {
    root = document.querySelector('[data-role="scheduler"]');
    lockForReaders(root, FIELDS);
    try {
      await read();
    } catch (error) {
      console.error('[scheduler]', error);
      drawFailure(params);
      return;
    }
    if (params.job) open = jobs.find((job) => job.id === params.job) ?? null;
    else open = params.new || params.flow ? blank(params.flow) : null;
    if (open) drawPage();
    else drawList();
  },

  unmount() {
    clearTimeout(timer);
    root = null;
    open = null;
    jobs = [];
    choices = [];
  },
};

function drawFailure(params) {
  root.innerHTML = `<tf-alert tone="danger" title="${escapeAttr(T('load_failed'))}" message="${escapeAttr(T('load_failed_hint'))}">
    <div slot="actions"><tf-button size="sm" icon="refresh" data-act="reload">${escapeHtml(T('try_again'))}</tf-button></div></tf-alert>`;
  root.querySelector('[data-act="reload"]').addEventListener('click', () => SchedulerScreen.mount(params));
}

// ----- the list -----

function drawList() {
  root.classList.remove('is-page');
  const add = `<tf-button data-write variant="primary" icon="plus" data-act="add">${escapeHtml(T('new_job'))}</tf-button>`;
  root.innerHTML = `
    <div class="page-header">
      <div>
        <h1><svg class="icon"><use href="#i-clock"/></svg> ${escapeHtml(I18n.t('nav.scheduler'))}</h1>
        <div class="sub">${escapeHtml(T('subtitle'))}</div>
      </div>
      ${jobs.length ? `<div class="actions">${add}</div>` : ''}
    </div>
    <div class="card"><div class="card-body">${jobs.length ? `
      <tf-table variant="flush" data-role="jobs">
        <tf-column key="name" label="${escapeAttr(I18n.t('common.name'))}" renderer="html" fill width="24%"></tf-column>
        <tf-column key="target" label="${escapeAttr(T('col_target'))}" width="20%" hide-below="900"></tf-column>
        <tf-column key="times" label="${escapeAttr(T('col_times'))}"></tf-column>
        <tf-column key="next" label="${escapeAttr(T('col_next'))}" hide-below="720"></tf-column>
        <tf-column key="last" label="${escapeAttr(T('col_last'))}" renderer="chip"></tf-column>
      </tf-table>` : `
      <tf-empty-state icon="clock" title="${escapeAttr(T('empty'))}" message="${escapeAttr(T('empty_hint'))}">${add}</tf-empty-state>`}
    </div></div>`;
  root.querySelector('[data-act="add"]').addEventListener('click', () => Router.navigate('scheduler', { new: 1 }));
  const table = root.querySelector('[data-role="jobs"]');
  if (!table) return;
  table.rows = jobs.map((job) => ({
    id: job.id,
    name: `<div class="tf-table__cell-title" title="${escapeAttr(job.name)}">${escapeHtml(job.name)}</div>`,
    target: targetName(job), times: timesInWords(job), next: nextInWords(job), last: lastChip(job),
  }));
  table.addEventListener('row-click', (event) => {
    const id = event.detail?.row?.id;
    if (id) Router.navigate('scheduler', { job: id });
  });
}

function nextInWords(job) {
  if (!job.enabled) return T('off');
  // Only the server that starts it knows when.
  if (!job.runs_here) return T('on_server', { server: serverName(job) });
  return moment(job.next_run_at) || '-';
}

const serverName = (job) => job.node_name || T('server_unnamed');

function lastChip(job) {
  if (!job.runs_here) return { status: 'neutral', label: T('elsewhere') };
  return job.last_run ? statusChip(job.last_run) : { status: 'neutral', label: T('no_runs_yet') };
}

// ----- one schedule -----

const card = (title, body) => `
  <div class="card"><div class="card-header"><h3>${escapeHtml(title)}</h3></div><div class="card-body scheduler-body">${body}</div></div>`;

const option = (value, label, chosen) => `<option value="${escapeAttr(value)}"${String(value) === String(chosen) ? ' selected' : ''}>${escapeHtml(label)}</option>`;

const select = (field, label, options, chosen, hint = '') => `
  <tf-select data-f="${field}" label="${escapeAttr(label)}" value="${escapeAttr(chosen)}" ${hint ? `hint="${escapeAttr(hint)}"` : ''}>
    ${options.map(([value, text]) => option(value, text, chosen)).join('')}</tf-select>`;

function drawPage() {
  clearTimeout(timer);
  root.classList.add('is-page');
  const stored = !!open.id;
  const fixed = isSystem(open);
  root.innerHTML = `
    <div class="scheduler-head">
      <tf-button variant="ghost" size="sm" icon="chevron-left" data-act="back">${escapeHtml(T('back'))}</tf-button>
      <h1>${escapeHtml(stored ? open.name : T('new_job'))}</h1>
      ${stored ? `<div class="sub">${escapeHtml(headline(open))}</div>` : ''}
    </div>
    <div data-role="problem" aria-live="polite"></div>
    ${open.runs_here ? '' : `<tf-alert tone="info" title="${escapeAttr(T('other_server', { server: serverName(open) }))}" message="${escapeAttr(T('other_server_hint'))}">
      <div slot="actions"><tf-button data-write size="sm" variant="secondary" data-act="take-over">${escapeHtml(T('take_over'))}</tf-button></div></tf-alert>`}
    ${fixed ? `<tf-alert tone="info" message="${escapeAttr(T('system_hint'))}"></tf-alert>` : renderForm()}
    <div class="scheduler-actions">
      ${fixed ? '' : `<tf-button data-write variant="primary" icon="check" data-act="save">${escapeHtml(I18n.t('common.save'))}</tf-button>`}
      ${stored && open.runs_here ? `<tf-button data-write variant="secondary" icon="play" data-act="run">${escapeHtml(T('run_now'))}</tf-button>` : ''}
      ${stored ? `<tf-button data-write variant="ghost" icon="trash" data-act="delete">${escapeHtml(I18n.t('common.delete'))}</tf-button>` : ''}
    </div>
    ${stored && open.runs_here ? card(T('recent_runs'), `<div data-role="runs">${escapeHtml(I18n.t('common.loading'))}</div>`) : ''}`;
  bindPage();
}

function headline(job) {
  const next = job.enabled && job.runs_here && job.next_run_at ? T('next_run', { time: moment(job.next_run_at) }) : '';
  return [job.enabled ? timesInWords(job) : T('off'), next, job.author_name ? T('author', { name: job.author_name }) : ''].filter(Boolean).join(' · ');
}

function renderForm() {
  const times = open.id ? timesOf(open) : NEW_TIMES;
  const zones = Intl.supportedValuesOf('timeZone');
  if (open.timezone && !zones.includes(open.timezone)) zones.unshift(open.timezone);
  return `
    ${card(T('what'), `
      <tf-input data-f="name" label="${escapeAttr(I18n.t('common.name'))}" value="${escapeAttr(open.name)}" maxlength="128"></tf-input>
      <tf-segmented data-f="kind" size="md" value="${escapeAttr(open.target_type)}" label="${escapeAttr(T('kind'))}">
        ${KINDS.map((kind) => `<option value="${kind}">${escapeHtml(T(`kind_${kind}`))}</option>`).join('')}
      </tf-segmented>
      <div class="scheduler-body" data-role="target">${renderTarget(open.target_type)}</div>`)}
    ${card(T('when'), `
      ${select('when', T('repeat'), WHENS.map((when) => [when, T(`when_${when}`)]), times.when)}
      <div class="scheduler-body" data-role="times">${renderTimes(times)}</div>
      <div class="scheduler-preview" data-role="preview" aria-live="polite"></div>
      <tf-disclosure label="${escapeAttr(T('more'))}" data-role="more">
        <div class="scheduler-body">
          <div class="scheduler-toggle"><tf-toggle data-f="enabled" aria-label="${escapeAttr(T('enabled'))}" ${open.enabled ? 'checked' : ''}></tf-toggle>
            <div><div class="tf-label">${escapeHtml(T('enabled'))}</div><div class="form-hint">${escapeHtml(T('enabled_hint'))}</div></div></div>
          ${select('timezone', T('timezone'), zones.map((zone) => [zone, zone]), open.timezone, T('timezone_hint'))}
          <tf-input data-f="limit" type="number" min="1" max="1440" label="${escapeAttr(T('limit'))}" hint="${escapeAttr(T('limit_hint'))}"
            value="${escapeAttr(Math.max(1, Math.round(open.max_runtime_seconds / 60)))}"></tf-input>
        </div>
      </tf-disclosure>`)}`;
}

/** The data as the field shows it: a text as it is, anything else as JSON, nothing as an empty field. */
function dataText(job) {
  let value = null;
  try { value = JSON.parse(job.payload_json); } catch { /* shown as empty, the next save writes a proper one */ }
  if (value === null) return '';
  return typeof value === 'string' ? value : JSON.stringify(value, null, 2);
}

// The server keeps the data from whoever only reads, so an empty field would lie.
const dataField = (words, rows, own) => (readsOnly() ? '' : `
  <tf-input data-f="data" multiline rows="${rows}" label="${escapeAttr(T(words))}" hint="${escapeAttr(T(`${words}_hint`))}" value="${escapeAttr(own ? dataText(open) : '')}"></tf-input>`);

function renderTarget(kind) {
  const own = kind === open.target_type;
  if (kind === FLOW) {
    const flows = choices.filter((choice) => choice.target_type === FLOW).map((flow) => [flow.action_id, flow.display_name]);
    const chosen = own ? open.target_action_id : '';
    if (!flows.some(([id]) => id === chosen)) flows.unshift([chosen, chosen ? T('flow_missing') : T('pick_flow')]);
    return `
      ${select('flow', T('flow'), flows, chosen, T('flow_hint'))}
      ${dataField('flow_data', 4, own)}`;
  }
  const actions = choices.filter((choice) => choice.target_type === ADDON);
  if (!actions.length) return `<tf-alert tone="info" message="${escapeAttr(T('no_addon_actions'))}"></tf-alert>`;
  const chosen = own ? `${open.target_addon_id}::${open.target_action_id}` : '';
  const options = actions.map((action) => [`${action.addon_id}::${action.action_id}`, `${action.addon_id}: ${action.display_name}`]);
  if (!options.some(([value]) => value === chosen)) options.unshift([chosen, chosen ? chosen.replace('::', ': ') : T('pick_action')]);
  return `
    ${select('action', T('addon_action'), options, chosen)}
    <div class="form-hint" data-role="action-about"></div>
    ${dataField('action_data', 6, own)}`;
}

function renderTimes({ when, time, weekdays, day, count, unit, at }) {
  const hour = `<tf-input data-f="time" type="time" label="${escapeAttr(T('time'))}" value="${escapeAttr(time)}"></tf-input>`;
  if (when === 'once') return `<tf-input data-f="at" type="datetime-local" label="${escapeAttr(T('at'))}" value="${escapeAttr(at)}"></tf-input>`;
  if (when === 'every') {
    return `<div class="scheduler-pair">
      <tf-input data-f="count" type="number" min="1" label="${escapeAttr(T('every'))}" value="${escapeAttr(count)}"></tf-input>
      ${select('unit', T('unit'), [...new Set([unit, ...UNITS])].map((name) => [name, T(`unit_${name}`)]), unit)}</div>`;
  }
  if (when === 'weekly') {
    return `<div class="tf-input-group" data-f="weekdays" role="group" aria-label="${escapeAttr(T('weekdays'))}" tabindex="-1">
        <div class="tf-label">${escapeHtml(T('weekdays'))}</div>
        <div class="scheduler-days">${inWeekOrder([0, 1, 2, 3, 4, 5, 6]).map((weekday) => `
          <tf-checkbox data-weekday="${weekday}" label="${escapeAttr(weekdayName(weekday))}" ${weekdays.includes(weekday) ? 'checked' : ''}></tf-checkbox>`).join('')}</div>
      </div>${hour}`;
  }
  if (when === 'monthly') {
    return `${select('day', T('day'), Array.from({ length: 31 }, (_, index) => [index + 1, String(index + 1)]), day)}
      <div data-role="last-day">${renderLastDay(day)}</div>${hour}`;
  }
  return hour;
}

const renderLastDay = (day) => (day > LAST_SAFE_DAY ? `<tf-alert tone="info" message="${escapeAttr(T('last_day', { day }))}"></tf-alert>` : '');

function bindPage() {
  const at = (selector) => root?.querySelector(selector);
  const field = (name) => at(`[data-f="${name}"]`);

  const readTimes = () => ({
    when: field('when').value, time: field('time')?.value ?? '', day: Number(field('day')?.value ?? 1),
    count: Number(field('count')?.value), unit: field('unit')?.value, at: field('at')?.value ?? '',
    weekdays: [...root.querySelectorAll('[data-weekday]')].filter((el) => el.hasAttribute('checked')).map((el) => Number(el.dataset.weekday)),
  });

  const showProblem = (code, name = FIELD_OF[code]) => {
    const wrong = name && field(name);
    if (wrong?.closest('tf-disclosure')) at('[data-role="more"]').open = true;
    if (wrong && wrong.localName === 'tf-input') {
      wrong.setAttribute('error', T(`error.${code}`));
      wrong.focus();
      return;
    }
    at('[data-role="problem"]').innerHTML = `<tf-alert tone="danger" live message="${escapeAttr(T(`error.${code}`))}"></tf-alert>`;
    (wrong ?? at('[data-role="problem"]')).scrollIntoView?.({ block: 'center' });
  };
  const clearProblems = () => {
    at('[data-role="problem"]').innerHTML = '';
    root.querySelectorAll('[data-f][error]').forEach((el) => el.removeAttribute('error'));
  };
  const busy = async (button, work) => {
    clearProblems();
    button.setAttribute('disabled', '');
    try {
      await work();
    } catch (error) {
      const code = codeOf(error?.message);
      if (!code) console.error('[scheduler]', error);
      if (button.isConnected) showProblem(code || 'internal');
    } finally {
      button.removeAttribute('disabled');
    }
  };

  at('[data-act="back"]').addEventListener('click', () => Router.navigate('scheduler'));

  if (field('when')) bindForm({ at, field, readTimes });

  const save = async (takeOver = false) => {
    const kind = field('kind').value;
    const rule = ruleOf(readTimes());
    if (!field('name').value.trim()) return showProblem('name');
    const [addonId, actionId] = kind === FLOW ? ['', field('flow').value] : (field('action')?.value ?? '::').split('::');
    if (!actionId) return showProblem(kind === FLOW ? 'flow' : 'action');
    if (rule.problem) return showProblem(rule.problem, rule.problem);
    const data = readData(kind, field('data').value);
    if (data === undefined) return showProblem('input');
    const answer = await ApiBinary.one('schedulerJobUpsertRequest', {
      jobJson: JSON.stringify({
        id: open.id, name: field('name').value.trim(), enabled: field('enabled').hasAttribute('checked'),
        target_type: kind, target_addon_id: addonId, target_action_id: actionId, payload_json: JSON.stringify(data),
        ...rule, timezone: field('timezone').value, max_runtime_seconds: Math.round(Number(field('limit').value) || DEFAULT_LIMIT_MINUTES) * 60,
        take_over: takeOver,
      }),
    });
    toast(T('toast_saved'), 'success');
    await reopen(JSON.parse(answer.jobJson).id);
  };
  at('[data-act="save"]')?.addEventListener('click', (event) => busy(event.currentTarget, () => save()));

  at('[data-act="take-over"]')?.addEventListener('click', async (event) => {
    const button = event.currentTarget;
    const sure = await confirmDialog({
      title: T('take_over_title'), lead: T('take_over_lead', { server: serverName(open) }), confirmLabel: T('take_over'),
    });
    if (sure) await busy(button, () => save(true));
  });

  at('[data-act="run"]')?.addEventListener('click', (event) => busy(event.currentTarget, async () => {
    await ApiBinary.one('schedulerJobRunNowRequest', { jobId: open.id });
    await drawRuns();
  }));

  at('[data-act="delete"]')?.addEventListener('click', async (event) => {
    const button = event.currentTarget;
    const sure = await confirmDialog({
      title: T('delete_title', { name: open.name }), lead: T('delete_lead'),
      confirmLabel: I18n.t('common.delete'), confirmIcon: 'trash', variant: 'danger',
    });
    if (!sure) return;
    await busy(button, async () => {
      await ApiBinary.one('schedulerJobDeleteRequest', { jobId: open.id });
      Router.navigate('scheduler');
    });
  });

  if (at('[data-role="runs"]')) drawRuns();
}

/** The data of a run as the server stores it; `undefined` when it is not what the kind takes. */
export function readData(kind, text) {
  const trimmed = text.trim();
  if (!trimmed) return kind === FLOW ? null : {};
  // A flow also takes plain text, so only what starts like JSON has to be JSON.
  if (kind === FLOW && !/^[[{]/.test(trimmed)) return text;
  try {
    const value = JSON.parse(trimmed);
    if (kind === FLOW || (value && typeof value === 'object' && !Array.isArray(value))) return value;
  } catch { /* the same as for a value of another kind */ }
  return undefined;
}

function bindForm({ at, field, readTimes }) {
  let asked = 0;
  let pause = 0;
  const preview = async () => {
    const mine = ++asked;
    const rule = ruleOf(readTimes());
    const timezone = field('timezone').value;
    let words = '';
    if (!rule.problem) {
      try {
        const { starts } = await ApiBinary.one('schedulerPreviewRequest', {
          scheduleKind: rule.schedule_kind, scheduleExpr: rule.schedule_expr, timezone,
        });
        if (starts.length) words = T('preview', { times: starts.map((start) => moment(start, timezone)).join(' · ') });
      } catch { /* the save says what is wrong */ }
    }
    if (mine === asked && at('[data-role="preview"]')) at('[data-role="preview"]').textContent = words;
  };

  const aboutAction = () => {
    const about = at('[data-role="action-about"]');
    if (!about) return;
    const chosen = field('action').value;
    about.textContent = choices.find((choice) => `${choice.addon_id}::${choice.action_id}` === chosen)?.description ?? '';
  };
  field('kind').addEventListener('change', () => {
    at('[data-role="target"]').innerHTML = renderTarget(field('kind').value);
    aboutAction();
  });
  at('[data-role="target"]').addEventListener('change', (event) => {
    if (event.target.dataset?.f === 'action') aboutAction();
  });
  aboutAction();

  const times = at('[data-role="times"]');
  field('when').addEventListener('change', () => {
    const now = readTimes();
    // What another way to repeat has no field for keeps its usual value.
    const kept = Object.fromEntries(Object.entries(now).filter(([name]) => (name === 'weekdays' ? now.weekdays.length : field(name))));
    times.innerHTML = renderTimes({ ...NEW_TIMES, ...kept });
    preview();
  });
  times.addEventListener('change', (event) => {
    if (event.target.dataset?.f === 'day') at('[data-role="last-day"]').innerHTML = renderLastDay(Number(field('day').value));
    preview();
  });
  times.addEventListener('input', () => {
    clearTimeout(pause);
    pause = setTimeout(preview, PREVIEW_PAUSE_MS);
  });
  field('timezone').addEventListener('change', preview);
  preview();
}

async function reopen(id) {
  if (open?.id !== id) {
    // The address names the schedule now, and Back returns to the list.
    Router.navigate('scheduler', { job: id });
    return;
  }
  await read();
  open = jobs.find((job) => job.id === id) ?? null;
  if (!root) return;
  if (open) drawPage();
  else drawList();
}

// ----- the runs of the schedule -----

async function drawRuns() {
  const id = open?.id;
  let runs = null;
  try {
    runs = JSON.parse((await ApiBinary.one('schedulerRunsListRequest', { jobId: id, limit: RUNS_SHOWN })).runsJson);
  } catch (error) {
    console.error('[scheduler] runs:', error);
  }
  const box = root?.querySelector('[data-role="runs"]');
  if (!box || open?.id !== id) return;
  const seen = JSON.stringify(runs);
  // The same history is left alone, so a link in it keeps the focus.
  if (box.seen !== seen) {
    box.seen = seen;
    if (!runs) box.innerHTML = `<p class="form-hint">${escapeHtml(T('runs_failed'))}</p>`;
    else if (!runs.length) box.innerHTML = `<p class="form-hint">${escapeHtml(T('runs_empty'))}</p>`;
    else box.innerHTML = `<ul class="scheduler-runs">${runs.map(renderRun).join('')}</ul>`;
  }
  clearTimeout(timer);
  timer = setTimeout(drawRuns, runs?.some((run) => run.status === 'running') ? POLL_MS : LOOK_AGAIN_MS);
}

function renderRun(run) {
  const { status, label } = statusChip(run);
  const planned = new Date(run.scheduled_for);
  const started = new Date(run.started_at);
  const notes = [];
  if (run.started_at && started - planned > LATE_MS) notes.push(T('run_late', { time: moment(run.started_at) }));
  if (run.started_at && run.finished_at && run.status !== 'interrupted') notes.push(T('run_took', { time: duration(new Date(run.finished_at) - started) }));
  if (run.status === 'skipped' || run.status === 'interrupted') notes.push(T(`run_${run.status}`));
  if (run.error || run.status === 'failed') notes.push(failureInWords(run));
  // The Events screen has the steps and the answer, for those who may read them.
  const seen = open.target_type === FLOW && run.started_at && !codeOf(run.error);
  return `<li>
    <tf-chip status="${status}">${escapeHtml(label)}</tf-chip>
    <span class="scheduler-run-time">${escapeHtml(moment(run.scheduled_for))}</span>
    <span class="scheduler-run-notes"${run.error?.includes(' ') ? ` title="${escapeAttr(run.error)}"` : ''}>${escapeHtml(notes.join(' · '))}</span>
    ${seen ? `<a href="#/events?correlation=${encodeURIComponent(run.id)}">${escapeHtml(T('run_details'))}</a>` : ''}
  </li>`;
}

/**
 * Why a run failed. What an addon says is its own text; the text of the engine is only a tooltip.
 * Who only reads the settings gets no text, because it may hold data, but a code at most.
 */
function failureInWords(run) {
  if (codeOf(run.error)) return scheduleErrorText(run.error);
  const reason = failureReason(run.error ?? '');
  if (open.target_type === ADDON) {
    const error = reason || run.error;
    return error ? T('run_addon_failed', { error }) : T('run_addon_failed_only');
  }
  const step = JSON.parse(run.result_json ?? 'null')?.failed_step;
  if (!step) return reason || T('run_flow_failed');
  const name = step.label || blockTypeName(step.kind);
  return reason ? T('run_step', { step: name, reason }) : T('run_step_failed', { step: name });
}

function duration(ms) {
  const seconds = Math.max(0, Math.round(ms / 1000));
  if (seconds < 60) return T('seconds', { count: seconds });
  return T('minutes', { count: Math.round(seconds / 60) });
}

export default SchedulerScreen;
