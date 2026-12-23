// =============================================================================
// Plik: modules/system-events.js
// Opis: Dispatcher dla unsolicited SystemEvent frames (service status +
//       mesh peer status). Pokazuje toast + emituje event DOM event zeby
//       zainteresowane ekrany (Services, Mesh) mogly sie odswiezyc.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { toast } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { followClient } from '/js/protocol/follow-client.js';

let installed = false;

// Rate-limit - jeden toast per (kategoria, id, status) co 10s. Zapobiega spamowi
// gdy peer flickeruje (multi-path iroh) albo deploy ma burst statusow.
const lastToastAt = new Map();
const TOAST_COOLDOWN_MS = 10_000;

function shouldToast(kind, id, status) {
  const key = `${kind}:${id}:${status}`;
  const now = Date.now();
  const last = lastToastAt.get(key) || 0;
  if (now - last < TOAST_COOLDOWN_MS) return false;
  lastToastAt.set(key, now);
  // GC - usun stare entries > 60s
  for (const [k, t] of lastToastAt) {
    if (now - t > 60_000) lastToastAt.delete(k);
  }
  return true;
}

function handleSystemEvent({ body }) {
  if (!body || !body._variant) return;
  if (body._variant === 'SystemEventBody.ServiceStatusChanged') handleServiceStatus(body);
  else if (body._variant === 'SystemEventBody.MeshPeerStatusChanged') handleMeshPeerStatus(body);
  else if (body._variant === 'SystemEventBody.UserNotification') {
    if (body.kind === DAMAGED_FILE_KIND) showDamagedFileNotice(body);
    else showProcessNotice(body);
  }
}

export function init() {
  if (installed) return;
  installed = true;
  followClient((client) => client.addUnsolicitedListener(handleSystemEvent));
}

function handleServiceStatus(ev) {
  const name = ev.serviceName || '?';
  const status = String(ev.status || '').toLowerCase();
  const type = ev.serviceType || '';

  if (status === 'connected' && shouldToast('svc', name, status)) {
    toast(I18n.t('system_events.service_connected', { name, type }), 'success');
  } else if (status === 'disconnected' && shouldToast('svc', name, status)) {
    const msg = ev.message ? ` - ${ev.message}` : '';
    toast(I18n.t('system_events.service_disconnected', { name, type }) + msg, 'warn');
  }
  window.dispatchEvent(new CustomEvent('tf:service-status', { detail: ev }));
}

function handleMeshPeerStatus(ev) {
  const host = ev.hostname || (ev.nodeId || '').slice(0, 12) || '?';
  const status = String(ev.status || '').toLowerCase();
  const id = ev.nodeId || host;

  if (status === 'online' && shouldToast('peer', id, status)) {
    toast(I18n.t('system_events.peer_online', { host }), 'success');
  } else if (status === 'offline' && shouldToast('peer', id, status)) {
    toast(I18n.t('system_events.peer_offline', { host }), 'warn');
  } else if (status === 'degraded' && shouldToast('peer', id, status)) {
    toast(I18n.t('system_events.peer_degraded', { host }), 'warn');
  }
  window.dispatchEvent(new CustomEvent('tf:mesh-peer-status', { detail: ev }));
}

// `UserNotification.kind` of the notices about processes: a case that stopped and a person's task. Project Studio
// listens to the same variant and skips these kinds.
export const PROCESS_NOTICE_KINDS = ['process_incident', 'process_task'];
// The object store refused a file that changed on its way (`s3/notices.rs`).
export const DAMAGED_FILE_KIND = 's3_damaged_file';

const NOTICE_MEMORY = 200;
const NOTICE_TOAST_MS = 15_000;
const seenNotices = new Set();
const TASK_CODES = { new: 'info', choose: 'info', assigned: 'info', reminder: 'warning', escalated: 'warning', unassigned: 'warning', escalation_nobody: 'warning' };

function noticeLink(ev) {
  try {
    const link = JSON.parse(ev.linkJson);
    if (link?.summary === true && Number.isInteger(link.count) && link.count > 0) return link;
    if (typeof link?.instanceId !== 'string' || typeof link.code !== 'string') return null;
    return ev.kind === 'process_task' && (typeof link.userTaskId !== 'string' || !Object.hasOwn(TASK_CODES, link.code)) ? null : link;
  } catch {
    return null;
  }
}

// Many at once arrive as a few summaries and a trickle as many single notices;
// both fold into one toast per kind whose count and title are updated in place
// (no flicker, no repeated announcement) and which counts everything since it
// was last dismissed.
const SINGLE_TOASTS_ON_SCREEN = 3;
const folded = { process_incident: { toast: null, count: 0, singles: [] }, process_task: { toast: null, count: 0, singles: [] } };

