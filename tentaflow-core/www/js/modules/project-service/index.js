// ===== File: modules/project-service/index.js - the service reports of a project: one screen at a time in its tab =====

import { openList } from './list.js';
import { openNewReport } from './new-report.js';
import { openReport } from './report.js';
import { openSettings } from './settings.js';

const VIEWS = { list: openList, report: openReport, new: openNewReport, settings: openSettings };
/** Deadlines come closer while nobody clicks. */
const REFRESH_MS = 60_000;

/**
 * Shows the reports in `panel`. `side` is `{ customer, contractor }`; `route({ reportId })` keeps the
 * address, `count(open)` the number on the tab, `openFile(attachment, reportId)` shows a file.
 */
export function mountServiceReports(panel, options) {
  let current = null;
  const ctx = {
    ...options,
    show(name, args = {}) {
      current?.leave?.();
      const host = document.createElement('div');
      host.className = 'sr-page';
      panel.replaceChildren(host);
      ctx.route({ reportId: args.reportId ?? null });
      current = VIEWS[name](ctx, host, args);
    },
    refresh: () => current?.refresh?.(),
    /** A step was taken: the answer holds the whole report as it is now. */
    changed: (answer) => (current?.changed ? current.changed(answer) : current?.refresh?.()),
    /** The server knows best on which side the reader is. */
    met(list) {
      ctx.side = { customer: list.customer, contractor: list.contractor };
      ctx.count(list.open);
    },
  };
  const look = () => { if (document.visibilityState === 'visible') ctx.refresh(); };
  const timer = setInterval(look, REFRESH_MS);
  document.addEventListener('visibilitychange', look);
  if (options.reportId) ctx.show('report', { reportId: options.reportId });
  else ctx.show('list');
  return {
    open: (reportId) => ctx.show('report', { reportId }),
    dispose() {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', look);
      current?.leave?.();
      current = null;
    },
  };
}
