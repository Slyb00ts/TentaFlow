// ===== File: modules/flows-builder/schedules.js - the "start at set times" part of the flow settings window =====
//
// Schedules are made on the Scheduler screen, which only an administrator has.
// This part names the ones that start the flow and leads there; for anybody
// else, or when they cannot be read, it stays hidden.

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { timesInWords } from '/js/modules/scheduler/times.js';
import '/js/components/tf-button.js';

const T = (key, params) => I18n.t(`scheduler.${key}`, params);

/** The schedules that start the flow; `null` for somebody who has no Scheduler. */
async function schedulesOf(flowId) {
  const me = await ApiBinary.one('authMeRequest');
  if (me?.role !== 'admin') return null;
  const { jobsJson } = await ApiBinary.one('schedulerJobsListRequest');
  return JSON.parse(jobsJson).filter((job) => job.target_type === 'flow' && job.target_action_id === flowId);
}

function button(icon, label, params) {
  const el = document.createElement('tf-button');
  el.setAttribute('variant', 'secondary');
  el.setAttribute('size', 'sm');
  el.setAttribute('icon', icon);
  el.textContent = label;
  el.addEventListener('click', () => Router.navigate('scheduler', params));
  return el;
}

export function buildSchedulesSection(flowId) {
  const el = document.createElement('div');
  el.className = 'tf-act__content';
  el.dataset.section = 'schedules';
  el.hidden = true;

  const title = document.createElement('div');
  title.className = 'tf-label';
  title.textContent = T('from_flow');
  const hint = document.createElement('div');
  hint.className = 'fb-field-hint';
  hint.textContent = T('from_flow_hint');
  const links = document.createElement('div');
  links.className = 'fb-schedules';
  const field = document.createElement('div');
  field.className = 'tf-act__field tf-act__field--wide';
  field.append(title, hint, links);
  el.append(field);

  schedulesOf(flowId).then((jobs) => {
    if (!jobs) return;
    links.append(
      ...jobs.map((job) => button('clock', `${job.name}: ${job.enabled ? timesInWords(job) : T('off')}`, { job: job.id })),
      button('plus', T('from_flow_open'), { flow: flowId }),
    );
    el.hidden = false;
  }).catch((error) => console.error('[flow-builder] schedules:', error));
  return el;
}