function showSummary(fold, count, { tone, title, action }) {
  if (fold.toast?.isConnected) {
    fold.count += count;
    fold.toast.setAttribute('title', title(fold.count));
    fold.toast.refresh();
    return;
  }
  fold.count = count;
  fold.toast = TfToast.show({ tone, title: title(count), duration: NOTICE_TOAST_MS, action });
}

// The server sends names and the place alone; the sentence is built here in the
// reader's language, and the button leads to the list of files of that bucket.
export function showDamagedFileNotice(ev) {
  let link = null;
  try { link = JSON.parse(ev.linkJson); } catch { /* a notice without its place says nothing useful */ }
  if (!link?.instanceId || !link.bucket || seenNotices.has(ev.notificationId)) return;
  seenNotices.add(ev.notificationId);
  TfToast.show({
    tone: 'warning',
    title: I18n.t('s3.sent.damaged_title', { bucket: link.bucket }),
    message: I18n.t('s3.sent.damaged_text', { name: link.key }),
    duration: NOTICE_TOAST_MS,
    action: {
      label: I18n.t('s3.sent.damaged_open'),
      onClick: (shown) => {
        shown.dismiss();
        location.hash = `#/s3?${new URLSearchParams({ instance: link.instanceId, bucket: link.bucket, section: 'transfers' })}`;
      },
    },
  });
}

const toastAction = (label, run) => ({ label, onClick: (shown) => { shown.dismiss(); run(); } });

// What a kind says: `many` for the folded toast, `one(link)` for a single notice.
async function incidentWords() {
  const monitor = await import('/js/modules/flows-builder/process-monitor.js');
  return {
    many: { tone: 'warning', title: (count) => I18n.t('bpmn.incident_notice_batch', { count }),
      action: toastAction(I18n.t('bpmn.incident_notice_show_runs'), () => monitor.openProcessInstances(null, { attention: true })) },
    one: (link) => ({ tone: 'warning', title: I18n.t('bpmn.incident_notice_title', { name: link.processName || '' }),
      message: link.code === 'TIMER_ERROR' ? I18n.t('bpmn.incident_generic') : monitor.processIncidentText({ code: link.code, message: '' }),
      action: toastAction(I18n.t('bpmn.open_instance'), () => monitor.openProcessInstance(link.instanceId)) }),
  };
}

async function taskWords() {
  const { dueText, openTask } = await import('/js/modules/flows-builder/case-work.js');
  const changed = () => window.dispatchEvent(new CustomEvent('tf:process-task'));
  return {
    many: { tone: 'info', title: (count) => I18n.t('human_task.notice_batch', { count }),
      action: toastAction(I18n.t('bpmn.my_work'), () => { window.location.hash = '#/my-work'; }) },
    one: (link) => ({ tone: TASK_CODES[link.code], title: I18n.t(`human_task.notice_${link.code}`, { task: link.taskName || '' }),
      message: [link.processName, dueText(link.dueAtMs)].filter(Boolean).join(', '),
      action: toastAction(I18n.t('human_task.notice_open'), () => openTask({ instanceId: link.instanceId, userTaskId: link.userTaskId, onChanged: changed })) }),
  };
}

// Whoever has opened the task no longer needs to be told that it came, also when the notice arrives after that.
const openedTasks = new Set();
const ARRIVAL_CODES = ['new', 'choose', 'assigned'];
window.addEventListener('tf:process-task-opened', ({ detail }) => {
  openedTasks.add(detail.userTaskId);
  for (const shown of folded.process_task.singles) if (shown.dataset.task === detail.userTaskId) shown.dismiss();
});

// The server sends codes, names and ids, never sentences: those are built here
// in the reader's language. The server may repeat a notice after a restart with
// the same id; a repeat is shown once.
export async function showProcessNotice(ev) {
  if (!PROCESS_NOTICE_KINDS.includes(ev.kind)) return false;
  const link = noticeLink(ev);
  if (!link || seenNotices.has(ev.notificationId)) return true;
  seenNotices.add(ev.notificationId);
  if (seenNotices.size > NOTICE_MEMORY) seenNotices.delete(seenNotices.values().next().value);
  if (ev.kind === 'process_task') window.dispatchEvent(new CustomEvent('tf:process-task'));
  if (openedTasks.has(link.userTaskId) && ARRIVAL_CODES.includes(link.code)) return true;
  const { many, one } = await (ev.kind === 'process_task' ? taskWords() : incidentWords());
  const fold = folded[ev.kind];
  fold.singles = fold.singles.filter((shown) => shown.isConnected);
  if (link.summary) showSummary(fold, link.count, many);
  else if (fold.singles.length >= SINGLE_TOASTS_ON_SCREEN) showSummary(fold, 1, many);
  else {
    const shown = TfToast.show({ ...one(link), duration: NOTICE_TOAST_MS });
    shown.dataset.task = link.userTaskId || '';
    fold.singles.push(shown);
  }
  return true;
}
