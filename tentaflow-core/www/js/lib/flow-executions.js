// ===== File: lib/flow-executions.js - the execution history table of a flow (Flows → history) =====
//
// The table lives here, apart from `modules/flows.js`, so it can be checked
// without the flow builder. A run is told apart by its status, its times to the
// second and how long it took; the ids of the run and of its chain are not
// shown, the chain is reached through the link to its events. A run
// without a correlation id (one that ran before ids were recorded) has no link,
// and a user who may not open Events gets no such column at all. The times share
// one cell and the link is the row's action, so the table fits beside the side
// menu in every language and a card on a phone stays low.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { eventsCorrelationHref } from '/js/lib/correlation.js';
import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import '/js/components/tf-table.js';

// Every status the `flow_executions` table admits; `success` is the name older
// rows carry for a completed run.
const STATUSES = {
  running: { key: 'running', chip: 'info' },
  completed: { key: 'completed', chip: 'ok' },
  success: { key: 'completed', chip: 'ok' },
  error: { key: 'error', chip: 'err' },
  cancelled: { key: 'cancelled', chip: 'neutral' },
};

function statusCell(status) {
  const { key, chip } = STATUSES[status] ?? { key: 'unknown', chip: 'neutral' };
  return { status: chip, label: I18n.t(`flows.exec_status_${key}`) };
}

const DAY = { day: '2-digit', month: '2-digit', year: 'numeric' };
const TIME = { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' };

/**
 * `08:49:17 - 08:49:18` over `22.12.2026 · took 1 s`; a run that ended on another
 * day carries both dates in the first line, and one still running only its start.
 */
function spanCell(execution) {
  const { startedAtEpoch, completedAtEpoch } = execution;
  if (!startedAtEpoch) return '-';
  const locale = uiLocale();
  const start = new Date(Number(startedAtEpoch) * 1000);
  const end = completedAtEpoch ? new Date(Number(completedAtEpoch) * 1000) : start;
  const day = dateTimeFormat(locale, DAY).format(start);
  const oneDay = dateTimeFormat(locale, DAY).format(end) === day;
  const duration = durationText(execution);
  const details = [oneDay && day, duration && I18n.t('flows.exec_took', { duration })].filter(Boolean).join(' · ');
  // A clock set back during a run leaves an end before the start, which is no range.
  const times = dateTimeFormat(locale, oneDay ? TIME : { ...DAY, ...TIME });
  const title = end < start ? times.format(start) : times.formatRange(start, end);
  return `<div class="tf-table__cell-title">${escapeHtml(title)}</div><div class="tf-table__cell-sub">${escapeHtml(details)}</div>`;
}

/** "< 1 s", "7 s", "2 min 05 s", "1 h 04 min": the times are stored to the second, so nothing finer is claimed. */
function durationText({ startedAtEpoch, completedAtEpoch }) {
  if (!completedAtEpoch) return '';
  const seconds = Number(completedAtEpoch) - Number(startedAtEpoch);
  if (seconds < 0) return '';
  if (seconds === 0) return '< 1 s';
  if (seconds < 60) return `${seconds} s`;
  const padded = (value) => String(value).padStart(2, '0');
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min ${padded(seconds % 60)} s`;
  return `${Math.floor(minutes / 60)} h ${padded(minutes % 60)} min`;
}

function eventsAction({ correlationId }) {
  if (!correlationId) {
    const none = document.createElement('span');
    none.className = 'tf-table__cell-sub';
    none.textContent = I18n.t('flows.exec_no_events');
    return none;
  }
  const link = document.createElement('a');
  link.className = 'tf-table__link';
  link.href = eventsCorrelationHref(correlationId);
  link.textContent = `${I18n.t('events.title')} →`;
  return link;
}

/** The history table of `executions`, as an element ready to be put on the page; `timeline` adds the links to Events. */
export function executionsTable(executions, { timeline }) {
  const label = (key) => escapeAttr(I18n.t(`flows.${key}`));
  const table = document.createElement('tf-table');
  table.innerHTML = `
    <tf-column key="status" renderer="chip" label="${label('col_status')}"></tf-column>
    <tf-column key="span" renderer="html" label="${label('col_exec_span')}"></tf-column>`;
  if (timeline) table.rowActions = (row) => eventsAction(row);
  table.rows = executions.map((execution) => ({
    status: statusCell(execution.status),
    span: spanCell(execution),
    correlationId: execution.correlationId,
  }));
  return table;
}
