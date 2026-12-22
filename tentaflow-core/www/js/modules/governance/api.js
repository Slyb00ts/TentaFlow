// ============ File: api.js - Keep each drill-down, edit and export in the organization where it started. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { holds } from '/js/lib/session-rights.js';

export const permission = (me, right) => holds(me, `compliance.${right}`);

const results = {
  RunLabels: 'Sources', AssetLabels: 'Labels', TaskChoices: 'Choices', ListMembers: 'Members', ListAssets: 'Assets', GetAsset: 'Asset', ReviewAsset: 'Saved',
  ListRecords: 'Records', GetRecord: 'Record', SaveRecord: 'Saved', ListTasks: 'Tasks',
  GetTask: 'Task', UpdateTask: 'Saved', Export: 'File', Download: 'File',
  Policy: 'Policy', InstallDetector: 'Policy', SetPolicy: 'Saved', TrainingTargets: 'TrainingTargets', TrainingPage: 'File',
};

export async function connectData() {
  const me = await ApiBinary.one('authMeRequest');
  const orgId = me.orgId;
  async function send(action, fields, { signal } = {}) {
    signal?.throwIfAborted();
    if (!orgId) throw new Error(I18n.t('governance.select_org'));
    const extended = ['InstallDetector', 'Export', 'PrepareTraining'].includes(action);
    const answer = await ApiBinary.action('governanceRequest', { orgId, action, fields }, {
      timeoutMs: extended ? 30 * 60_000 : 60_000,
    });
    signal?.throwIfAborted();
    const type = action === 'PrepareTraining' ? (fields.approval ? 'Saved' : 'TrainingReview') : results[action];
    if (answer.orgId !== orgId || !Object.hasOwn(answer.result ?? {}, type)) {
      throw new Error(I18n.t('governance.session_changed'));
    }
    return answer.result[type];
  }
  return { me, orgId, can: (right) => permission(me, right), send };
}

/// Every recorded call of one run, with the task it belongs to and the names of
/// what it read, as far as this reader may see them.
export async function runAttempts(api, runId, signal) {
  if (!api?.can('jobs.read')) return [];
  const attempts = [];
  let offset = 0;
  let tasks;
  do {
    tasks = await api.send('ListTasks', { query: runId, offset, limit: 50 }, { signal });
    for (const task of tasks.rows) {
      if (task.runId !== runId) continue;
      for (let at = 0; at < Number(task.attempts); at += 40) {
        const page = await api.send('GetTask', { taskId: task.taskId, offset: at }, { signal });
        if (page.row.runId !== runId) throw new Error(I18n.t('governance.session_changed'));
        const names = new Map(page.inputs.map((input) => [input.assetId + input.versionId, input]));
        for (const attempt of page.attempts) {
          attempts.push({
            ...attempt, taskId: task.taskId, task: { operation: task.operation, versions: page.versions },
            inputs: attempt.inputs.map((input) => ({ ...input, asset: names.get(input.assetId + input.versionId) })),
          });
        }
      }
    }
    offset += tasks.rows.length;
  } while (tasks.rows.length && offset < Number(tasks.total));
  return attempts;
}

/// The event buses this reader may open, each under the name it was given.
export async function busInstances() {
  const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
  return apps.filter((app) => app.packageId === 'tentabus' && app.addonId)
    .map((app) => ({ id: String(app.addonId), name: (app.titleKey && I18n.t(app.titleKey)) || app.title || '' }));
}
