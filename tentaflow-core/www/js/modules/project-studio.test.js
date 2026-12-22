// ============ File: project-studio.test.js - Project access and member editor behavior through the real screen ============

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test, { after, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { PROJECT_AREAS, BUILTIN_FUNCTIONS } from './project-studio-access.js';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS', 'navigator']) {
  if (globalThis[name] === undefined) globalThis[name] = window[name];
}
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
// happy-dom has no canvas backend; the code editor only needs character width.
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (text) => ({ width: String(text).length * 7 }) });
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, options) => {
  const match = /^\/i18n\/(\w+)\.json$/.exec(String(url));
  if (match) return Promise.resolve(new Response(readFileSync(new URL(`../../i18n/${match[1]}.json`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } }));
  if (String(url).startsWith('/css/')) return Promise.resolve(new Response(readFileSync(new URL(`../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'text/css' } }));
  return hostFetch(url, options);
};
const { I18n } = await import('../i18n.js');
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { Router } = await import('../router.js');
const { default: screen } = await import('./project-studio.js');
afterEach(() => screen.unmount());
after(async () => { screen.unmount(); await window.happyDOM.close(); });
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const calls = [];
const navigation = [];
ApiBinary.client = async () => ({ addUnsolicitedListener() {} });
ApiBinary.subscribe = async (kind, payload) => { calls.push({ kind, payload }); throw new Error(`unexpected stream ${kind}`); };
Router.navigate = async (view, params) => { navigation.push({ view, params }); return true; };

function access(overrides = {}) {
  return { hasAccess: true, projectAdmin: false, appAdmin: false, isOwner: false,
    archived: false, ended: false, functions: [], expiresAt: null, enabledModules: ['knowledge', 'tasks'],
    areas: PROJECT_AREAS.map((area) => ({ area, enabled: ['knowledge', 'repos', 'tasks', 'board', 'sprints', 'settings'].includes(area), level: 'none' })),
    canCreateTasks: true, canManageMembers: false, canManageSettings: false, ...overrides };
}

function catalogue() {
  return BUILTIN_FUNCTIONS.map((definition) => ({ ...definition,
    functionId: definition.functionId,
    name: definition.functionId === 'developer' ? 'Engineering' : definition.name,
    grants: PROJECT_AREAS.map((area) => ({ area, level: area === 'knowledge' ? 'read' : 'none' })),
  }));
}

function taskTypes() {
  return ['feature', 'defect', 'technical', 'security', 'subtask', 'epic'].map((typeId, i) => ({ typeId, name: typeId, description: typeId, sortOrder: i * 10, builtIn: true, active: true }));
}

function projectFixture(projectAccess, overrides = {}) {
  return { parentId: null, path: '/p0-project', depth: 1, lifecycle: projectAccess.ended ? 'ended' : 'active', endedAt: null, isPrivate: false, inheritModules: false, inheritTaskTypes: false, taskTypeSourceProjectId: 'p0-project', ownOpenTasks: 0, descendantOpenTasks: 0, myOpenTasks: 0, overdueTasks: 0, canCreateChild: projectAccess.projectAdmin && !projectAccess.archived && !projectAccess.ended, canMove: projectAccess.isOwner && !projectAccess.archived && !projectAccess.ended, canArchive: projectAccess.isOwner && !projectAccess.archived && !projectAccess.ended, canUnarchive: projectAccess.isOwner && projectAccess.archived, canDelete: projectAccess.isOwner, canEnd: projectAccess.isOwner && !projectAccess.archived && !projectAccess.ended, canResume: projectAccess.isOwner && projectAccess.ended, canExport: projectAccess.projectAdmin && projectAccess.hasAccess, projectId: 'p0-project', name: 'Workflow', description: '', template: 'custom', status: projectAccess.archived ? 'archived' : 'active', modules: ['knowledge', 'tasks'], keyPrefix: 'WF', keyPrefixLocked: false, access: projectAccess, memberCount: 3, ...overrides };
}

async function mount(projectAccess, overrides = {}, params = null) {
  screen.unmount();
  calls.length = 0;
  navigation.length = 0;
  const project = projectFixture(projectAccess);
  const fixtures = {
    // An AuthMe role never substitutes for project or application permissions.
    authMeRequest: { userId: new Uint8Array(16), username: 'Creator', role: 'admin' },
    projectStudioProjectTreeRequest: { projects: [project], breadcrumbs: [], canCreate: false, canAdminister: false },
    projectStudioCatalogueGetRequest: { functions: catalogue() },
    projectStudioProjectGetRequest: { project },
    projectStudioOverviewRequest: { kpis: {}, activity: [] },
    projectStudioNotificationsListRequest: { notifications: [], unreadCount: 0 },
    projectStudioMembersListRequest: { members: [] },
    projectStudioTaskSaveRequest: { taskId: 'created-task', taskNo: 1, taskKey: 'WF-1', eventIds: [1] },
    projectStudioTaskTypesListRequest: { types: taskTypes(), sourceProjectId: 'p0-project' },
    projectStudioTaskKeyResolveRequest: (input) => {
      assert.notEqual(input.taskKey != null, input.taskId != null, 'the resolver receives exactly one task identity');
      assert.equal(input.originProjectId != null, input.originEventId != null, 'origin metadata is supplied as a complete pair');
      return { projectId: 'p0-project', taskId: input.taskId || 'task-one', currentKey: input.taskKey || 'WF-7', eventId: input.originEventId == null ? null : Number(input.originEventId) };
    },
    projectStudioProjectInheritancePreviewRequest: { currentModules: project.modules, proposedModules: project.modules, currentTaskTypes: taskTypes(), proposedTaskTypes: taskTypes() },
    ...overrides,
  };
  ApiBinary.one = async (kind, payload) => {
    calls.push({ kind, payload });
    if (!(kind in fixtures)) throw new Error(`unexpected request ${kind}`);
    const result = await (typeof fixtures[kind] === 'function' ? fixtures[kind](payload) : fixtures[kind]);
    if (kind === 'projectStudioTasksListRequest') {
      const rows = result.tasks.map((task) => ({ projectId: 'p0-project', projectName: 'Workflow', taskTypeName: task.taskType, resolution: null, resolutionReason: null, ...task }));
      const summary = { todo: rows.filter((task) => task.status === 'todo').length, inProgress: rows.filter((task) => task.status === 'in_progress').length, review: rows.filter((task) => task.status === 'review').length, done: rows.filter((task) => task.status === 'done').length, ownTotal: result.total, descendantTotal: 0, sourceRevision: 1, appliedRevision: 1, indexedAt: '2026-10-01T12:00:00Z' };
      return { summary, ...result, tasks: rows };
    }
    return result;
  };
  document.body.innerHTML = `<main>${screen.render()}</main>`;
  await screen.mount(params || {});
  if (params) return;
  document.querySelector('#ps-filter').dispatchEvent(new CustomEvent('change', { detail: { id: 'all' }, bubbles: true }));
  for (let i = 0; i < 4; i += 1) await flush();
  document.querySelector('[data-project-id]').dispatchEvent(new MouseEvent('click', { bubbles: true }));
  for (let i = 0; i < 8; i += 1) await flush();
}

function tasksAccess(level = 'write', board = 'read') {
  return access({ areas: PROJECT_AREAS.map((area) => ({ area, enabled: true, level: area === 'tasks' ? level : area === 'board' ? board : 'none' })) });
}

test('a project notes watch drops stale pages and closes on revocation or navigation', async (t) => {
  const member = access({
    appAdmin: true,
    canReadLinkedNotes: true,
    areas: [{ area: 'knowledge', enabled: true, level: 'read' }],
  });
  const denied = { ...member, canReadLinkedNotes: false };
  const target = { projectId: 'p0-project', tab: 'notes' };
  const result = {
    _variant: 'ProjectStudioBody.NotesListResponse',
    notes: [{ addonId: 'source', docId: 'private', title: 'Private' }], total: 1,
  };
  const watchers = [];
  let release;
  t.mock.method(ApiBinary, 'subscribe', async (kind, { search }, handlers) => {
    assert.equal(kind, 'projectStudioNotesWatchRequest');
    const watcher = { ...handlers, closed: false };
    watchers.push(watcher);
    if (search === 'old') await new Promise((resolve) => { release = resolve; });
    watcher.onChunk(result);
    return () => { watcher.closed = true; };
  });
  await mount(denied, {}, target);
  assert.equal(watchers.length, 0);

  let rights = member;
  await mount(member, {
    projectStudioProjectGetRequest: () => ({ project: projectFixture(rights) }),
  }, target);
  const table = document.querySelector('#ps-notes-table');
  const box = document.querySelector('#ps-notes-filter');
  const search = (value) => box.dispatchEvent(new CustomEvent('search', { detail: { value } }));
  assert.equal(table.rows.length, 1);
  const unchanged = table.rows[0];
  const delta = (order, changed) => watchers[0].onChunk({
    _variant: 'ProjectStudioBody.NotesChanges', order, changed, total: order.length,
  });
  delta([1, 0], [{ addonId: 'second', docId: 'private', title: 'Another source' }]);
  assert.equal(table.rows[1], unchanged);
  assert.equal(table.rows[0].title, 'Another source');
  delta([], []);
  assert.deepEqual(table.rows, []);
  delta([0], result.notes);
  assert.equal(table.rows.length, 1);
  search('old');
  search('denied');
  watchers[2].onEnd();
  await flush();
  assert.equal(watchers[0].closed, true);
  assert.deepEqual(table.rows, []);
  release();
  await flush();
  assert.equal(watchers[1].closed, true);
  assert.equal(watchers[2].closed, true);
  assert.deepEqual(table.rows, []);
  assert.equal(box.isConnected, true);

  search('current');
  await flush();
  assert.equal(table.rows.length, 1);
  rights = denied;
  watchers[3].onEnd();
  await flush();
  assert.equal(watchers[3].closed, true);
  assert.equal(table.isConnected, false);
  assert.equal(document.querySelector('#ps-notes-table'), null);

  await mount(member, {}, target);
  screen.unmount();
  assert.equal(watchers[4].closed, true);
});

test('a project file and an addon document with the same id stay separate and a revoked answer cannot be reopened', async (t) => {
  const watches = [];
  t.mock.method(ApiBinary, 'subscribe', async (kind, { messageIds }, handlers) => {
    assert.equal(kind, 'projectStudioChatAccessWatchRequest');
    const watch = { ...handlers, messageIds, closed: false };
    watches.push(watch);
    return () => { watch.closed = true; };
  });
  const member = access({
    canReadLinkedNotes: true,
    areas: ['chat', 'knowledge'].map((area) => ({ area, enabled: true, level: 'read' })),
  });
  const doc = { doc_id: 'same', path: 'Shared title', chunk_index: 0 };
  const entry = {
    messageId: '981201990900110001', role: 'assistant', content: 'Protected answer [1] [2]',
    citationsJson: JSON.stringify([
      { ...doc, n: 1, handle: 'project:p0-project', text: 'Project fragment' },
      { ...doc, n: 2, handle: 'addon:journal/entries', author: 'Anna', text: 'Private fragment' },
      { doc_id: 'source-overview', aggregate: true, n: 3, handle: 'addon:journal/entries', text: 'Journal summary' },
    ]),
  };
  const following = { messageId: '981201990900110002', role: 'assistant', content: 'Ordinary reply' };
  const uncited = { messageId: '981201990900110003', role: 'assistant', content: 'Uncited private reply' };
  let granted = true;
  let visible = true;
  Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
  t.after(() => { delete document.visibilityState; });
  await mount(member, {
    projectStudioChatsListRequest: () => ({ chats: [{ chatId: 'chat-one', title: 'Private',
      previewMessageId: visible ? uncited.messageId : '', lastMessagePreview: visible ? uncited.content : '' }] }),
    projectStudioChatHistoryRequest: ({ beforeMessageId }) => {
      if (beforeMessageId) {
        assert.equal(beforeMessageId, '981201990900110002');
        return { messages: granted ? [entry] : [] };
      }
      return { messages: [granted && entry, visible && uncited, following].filter(Boolean) };
    },
  }, { projectId: 'p0-project', tab: 'chat' });
  const shell = document.querySelector('#ps-chat-shell');
  assert.equal(watches.length, 0);
  assert.equal(shell.hasAttribute('data-checking-access'), true);
  delete document.visibilityState;
  document.dispatchEvent(new Event('visibilitychange'));
  await flush();
  const confirmed = { _variant: 'ProjectStudioBody.ChatVisibility', hiddenMessageIds: [] };
  watches.at(-1).onChunk(confirmed);
  assert.equal(shell.hasAttribute('data-checking-access'), false);
  document.querySelector('[data-conv="chat-one"]').click();
  await flush();
  const sources = document.querySelectorAll('#ps-chat-msgs [data-cite]');
  assert.equal(sources.length, 3);
  assert.match(sources[1].textContent, /Anna/);
  const stable = document.querySelector('#ps-chat-msgs').lastElementChild;
  const conversation = document.querySelector('[data-conv="chat-one"]');
  conversation.click();
  await flush();
  assert.equal(document.querySelector('#ps-chat-msgs').lastElementChild, stable);
  document.dispatchEvent(new Event('visibilitychange'));
  await flush();
  assert.equal(document.querySelectorAll('#ps-chat-msgs [data-cite]')[1], sources[1]);
  const paused = watches.at(-1);
  Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
  try {
    document.dispatchEvent(new Event('visibilitychange'));
    assert.equal(paused.closed, true);
  } finally {
    delete document.visibilityState;
  }
  document.dispatchEvent(new Event('visibilitychange'));
  await flush();
  const watch = watches.at(-1);
  paused.onChunk(confirmed);
  assert.equal(shell.hasAttribute('data-checking-access'), true);
  watch.onChunk(confirmed);
  assert.equal(shell.hasAttribute('data-checking-access'), false);
  assert.deepEqual(watch.messageIds.sort(), [entry.messageId, following.messageId, uncited.messageId]);
  visible = false;
  watch.onChunk({ _variant: 'ProjectStudioBody.ChatVisibility', hiddenMessageIds: [uncited.messageId] });
  await flush();
  assert.equal(watch.closed, true);
  watch.onEnd();
  assert.doesNotMatch(document.querySelector('#ps-chat-shell').textContent, /Uncited private reply/);
  assert.equal(document.querySelector('#ps-chat-msgs').lastElementChild, stable);
  assert.equal(document.querySelectorAll('#ps-chat-msgs [data-cite]')[1], sources[1]);
  const remaining = document.querySelector('[data-conv="chat-one"]');
  sources[2].click();
  await flush();
  assert.equal(document.querySelector('.ps-cite-frag-text')?.textContent, 'Journal summary');
  assert.equal(document.querySelector('[data-action="open-document"]'), null);
  document.querySelector('[data-action="close-cite"]').click();
  assert.equal(document.querySelector('.ps-cite-frag-text'), null);
  sources[1].click();
  await flush();
  const fragment = document.querySelector('.ps-cite-frag-text');
  assert.equal(fragment?.textContent, 'Private fragment');
  document.querySelector('[data-action="open-document"]').click();
  assert.deepEqual(navigation.at(-1), {
    view: 'addon-app', params: { addonId: 'journal', panelId: 'main', itemId: 'same' },
  });
  granted = false;
  sources[1].click();
  await flush();
  assert.equal(document.querySelector('#ps-chat-msgs [data-cite]'), null);
  assert.doesNotMatch(document.querySelector('#ps-chat-msgs').textContent, /Protected answer/);
  assert.equal(document.querySelector('#ps-chat-msgs').firstElementChild, stable);
  assert.equal(document.querySelector('[data-conv="chat-one"]'), remaining);
  screen.unmount();
  assert.ok(watches.every(item => item.closed));
});

function taskFixture(overrides = {}) {
  return { projectId: 'p0-project', projectName: 'Workflow', taskTypeName: 'Technical', resolution: null, resolutionReason: null, taskId: 'task-one', taskNo: 7, taskKey: 'WF-7', taskType: 'technical', title: 'Persistent task', descriptionMd: '', severity: '', priority: 'medium', status: 'in_progress', assignedTo: '', assignedToName: '', dueDate: '', parentTaskId: null, linksJson: '[]', commentCount: 0, createdBy: 'author', createdByName: 'Author', createdAt: '2026-10-01T10:00:00Z', updatedAt: '2026-10-01T10:00:00Z', archivedAt: null, ...overrides };
}

function detailFixture(info, overrides = {}) {
  return { info, descriptionMd: '**Actual description**', attachments: [], comments: [], taskLinks: [], events: [], eventsHasMore: false, statusDurations: [], handoverCommentId: null, ...overrides };
}

async function openTasks() {
  document.querySelector('#ps-project-tabs').dispatchEvent(new CustomEvent('change', { detail: { value: 'tasks' }, bubbles: true }));
  for (let i = 0; i < 6; i += 1) await flush();
}

async function openTaskCard() {
  await openTasks();
  const table = document.querySelector('#ps-tasks-table');
  table.dispatchEvent(new CustomEvent('row-click', { detail: { row: table.rows[0] }, bubbles: true }));
  for (let i = 0; i < 8; i += 1) await flush();
  assert.ok(document.querySelector('#ps-task-title'));
}

const click = (element) => { assert.ok(element); element.dispatchEvent(new MouseEvent('click', { bubbles: true })); };
const settle = async () => { for (let i = 0; i < 8; i += 1) await flush(); };

for (const taskType of ['technical', 'subtask']) test(`${taskType} creation preserves the chosen Epic after input blur and Save`, async () => {
  const epic = taskFixture({ taskId: 'epic-id', taskKey: 'WF-1', taskType: 'epic', title: 'Epic parent' });
  await mount(tasksAccess(), { projectStudioTasksListRequest: { tasks: [epic], total: 1 } });
  click(document.querySelector('[data-new-task]')); await settle();
  const title = document.querySelector('#ps-task-title input');
  title.value = 'Task with a persisted parent'; title.dispatchEvent(new Event('input', { bubbles: true }));
  const type = document.querySelector('#ps-task-type select');
  type.value = taskType; type.dispatchEvent(new Event('change', { bubbles: true })); await settle();
  const save = document.querySelector('tf-window tf-button[data-action="save"]');
  if (taskType === 'subtask') {
    click(save); await settle();
    assert.equal(calls.some((call) => call.kind === 'projectStudioTaskSaveRequest'), false, 'a subtask without a selected parent is rejected');
    assert.match(document.querySelector('[data-form-error]').textContent, /parent/i);
  }
  const parent = document.querySelector('#ps-task-parent');
  const input = parent.querySelector('input');
  input.focus(); input.value = 'WF-1'; input.dispatchEvent(new Event('input', { bubbles: true })); await settle();
  parent.querySelector('[role="option"]').dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
  input.blur(); input.dispatchEvent(new Event('change', { bubbles: true }));
  click(save); await settle();
  const writes = calls.filter((call) => call.kind === 'projectStudioTaskSaveRequest');
  assert.equal(writes.length, 1);
  assert.equal(writes[0].payload.parentTaskId, 'epic-id');
  assert.equal(writes[0].payload.taskType, taskType);
});

test('history resolves authorized task labels asynchronously and keeps denied references private', async () => {
  const info = taskFixture();
  let release;
  const resolved = new Promise((resolve) => { release = resolve; });
  const deniedId = 'private-task-id';
  const event = (id, kind, before, after) => ({ eventId: id, taskId: info.taskId, at: '2026-10-01T11:00:00Z', actorKind: 'user', actorId: 'removed-person-id', kind, beforeJson: JSON.stringify(before), afterJson: JSON.stringify(after) });
  const events = [event(9, 'parent_task_id', 'previous-parent-id', null),
    event(8, 'link_deleted', { link_id: 4, source_task_id: info.taskId, target_task_id: deniedId, kind: 'related', lag_days: 0 }, null),
    event(7, 'created', null, { task_type: 'release_review', priority: 'high', status: 'review', parent_task_id: 'previous-parent-id' })];
  await mount(tasksAccess('read'), {
    projectStudioTasksListRequest: { tasks: [info], total: 1 },
    projectStudioTaskTypesListRequest: { types: [...taskTypes(), { typeId: 'release_review', name: 'Release review', description: '', active: false, builtIn: false, sortOrder: 70 }] },
    projectStudioTaskGetRequest: async ({ taskId, projectId }) => {
      assert.equal(projectId, 'p0-project');
      if (taskId === info.taskId) return { detail: detailFixture(info, { events }) };
      if (taskId === 'previous-parent-id') { await resolved; return { detail: detailFixture(taskFixture({ taskId: taskId, taskKey: 'WF-1', title: '<Saved parent>' })) }; }
      if (taskId === deniedId) throw new Error('Project access was denied');
      throw new Error(`unexpected task ${taskId}`);
    },
  });
  await openTaskCard();
  const history = document.querySelector('#ps-task-history');
  assert.equal(history.textContent.includes('previous-parent-id'), false);
  assert.equal(history.textContent.includes(deniedId), false);
  assert.match(history.textContent, /Record unavailable or removed/);
  release(); await settle();
  assert.match(history.textContent, /WF-1 · <Saved parent>/);
  assert.match(history.textContent, /Release review/);
  assert.match(history.textContent, /High/);
  assert.ok(history.textContent.includes(I18n.t('project_studio.task_status_review')));
  assert.match(history.textContent, /Related/);
  assert.equal(history.textContent.includes('removed-person-id'), false);
  assert.equal(history.textContent.includes('release_review'), false);
  assert.equal(history.textContent.includes('Relationship identifier'), false);
  assert.equal(history.querySelector('saved'), null);
  assert.equal(calls.filter((call) => call.kind === 'projectStudioTaskGetRequest' && call.payload.taskId === deniedId).length, 1);
});

function treeProject(id, name, projectAccess, overrides = {}) {
  return projectFixture(projectAccess, { projectId: id, name, path: `/${id}`, taskTypeSourceProjectId: id, keyPrefix: id === 'p0-project' ? 'WF' : 'CH', ...overrides });
}

function treeFixtures(projects, overrides = {}) {
  return {
    projectStudioProjectTreeRequest: { projects, breadcrumbs: [], canCreate: false, canAdminister: false },
    projectStudioProjectGetRequest: ({ projectId }) => ({ project: projects.find((project) => project.projectId === projectId) }),
    projectStudioTaskTypesListRequest: ({ projectId }) => ({ types: taskTypes(), sourceProjectId: projects.find((project) => project.projectId === projectId).taskTypeSourceProjectId }),
    ...overrides,
  };
}

test('unarchive does not expose a mutation or scope preview without current ownership', async () => {
  const reader = access({ archived: true });
  const project = treeProject('p0-project', 'Archived read-only project', reader);
  await mount(reader, treeFixtures([project]), {});
  document.querySelector('#ps-filter').dispatchEvent(new CustomEvent('change', { detail: { id: 'all' }, bubbles: true })); await settle();
  const card = document.querySelector('[data-project-id="p0-project"]');
  assert.equal(card.querySelector('tf-menu-item[action="unarchive"]'), null);
  card.querySelector('tf-menu').dispatchEvent(new CustomEvent('action', { detail: { action: 'unarchive' }, bubbles: true })); await settle();
  assert.equal(document.querySelector('[data-archive-scope]'), null);
  assert.equal(calls.some((call) => ['projectStudioProjectScopePreviewRequest', 'projectStudioProjectArchiveRequest'].includes(call.kind)), false);
});
