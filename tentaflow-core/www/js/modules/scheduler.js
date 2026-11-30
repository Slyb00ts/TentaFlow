// =============================================================================
// Plik: modules/scheduler.js
// Opis: Ekran admina do cyklicznego uruchamiania funkcji addonow przez scheduler.
// Przykład: Router.register('scheduler', SchedulerScreen)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';

let jobs = [];
let actions = [];
let runs = [];
let selectedJobId = null;

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

const SchedulerScreen = {
  get title() { return I18n.t('nav.scheduler'); },

  render() {
    return `
      <div class="page-header">
        <div>
          <h1>${sprite('clock')} ${escapeHtml(I18n.t('nav.scheduler'))}</h1>
          <div class="sub" id="scheduler-sub">${escapeHtml(I18n.t('scheduler.subtitle'))}</div>
        </div>
        <div class="actions">
          <tf-button variant="ghost" icon="refresh" id="scheduler-refresh">${escapeHtml(I18n.t('scheduler.refresh'))}</tf-button>
          <tf-button variant="primary" icon="plus" id="scheduler-new">${escapeHtml(I18n.t('scheduler.new_job'))}</tf-button>
        </div>
      </div>

      <div class="scheduler-layout">
        <section class="card" style="padding: 0; overflow: hidden;">
          <div class="scheduler-toolbar">
            <strong>${escapeHtml(I18n.t('scheduler.jobs'))}</strong>
            <span id="scheduler-count" class="muted">0</span>
          </div>
          <div id="scheduler-jobs" class="scheduler-list"></div>
        </section>

        <section class="card" style="padding: 0; overflow: hidden;">
          <div class="scheduler-toolbar">
            <strong>${escapeHtml(I18n.t('scheduler.configuration'))}</strong>
            <tf-button variant="primary" size="sm" icon="check" id="scheduler-save">${escapeHtml(I18n.t('common.save'))}</tf-button>
          </div>
          <div id="scheduler-form" class="scheduler-form"></div>
          <div class="scheduler-toolbar">
            <strong>${escapeHtml(I18n.t('scheduler.recent_runs'))}</strong>
          </div>
          <div id="scheduler-runs" class="scheduler-runs"></div>
        </section>
      </div>
    `;
  },

  async mount() {
    byId('scheduler-refresh')?.addEventListener('click', loadAll);
    byId('scheduler-new')?.addEventListener('click', () => {
      selectedJobId = null;
      runs = [];
      renderJobs();
      renderForm();
      renderRuns();
    });
    byId('scheduler-save')?.addEventListener('click', saveJob);
    renderForm();
    await loadAll();
  },

  unmount() {
    jobs = [];
    actions = [];
    runs = [];
    selectedJobId = null;
  },
};

async function loadAll() {
  try {
    const [jobRows, actionRows] = await Promise.all([
      ApiBinary.one('schedulerJobsListRequest').then(resp => parseJson(resp.jobsJson || '[]')),
      ApiBinary.one('schedulerActionsListRequest').then(resp => parseJson(resp.actionsJson || '[]')),
    ]);
    jobs = Array.isArray(jobRows) ? jobRows : [];
    actions = Array.isArray(actionRows) ? actionRows : [];
    if (selectedJobId && !jobs.some(j => j.id === selectedJobId)) selectedJobId = null;
    if (!selectedJobId && jobs.length) selectedJobId = jobs[0].id;
    renderJobs();
    renderForm();
    await loadRuns();
    byId('scheduler-sub').textContent = I18n.t('scheduler.actions_available', { count: actions.length });
  } catch (err) {
    toast(I18n.t('scheduler.toast_load_failed', { error: err.message }), 'error');
  }
}

async function loadRuns() {
  if (!selectedJobId) {
    runs = [];
    renderRuns();
    return;
  }
  try {
    const resp = await ApiBinary.one('schedulerRunsListRequest', { jobId: selectedJobId, limit: 20 });
    runs = parseJson(resp.runsJson || '[]');
    renderRuns();
  } catch (err) {
    runs = [];
    renderRuns();
    toast(I18n.t('scheduler.toast_runs_failed', { error: err.message }), 'error');
  }
}

function selectedJob() {
  return jobs.find(j => j.id === selectedJobId) || null;
}

