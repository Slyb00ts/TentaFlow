// ===== File: modules/project-service/notices.js - notifications about service reports in the language of the reader =====

import { T, whenText } from './words.js';

export const SERVICE_NOTICE_KINDS = ['service_new', 'service_step', 'service_warning', 'service_overrun'];

/** `{ title, body }` built from the facts in `linkJson`; null for a notification about something else. */
export function serviceNotificationText({ kind, linkJson }) {
  if (!SERVICE_NOTICE_KINDS.includes(kind)) return null;
  const link = JSON.parse(linkJson);
  const which = { no: link.report_no, title: link.report_title };
  if (link.target) {
    return {
      title: T(`notice.${kind === 'service_overrun' ? 'overrun' : 'warning'}_${link.target}`),
      body: T('notice.due', { ...which, when: whenText(link.due_ms, Date.now()) }),
    };
  }
  return { title: T(`notice.${kind === 'service_new' ? 'created' : link.step}`), body: T('subject', which) };
}
