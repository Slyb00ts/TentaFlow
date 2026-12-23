// =============================================================================
// File: modules/audit/requests.js
// Purpose: The third tab of the log: every request to the HTTP addresses of the
//          server (/v1, TentaBus): who sent it, when, from where, how it ended
//          and how long it took. What was asked and answered is not kept. How it
//          looks is in requests/view.js, the names are in requests/words.js.
// Example: const tab = mountRequests(host, { says }); tab.refresh();
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { downloadText } from '/js/lib/download.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openKeeping } from './requests/keep.js';
import { failedHtml, notesHtml, pageHtml, requestHtml, rowsHtml } from './requests/view.js';
import { requestName, routesNamed } from './requests/words.js';

const PAGE = 100;
// The server counts the requests that fit the filters only this far.
const COUNTED = 100_000;
const t = (key, vars) => I18n.t(`audit.requests.${key}`, vars);

/** Draws the tab into `host`; `says(text)` puts the sentence under the title. */
export function mountRequests(host, { says }) {
  const chosen = { search: '', result: '', from: '', to: '' };
  let requests = [];
  let next = null;
  let turn = 0;

  host.innerHTML = pageHtml();
  const part = (name) => host.querySelector(`[data-part="${name}"]`);

  const filters = () => {
    const at = (text) => (text ? new Date(text).getTime() : null);
    return {
      search: chosen.search || null,
      routes: routesNamed(chosen.search),
      result: chosen.result || null,
      fromMs: at(chosen.from),
      toMs: at(chosen.to),
    };
  };

  const awayNote = (away) => (away.length
    ? [t('away', { names: away.map((node) => node.name || node.nodeId.slice(0, 8)).join(', ') })]
    : []);

  function paint(answer) {
    part('rows').innerHTML = rowsHtml(requests, Object.values(chosen).some(Boolean));
    part('notes').innerHTML = notesHtml(awayNote(answer.away));
    part('more').hidden = !next;
    const count = Math.min(Number(answer.total), COUNTED);
    const shown = count.toLocaleString(I18n.getLanguage());
    says(t('subtitle', { count, shown: Number(answer.total) > COUNTED ? t('over', { count: shown }) : shown, days: answer.keepDays }));
  }

  async function load(before = null) {
    const mine = ++turn;
    try {
      const answer = await ApiBinary.action('requestLogListRequest', { filters: filters(), before, limit: PAGE });
      if (mine !== turn) return;
      requests = before ? [...requests, ...answer.requests] : answer.requests;
      next = answer.next ?? null;
      paint(answer);
    } catch (err) {
      if (mine === turn) part('rows').innerHTML = failedHtml(err.message);
    }
  }

  const choose = (e) => {
    const field = e.target.dataset?.f;
    if (!field) return;
    chosen[field] = String(e.detail?.value ?? '').trim();
    load();
  };
  host.addEventListener('change', choose);
  host.addEventListener('search', choose);
  part('more').addEventListener('click', () => load(next));
  part('rows').addEventListener('click', (e) => {
    const row = e.target.closest('[data-request]');
    if (!row) return;
    const request = requests[Number(row.dataset.request)];
    TfWindow.open({ title: requestName(request), width: 640, body: requestHtml(request) });
  });
  load();

  return {
    // A page that was read on is not taken back to its start under the reader.
    refresh: () => (requests.length <= PAGE ? load() : null),
    async exportCsv() {
      try {
        const { csv, rowCount, more, away } = await ApiBinary.action('requestLogExportRequest', { filters: filters() });
        downloadText(`api-${new Date().toISOString().slice(0, 10)}.csv`, csv, 'text/csv');
        const missing = [...(more ? [t('export_more')] : []), ...awayNote(away)];
        toast([I18n.t('audit.export_done', { rows: rowCount }), ...missing].join(' '), missing.length ? 'warning' : 'success');
      } catch (err) {
        toast(err.message, 'error');
      }
    },
    keeping: () => openKeeping({ onSaved: () => load() }).catch((err) => toast(err.message, 'error')),
  };
}