function renderJobs() {
  const host = byId('scheduler-jobs');
  if (!host) return;
  byId('scheduler-count').textContent = `${jobs.length}`;
  if (!jobs.length) {
    host.innerHTML = `<div class="muted">${escapeHtml(I18n.t('scheduler.empty_jobs'))}</div>`;
    return;
  }
  host.innerHTML = jobs.map((job) => {
    const active = job.id === selectedJobId ? ' active' : '';
    const status = job.enabled ? 'ok' : 'warn';
    return `
      <article class="scheduler-job${active}" data-job-id="${escapeAttr(job.id)}">
        <div>
          <div class="scheduler-job-title">${escapeHtml(job.name)}</div>
          <div class="scheduler-job-meta">
            <span class="tf-chip ${status}">${escapeHtml(I18n.t(job.enabled ? 'scheduler.status_enabled' : 'scheduler.status_disabled'))}</span>
            <span>${escapeHtml(job.target_addon_id)} / ${escapeHtml(job.target_action_id)}</span>
            <span>${escapeHtml(kindLabel(job.schedule_kind))}: ${escapeHtml(job.schedule_expr)}</span>
            <span>${escapeHtml(I18n.t('scheduler.next_run', { time: formatIso(job.next_run_at) }))}</span>
          </div>
        </div>
        <div class="scheduler-job-actions">
          <tf-button variant="ghost" size="sm" icon="play" data-run="${escapeAttr(job.id)}" title="${escapeAttr(I18n.t('scheduler.run_now'))}"></tf-button>
          <tf-button variant="danger" size="sm" icon="trash" data-delete="${escapeAttr(job.id)}" title="${escapeAttr(I18n.t('common.delete'))}"></tf-button>
        </div>
      </article>
    `;
  }).join('');

  host.querySelectorAll('[data-job-id]').forEach((el) => {
    el.addEventListener('click', async (event) => {
      if (event.target.closest('[data-run], [data-delete]')) return;
      selectedJobId = el.dataset.jobId;
      renderJobs();
      renderForm();
      await loadRuns();
    });
  });
  host.querySelectorAll('[data-run]').forEach((el) => {
    el.addEventListener('click', async () => runJob(el.dataset.run));
  });
  host.querySelectorAll('[data-delete]').forEach((el) => {
    el.addEventListener('click', async () => deleteJob(el.dataset.delete));
  });
}

function renderForm() {
  const host = byId('scheduler-form');
  if (!host) return;
  const job = selectedJob();
  const addonId = job?.target_addon_id || firstAddonId();
  const actionId = job?.target_action_id || firstActionId(addonId);
  const actionValue = `${addonId}::${actionId}`;
  const kind = job?.schedule_kind || 'interval';
  const payload = job?.payload_json || '{}';
  const enabled = job?.enabled ?? true;
  const action = actionByValue(actionValue);
  const addonIds = uniqueAddonIds();

  host.innerHTML = `
    <div class="scheduler-selected-action" id="scheduler-action-summary">
      <span class="tf-chip info">${escapeHtml(action?.addon_id || 'addon')}</span>
      <strong>${escapeHtml(action?.display_name || action?.action_id || I18n.t('scheduler.pick_action'))}</strong>
      <span>${escapeHtml(action?.description || '')}</span>
    </div>
    <div class="scheduler-form-grid">
      <tf-input id="scheduler-name" label="${escapeAttr(I18n.t('common.name'))}" value="${escapeAttr(job?.name || '')}" placeholder="${escapeAttr(I18n.t('scheduler.name_placeholder'))}"></tf-input>
      <div>
        <span class="tf-label">${escapeHtml(I18n.t('scheduler.field_addon'))}</span>
        <tf-select id="scheduler-addon" value="${escapeAttr(addonId)}">
          ${addonIds.map(id => `
            <option value="${escapeAttr(id)}">
              ${escapeHtml(id)}
            </option>
          `).join('')}
        </tf-select>
      </div>

      <div>
        <span class="tf-label">${escapeHtml(I18n.t('scheduler.field_action'))}</span>
        <tf-select id="scheduler-action" value="${escapeAttr(actionId)}">
          ${actionsForAddon(addonId).map(item => `
            <option value="${escapeAttr(item.action_id)}">
              ${escapeHtml(item.display_name || item.action_id)}
            </option>
          `).join('')}
        </tf-select>
      </div>

      <div>
        <span class="tf-label">${escapeHtml(I18n.t('common.status'))}</span>
        <tf-select id="scheduler-enabled" value="${enabled ? 'true' : 'false'}">
          <option value="true">${escapeHtml(I18n.t('scheduler.status_enabled'))}</option>
          <option value="false">${escapeHtml(I18n.t('scheduler.status_disabled'))}</option>
        </tf-select>
      </div>
      <div>
        <span class="tf-label">${escapeHtml(I18n.t('scheduler.field_kind'))}</span>
        <tf-select id="scheduler-kind" value="${escapeAttr(kind)}">
          <option value="interval">${escapeHtml(I18n.t('scheduler.kind_interval'))}</option>
          <option value="cron">${escapeHtml(I18n.t('scheduler.kind_cron'))}</option>
          <option value="once">${escapeHtml(I18n.t('scheduler.kind_once'))}</option>
        </tf-select>
      </div>

      <tf-input id="scheduler-expr" label="${escapeAttr(I18n.t('scheduler.field_expr'))}" value="${escapeAttr(job?.schedule_expr || '1d')}" placeholder="${escapeAttr(I18n.t('scheduler.expr_placeholder'))}"></tf-input>
      <tf-input id="scheduler-timeout" type="number" label="${escapeAttr(I18n.t('scheduler.field_timeout'))}" value="${escapeAttr(job?.max_runtime_seconds || 1800)}" min="1" max="86400"></tf-input>

      <tf-input class="scheduler-form-full" id="scheduler-payload" multiline rows="10" label="${escapeAttr(I18n.t('scheduler.field_payload'))}" value="${escapeAttr(payload)}"></tf-input>
    </div>
  `;

  byId('scheduler-addon')?.addEventListener('change', () => {
    const selectedAddon = byId('scheduler-addon')?.value || '';
    const actionSelect = byId('scheduler-action');
    if (actionSelect) {
      actionSelect.innerHTML = actionsForAddon(selectedAddon).map(item => `
        <option value="${escapeAttr(item.action_id)}">
          ${escapeHtml(item.display_name || item.action_id)}
        </option>
      `).join('');
      actionSelect.value = firstActionId(selectedAddon);
    }
    resetPayloadFromSchema();
    updateActionSummary();
  });
  byId('scheduler-action')?.addEventListener('change', () => {
    updateActionSummary();
    resetPayloadFromSchema();
  });
  if (!job && actions.length) resetPayloadFromSchema();
}

function updateActionSummary() {
  const host = byId('scheduler-action-summary');
  if (!host) return;
  const action = selectedAction();
  host.innerHTML = `
    <span class="tf-chip info">${escapeHtml(action?.addon_id || 'addon')}</span>
    <strong>${escapeHtml(action?.display_name || action?.action_id || I18n.t('scheduler.pick_action'))}</strong>
    <span>${escapeHtml(action?.description || '')}</span>
  `;
}

function resetPayloadFromSchema() {
  const payloadEl = byId('scheduler-payload');
  if (!payloadEl) return;
  const action = selectedAction();
  const schema = parseJson(action?.parameters_schema);
  const props = schema?.properties || {};
  const sample = {};
  for (const [key, def] of Object.entries(props)) {
    sample[key] = sampleForType(def?.type);
  }
  payloadEl.value = JSON.stringify(sample, null, 2);
}

async function saveJob() {
  const addonId = byId('scheduler-addon')?.value || '';
  const actionId = byId('scheduler-action')?.value || '';
  const payloadEl = byId('scheduler-payload');
  const payloadValue = payloadEl?.value || '{}';
  try {
    const parsedPayload = JSON.parse(payloadValue);
    const body = {
      id: selectedJobId,
      name: byId('scheduler-name')?.value?.trim() || `${addonId} / ${actionId}`,
      enabled: byId('scheduler-enabled')?.value === 'true',
      target_addon_id: addonId || '',
      target_action_id: actionId || '',
      payload_json: JSON.stringify(parsedPayload),
      schedule_kind: byId('scheduler-kind')?.value || 'interval',
      schedule_expr: byId('scheduler-expr')?.value?.trim() || '1d',
      timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
      max_runtime_seconds: Number(byId('scheduler-timeout')?.value || 1800),
      retry_policy_json: JSON.stringify({ max_attempts: 1, backoff_seconds: 60 }),
      concurrency_policy: 'skip',
    };
    const resp = await ApiBinary.one('schedulerJobUpsertRequest', { jobJson: JSON.stringify(body) });
    const saved = parseJson(resp.jobJson || '{}');
    selectedJobId = saved.id;
    toast(I18n.t('scheduler.toast_saved'), 'success');
    await loadAll();
  } catch (err) {
    toast(I18n.t('scheduler.toast_save_failed', { error: err.message }), 'error');
  }
}

async function runJob(jobId) {
  try {
    await ApiBinary.one('schedulerJobRunNowRequest', { jobId });
    toast(I18n.t('scheduler.toast_started'), 'success');
    if (selectedJobId === jobId) await loadRuns();
    await loadAll();
  } catch (err) {
    toast(I18n.t('scheduler.toast_run_failed', { error: err.message }), 'error');
  }
}

async function deleteJob(jobId) {
  try {
    await ApiBinary.one('schedulerJobDeleteRequest', { jobId });
    if (selectedJobId === jobId) selectedJobId = null;
    toast(I18n.t('scheduler.toast_deleted'), 'success');
    await loadAll();
  } catch (err) {
    toast(I18n.t('scheduler.toast_delete_failed', { error: err.message }), 'error');
  }
}

function renderRuns() {
  const host = byId('scheduler-runs');
  if (!host) return;
  if (!selectedJobId) {
    host.innerHTML = `<div class="muted">${escapeHtml(I18n.t('scheduler.runs_pick_job'))}</div>`;
    return;
  }
  if (!runs.length) {
    host.innerHTML = `<div class="muted">${escapeHtml(I18n.t('scheduler.runs_empty'))}</div>`;
    return;
  }
  host.innerHTML = runs.map((run) => `
    <article class="scheduler-run">
      <div>
        <span class="tf-chip ${statusClass(run.status)}">${escapeHtml(runStatusLabel(run.status))}</span>
        <span>${escapeHtml(formatIso(run.scheduled_for))}</span>
      </div>
      <div class="scheduler-run-meta">
        <span>${escapeHtml(I18n.t('scheduler.run_started', { time: formatIso(run.started_at) }))}</span>
        <span>${escapeHtml(I18n.t('scheduler.run_finished', { time: formatIso(run.finished_at) }))}</span>
        ${run.error ? `<span>${escapeHtml(run.error)}</span>` : ''}
      </div>
    </article>
  `).join('');
}

function firstAddonId() {
  return uniqueAddonIds()[0] || '';
}

function firstActionId(addonId) {
  return actionsForAddon(addonId)[0]?.action_id || '';
}

function uniqueAddonIds() {
  return [...new Set(actions.map(action => action.addon_id).filter(Boolean))].sort();
}

function actionsForAddon(addonId) {
  return actions
    .filter(action => action.addon_id === addonId)
    .sort((a, b) => String(a.display_name || a.action_id).localeCompare(String(b.display_name || b.action_id)));
}

function selectedAction() {
  const addonId = byId('scheduler-addon')?.value || '';
  const actionId = byId('scheduler-action')?.value || '';
  return actions.find(action => action.addon_id === addonId && action.action_id === actionId) || null;
}

function actionByValue(value) {
  const [addonId, actionId] = value.split('::');
  return actions.find(a => a.addon_id === addonId && a.action_id === actionId) || null;
}

function parseJson(value) {
  try { return JSON.parse(value || '{}'); } catch (_) { return {}; }
}

function sampleForType(type) {
  if (type === 'number' || type === 'integer') return 0;
  if (type === 'boolean') return false;
  if (type === 'array') return [];
  if (type === 'object') return {};
  return '';
}

const KIND_KEYS = {
  interval: 'scheduler.kind_interval',
  cron: 'scheduler.kind_cron',
  once: 'scheduler.kind_once',
};

const RUN_STATUS_KEYS = {
  running: 'scheduler.run_status_running',
  success: 'scheduler.run_status_success',
  failed: 'scheduler.run_status_failed',
  timeout: 'scheduler.run_status_timeout',
  skipped: 'scheduler.run_status_skipped',
};

function kindLabel(kind) {
  return KIND_KEYS[kind] ? I18n.t(KIND_KEYS[kind]) : String(kind || '');
}

function runStatusLabel(status) {
  return RUN_STATUS_KEYS[status] ? I18n.t(RUN_STATUS_KEYS[status]) : String(status || '');
}

function statusClass(status) {
  if (status === 'success') return 'ok';
  if (status === 'failed' || status === 'timeout') return 'err';
  if (status === 'running') return 'info';
  return 'warn';
}

function formatIso(value) {
  if (!value) return '-';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(I18n.getLanguage());
}

export default SchedulerScreen;
