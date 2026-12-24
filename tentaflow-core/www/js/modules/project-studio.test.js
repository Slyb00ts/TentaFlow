// ============ File: project-studio.test.js - Project access and member editor behavior through the real screen ============

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test, { after, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { PROJECT_AREAS, BUILTIN_FUNCTIONS, projectTabs, serviceSide } from './project-studio-access.js';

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
// A test may mock the timers of the screen, but not those it waits with.
const wait = globalThis.setTimeout;
const flush = () => new Promise((resolve) => { wait(resolve, 0); });
const calls = [];
const navigation = [];
const pushListeners = [];
ApiBinary.client = async () => ({ addUnsolicitedListener(listener) { pushListeners.push(listener); } });
ApiBinary.action = (kind, payload) => ApiBinary.one(kind, payload);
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

const sourceWriter = () => access({ areas: PROJECT_AREAS.map((area) => ({ area, enabled: true, level: ['knowledge', 'repos'].includes(area) ? 'write' : 'none' })) });

test('the knowledge source window names and saves exactly the files left on its list', async () => {
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: { sources: [] },
    projectStudioSourceUploadChunkRequest: ({ filename }) => ({ fileRef: `ref-${filename}` }),
    projectStudioSourceCreateRequest: { sourceId: 'new-source', jobId: null },
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  document.querySelector('#ps-add-source').dispatchEvent(new MouseEvent('click', { bubbles: true }));
  await settle();
  const win = document.querySelector('.ps-source-form').closest('tf-window');
  const drop = (id, ...names) => {
    const event = new Event('drop', { bubbles: true, cancelable: true });
    event.dataTransfer = { files: names.map((name) => new File([name], name)) };
    win.querySelector(`${id} [role="button"]`).dispatchEvent(event);
  };
  const caption = (id) => win.querySelector(`${id} .tf-file-input-display`).textContent;
  const listed = () => [...win.querySelectorAll('[data-file-list] .ps-af-name')].map((row) => row.textContent);

  drop('#ps-src-files', 'a.txt', 'b.txt');
  drop('#ps-src-files', 'c.txt', 'a.txt');
  assert.deepEqual(listed(), ['a.txt', 'b.txt', 'c.txt']);
  assert.equal(caption('#ps-src-files'), '3 files selected');
  drop('#ps-src-files');
  click(win.querySelector('[data-kind="document"]'));
  assert.equal(caption('#ps-src-files'), '3 files selected');
  click(win.querySelector('[data-file-remove="1"]'));
  assert.equal(caption('#ps-src-files'), '2 files selected');
  click(win.querySelector('[data-file-remove="0"]'));
  assert.equal(caption('#ps-src-files'), 'c.txt');

  click(win.querySelector('[data-kind="zip"]'));
  drop('#ps-src-zip', 'code.zip', 'other.zip');
  assert.equal(caption('#ps-src-zip'), 'code.zip');
  click(win.querySelector('[data-kind="document"]'));
  assert.deepEqual([caption('#ps-src-files'), caption('#ps-src-zip'), listed()], ['', '', []]);

  drop('#ps-src-files', 'd.txt', 'e.txt');
  click(win.querySelector('[data-file-remove="0"]'));
  win.querySelector('#ps-src-name').value = 'Office';
  click(win.querySelector('[data-action="save"]'));
  await settle();
  assert.deepEqual(calls.find((call) => call.kind === 'projectStudioSourceCreateRequest').payload.fileRefs, ['ref-e.txt']);
});

const deferred = () => { let release; const promise = new Promise((resolve) => { release = resolve; }); return { promise, release }; };
async function deleteSource(sourceId) {
  document.querySelector(`[data-source-id="${sourceId}"] [data-source-menu]`).dispatchEvent(new CustomEvent('action', { detail: { action: 'delete' }, bubbles: true }));
  await settle();
  // A closed window stays in the document while its closing animation runs.
  click([...document.querySelectorAll('.ps-project-window [data-action="confirm"]')].at(-1));
  await settle();
}

test('files and search leave a deleted source: the next one is read, and after the last one nothing is', async () => {
  let sources = ['one', 'two'].map((name) => ({ sourceId: `source-${name}`, name, kind: 'document', status: 'ready' }));
  let heldFiles = null;
  let listFails = false;
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: () => { if (listFails) throw new Error('list unavailable'); return { sources: [...sources] }; },
    projectStudioSourceFilesListRequest: async ({ sourceId }) => {
      if (!sources.some((source) => source.sourceId === sourceId)) throw new Error(`source not found: ${sourceId}`);
      await heldFiles?.promise;
      return { files: [{ fileId: `file-${sourceId}`, path: `${sourceId}.txt`, status: 'ready' }], total: 1 };
    },
    projectStudioKbSearchRequest: () => ({ hits: [{ sourceId: 'source-one', sourceName: 'one', fileId: 'file-source-one', filePath: 'source-one.txt', snippet: 'old' }] }),
    projectStudioSourceDeleteRequest: ({ sourceId }) => { sources = sources.filter((source) => source.sourceId !== sourceId); return {}; },
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  const show = async (view) => { document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value: view }, bubbles: true })); await settle(); };
  const search = async (value) => { document.querySelector('#ps-files-filter').dispatchEvent(new CustomEvent('search', { detail: { value } })); await settle(); };
  const read = () => calls.filter((call) => call.kind === 'projectStudioSourceFilesListRequest').map((call) => call.payload.sourceId);
  const files = () => (document.querySelector('#ps-files-tree')?.nodes ?? []).map((node) => node.label);
  const empty = () => document.querySelector('#ps-files-table-host tf-empty-state')?.getAttribute('title');

  const ask = async () => { document.querySelector('#ps-kb-query').value = 'old'; click(document.querySelector('#ps-kb-run')); await settle(); };
  const asked = () => calls.filter((call) => call.kind === 'projectStudioKbSearchRequest').at(-1).payload.sourceIds;

  await show('search');
  document.querySelector('#ps-kb-sources-filter').dispatchEvent(new CustomEvent('change', { detail: { id: 'source-one', active: true } }));
  await ask();
  assert.deepEqual([asked(), document.querySelectorAll('[data-kb-preview]').length], [['source-one'], 1]);
  await show('files');
  assert.deepEqual([read(), files()], [['source-one'], ['source-one.txt']]);
  heldFiles = deferred();
  await search('one');
  const lateOne = heldFiles;
  heldFiles = null;
  await show('sources');
  await deleteSource('source-one');
  calls.length = 0;
  await show('files');
  assert.deepEqual([read(), files()], [['source-two'], ['source-two.txt']]);
  lateOne.release();
  await settle();
  assert.deepEqual(files(), ['source-two.txt'], 'a late answer about the deleted source is not drawn');
  await show('search');
  assert.equal(document.querySelectorAll('[data-kb-preview]').length, 0, 'results of the deleted source are gone');
  await ask();
  assert.deepEqual(asked(), [], 'the deleted source no longer narrows the search');
  await show('files');

  heldFiles = deferred();
  await search('two');
  await show('sources');
  listFails = true;
  await deleteSource('source-two');
  calls.length = 0;
  await show('files');
  heldFiles.release();
  await search('two');
  document.querySelector('#ps-files-mode').dispatchEvent(new CustomEvent('change', { detail: { value: 'table' }, bubbles: true }));
  await settle();
  assert.deepEqual([read(), files(), empty()], [[], [], 'No sources to display']);
  assert.equal(document.querySelector('#ps-files-table-host .ps-form-error'), null);
});

test('adding and deleting a source moves the project counters, and a project left meanwhile never changes the open one', async () => {
  const writer = sourceWriter();
  const projects = [treeProject('p0-project', 'First', writer, { sourceCount: 0 }), treeProject('p1-project', 'Second', writer, { sourceCount: 0 })];
  const stored = { 'p0-project': [], 'p1-project': [] };
  let heldUpload = null;
  let heldList = null;
  await mount(writer, treeFixtures(projects, {
    projectStudioSourcesListRequest: async ({ projectId }) => {
      const sources = [...stored[projectId]];
      if (heldList) await heldList.promise;
      return { sources };
    },
    projectStudioSourceUploadChunkRequest: async ({ filename }) => { await heldUpload?.promise; return { fileRef: `ref-${filename}` }; },
    projectStudioSourceCreateRequest: ({ projectId, name }) => {
      stored[projectId].push({ sourceId: `source-${name}`, name, kind: 'document', status: 'ready' });
      return { sourceId: `source-${name}`, jobId: null };
    },
    projectStudioSourceDeleteRequest: ({ projectId, sourceId }) => { stored[projectId] = stored[projectId].filter((row) => row.sourceId !== sourceId); return {}; },
  }), { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  const counters = () => [document.querySelector('#ps-source-count').textContent.trim(), document.querySelector('#ps-project-tabs tf-tab#knowledge').getAttribute('count')];
  const rows = () => [...document.querySelectorAll('#ps-sources-list [data-source-id]')].map((row) => row.dataset.sourceId);
  const add = async (name) => {
    click(document.querySelector('#ps-add-source'));
    await settle();
    const win = [...document.querySelectorAll('.ps-source-form')].at(-1).closest('tf-window');
    const drop = new Event('drop', { bubbles: true, cancelable: true });
    drop.dataTransfer = { files: [new File(['x'], 'x.txt')] };
    win.querySelector('#ps-src-files [role="button"]').dispatchEvent(drop);
    win.querySelector('#ps-src-name').value = name;
    click(win.querySelector('[data-action="save"]'));
    await settle();
  };
  const open = async (id) => {
    click(document.querySelector('#ps-crumbs a.tf-breadcrumb-item'));
    await settle();
    document.querySelector('#ps-filter').dispatchEvent(new CustomEvent('change', { detail: { id: 'all' }, bubbles: true }));
    await settle();
    click(document.querySelector(`#ps-list-view [data-project-id="${id}"]`));
    await settle();
  };

  assert.deepEqual(counters(), ['0 knowledge sources', null]);
  const shell = document.querySelector('#ps-tab-panel');
  await add('one');
  assert.deepEqual([counters(), rows()], [['1 knowledge source', '1'], ['source-one']]);
  await deleteSource('source-one');
  assert.deepEqual([counters(), rows()], [['0 knowledge sources', null], []]);
  assert.equal(document.querySelector('#ps-tab-panel'), shell, 'the open panel is not rebuilt');

  heldUpload = deferred();
  await add('late');
  await open('p1-project');
  heldUpload.release();
  await settle();
  assert.deepEqual([stored['p0-project'].length, stored['p1-project'].length], [1, 0], 'the source lands in the project it was added in');
  assert.deepEqual(counters(), ['0 knowledge sources', null]);

  await open('p0-project');
  heldList = deferred();
  document.querySelector('#ps-project-tabs').dispatchEvent(new CustomEvent('change', { detail: { id: 'knowledge', value: 'knowledge' }, bubbles: true }));
  await settle();
  const late = heldList;
  heldList = null;
  await open('p1-project');
  late.release();
  await settle();
  assert.deepEqual(counters(), ['0 knowledge sources', null]);
});

const RAW_READ = 'internal error: ingest flow failed: vision_parse: dispatcher failed: LlmDispatcher execute_chat: dispatch failed for embedded target (1 attempts): internal error: PaddleOCR: recognize zwrócił NULL at http://helios.lan:8090 "Jan Kowalski"';
const RAW_PARTS = /dispatcher|PaddleOCR|NULL|helios|Kowalski|protocol error|file\(s\)/;

test('a file that was not indexed says what happened and what to do, in the log, its source and the file list, never in the words of the server', async (t) => {
  const source = (sourceId, fileCount, error, extra = {}) => ({ sourceId, name: sourceId, kind: 'document', status: 'error', fileCount, error, ...extra });
  const file = (path, error = '') => ({ fileId: path, path, status: error ? 'error' : 'ready', error });
  let job = { jobId: 'job', sourceId: 'live', status: 'running', filesTotal: 3, filesDone: 0 };
  const stored = { one: [file('scan.png', RAW_READ)], many: [file('a.png', RAW_READ), file('b.docx', 'word_extract: join'), file('c.txt')] };
  let feed;
  t.mock.method(ApiBinary, 'subscribe', async (kind, payload, handlers) => { feed = (line) => handlers.onChunk({ _variant: 'ProjectStudioBody.IngestStreamChunk', kind: 'log', line }); return () => {}; });
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: () => ({ sources: [
      source('one', 1, '1 of 1 file(s) failed'), source('many', 3, '2 of 3 file(s) failed'), source('part', 40, '1 of 1 file(s) failed'),
      source('live', 3, null, { status: 'indexing', lastJob: job }),
    ] }),
    projectStudioSourceFilesListRequest: ({ sourceId }) => ({ files: stored[sourceId], total: stored[sourceId].length }),
    projectStudioIngestStatusRequest: () => ({ job }),
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  const said = (id) => { const row = document.querySelector(`[data-source-id="${id}"]`); return [row.querySelector('.ps-source-error').textContent, row.querySelector('.ps-source-hint span').textContent]; };
  const retry = 'Run the indexing again. If it happens again, tell your administrator.';

  assert.deepEqual(said('one'), ['The file was not indexed. The text could not be read from the image or scan.', retry]);
  assert.deepEqual(said('many'), ['2 of 3 files were not indexed.', 'The causes are shown next to the files.']);
  assert.deepEqual(said('part'), ['One file was not indexed.', 'The causes are shown next to the files.']);
  assert.deepEqual(calls.filter((call) => call.kind === 'projectStudioSourceFilesListRequest').map((call) => call.payload.sourceId), ['one'], 'only the only file of a source is asked for');
  const details = document.querySelector('[data-source-id="one"] tf-disclosure');
  assert.equal(details.open, false);
  assert.deepEqual([...details.querySelectorAll('dd')].map((el) => el.textContent), ['vision_parse']);

  feed(`a.png failed: ${RAW_READ}`);
  feed(`b.png failed: ${RAW_READ}`);
  feed('c.bin failed: something new at helios.lan');
  assert.deepEqual(document.querySelector('[data-job-log]').textContent.split('\n'), [
    'a.png: not indexed. The text could not be read from the image or scan.', retry,
    'b.png: not indexed. The text could not be read from the image or scan.',
    'c.bin: not indexed. The cause was not recognised.',
  ]);
  assert.doesNotMatch(document.querySelector('#ps-kb-host').textContent, RAW_PARTS);

  click(document.querySelector('[data-source-id="many"] .ps-source-hint tf-button'));
  await settle();
  const notes = document.querySelector('#ps-files-table').rows.map((row) => row.note);
  assert.match(notes[0], /could not be read from the image or scan\..*Run the indexing again\./);
  assert.match(notes[1], /content of the file could not be read\..*add it again\./);
  assert.equal(notes[2], '-');
  assert.doesNotMatch(notes.join(), RAW_PARTS);
});

test('a source that lacks only its graph is ready for its reader and leads whoever may build it to the graph, and any other failure stays one', async () => {
  const source = (sourceId, fileCount, error, extra = {}) => ({ sourceId, name: sourceId, kind: 'document', status: 'error', fileCount, chunkCount: fileCount, error, ...extra });
  const sources = [
    source('scan', 1, 'TentaGraf failed for 1 of 1 file(s)'), source('many', 5, 'TentaGraf failed for 2 of 5 file(s)'),
    // The last job built the graph of one file again: what the four others went through is not known.
    source('part', 5, 'TentaGraf failed for 1 of 1 file(s)'),
    source('both', 5, '1 of 5 file(s) failed; TentaGraf failed for 2 of 5 file(s)'), source('other', 1, 'TentaGraf failed for 1 of 1 file(s); something new'),
    source('code', 1, 'TentaGraf failed for 1 of 1 file(s)', { kind: 'git' }),
  ];
  let built = false;
  const open = (access) => mount(access, {
    projectStudioSourcesListRequest: { sources },
    projectStudioKnowledgeGraphRequest: { entities: [], relations: [] },
    projectStudioTentaGrafStatusRequest: () => ({ status: { state: built ? 'building' : 'failed', enabled: true, filesReady: 12, documentsFailed: 5 } }),
    projectStudioTentaGrafBuildRequest: () => { built = true; return { jobIds: ['job'] }; },
  }, { projectId: 'p0-project', tab: 'knowledge' });
  const row = (id) => document.querySelector(`[data-source-id="${id}"]`);
  const look = (id) => [row(id).querySelector('tf-chip').textContent, row(id).classList.contains('is-error'), !!row(id).querySelector('[data-show-graph]')];
  const said = (id) => [row(id).querySelector('.ps-source-error').textContent, row(id).querySelector('.ps-source-hint span').textContent];
  const retry = 'To retry the graph alone, use “Retry failed” in the “Graph” view. It covers every file of the project whose graph could not be built.';
  const ask = 'Ask someone who can change the project knowledge and this source to retry the graph alone.';
  const usable = 'The text is indexed: it can be searched and used in answers.';

  await open(sourceWriter());
  await settle();
  assert.equal(document.querySelector('#ps-kb-host [slot="subtitle"]').textContent, '3 ready, including 3 without a graph · 0 indexing · 3 failed');
  assert.deepEqual([look('scan'), said('scan')], [['ready, no graph', false, true], [`${usable} Only the knowledge graph is missing.`, retry]]);
  assert.deepEqual([look('many'), said('many')], [['ready, no graph', false, true], [`${usable} Without a knowledge graph: 2 of 5 files.`, retry]]);
  assert.deepEqual([look('part'), said('part')], [['error', true, true], ['The last job did not build the knowledge graph for 1 file.', `The list of files shows which files of the source are indexed. ${retry}`]]);
  assert.deepEqual([look('both'), said('both')], [['error', true, false], ['1 of 5 files was not indexed. Without a knowledge graph: 2 of 5 files.', 'The causes are shown next to the files.']]);
  assert.deepEqual([look('other'), said('other')[0]], [['error', true, false], 'Indexing failed. The cause was not recognised.']);

  click(row('scan').querySelector('[data-show-graph]'));
  await settle();
  assert.equal(document.querySelector('#ps-kb-view').getAttribute('value'), 'graph');
  assert.equal(calls.some((call) => call.kind === 'projectStudioTentaGrafBuildRequest'), false, 'opening the graph builds nothing');
  click(document.querySelector('[data-tentagraf-build="failed"]'));
  await settle();
  assert.deepEqual(calls.find((call) => call.kind === 'projectStudioTentaGrafBuildRequest').payload, { projectId: 'p0-project', scope: 'failed' });

  const levels = (knowledge, repos) => access({ areas: PROJECT_AREAS.map((area) => ({ area, enabled: true, level: { knowledge, repos }[area] ?? 'none' })) });
  for (const [rights, id] of [[levels('read', 'none'), 'scan'], [levels('read', 'write'), 'code'], [levels('write', 'read'), 'code']]) {
    await open(rights);
    await settle();
    assert.deepEqual([look(id), said(id)[1]], [['ready, no graph', false, false], ask]);
    assert.equal(calls.some((call) => /TentaGraf|KnowledgeGraph|SourceFilesList/.test(call.kind)), false, 'the row asks for nothing more');
  }
});

test('the graph follows a running build to its end, and asks for nothing once it was left', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let status = { state: 'building', enabled: true, filesReady: 1, documentsFailed: 1 };
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: { sources: [] },
    projectStudioKnowledgeGraphRequest: { entities: [], relations: [] },
    projectStudioTentaGrafStatusRequest: () => ({ status }),
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  const show = async (view) => { document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value: view }, bubbles: true })); await settle(); };
  const asked = () => calls.filter((call) => call.kind === 'projectStudioTentaGrafStatusRequest').length;
  const later = async () => { t.mock.timers.tick(3000); await settle(); };
  const shown = () => document.querySelector('[data-tentagraf-state]').dataset.tentagrafState;

  await show('graph');
  await later();
  assert.deepEqual([asked(), shown()], [2, 'building']);
  status = { ...status, state: 'ready', documentsReady: 1, documentsFailed: 0 };
  await later();
  assert.equal(shown(), 'ready');
  const done = asked();
  await later();
  assert.equal(asked(), done);

  status = { ...status, state: 'building' };
  await show('sources');
  await show('graph');
  await show('sources');
  const left = asked();
  await later();
  assert.equal(asked(), left);
});

const refusalOf = (code, message) => Object.assign(new Error(message), { code });
const NOT_TEXT = 'protocol error BadRequest: preview available only for text files';

// Two scans and a text file in the tree of files. `asks` holds the requests for indexed text and
// `draws` those for pages of the original, whose answers the test gives by hand.
async function mountIndexedFiles(overrides = {}) {
  const asks = [];
  const draws = [];
  const file = (fileId, path) => ({ fileId, path, status: 'ready', chunkCount: 3 });
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: { sources: [{ sourceId: 'scans', name: 'Scans', kind: 'document', status: 'ready' }] },
    projectStudioSourceFilesListRequest: { files: [file('one', 'one.pdf'), file('two', 'two.png'), file('note', 'note.txt')], total: 3 },
    projectStudioSourceFilePreviewRequest: ({ fileId }) => {
      if (fileId !== 'note') throw refusalOf('BadRequest', NOT_TEXT);
      return { content: 'original', mime: 'text/plain', truncated: false };
    },
    projectStudioKbSearchRequest: { hits: [{ sourceId: 'scans', sourceName: 'Scans', fileId: 'one', filePath: 'one.pdf', chunkIndex: 1, snippet: 'x' }] },
    projectStudioSourceFileIndexedTextRequest: (payload) => new Promise((resolve, reject) => { asks.push({ payload, resolve, reject }); }),
    projectStudioSourceFilePageRequest: (payload) => new Promise((resolve, reject) => { draws.push({ payload, resolve, reject }); }),
    ...overrides,
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value: 'files' }, bubbles: true }));
  await settle();
  return {
    asks,
    draws,
    pick: async (fileId) => { document.querySelector('#ps-files-tree').dispatchEvent(new CustomEvent('select', { detail: { id: `file:${fileId}` } })); await settle(); },
    pane: () => document.querySelector('#ps-files-preview [data-preview]'),
    part: (revision, from, texts, total = 3, mime = 'application/pdf') => ({ revision, total, mime, fragments: texts.map((text, i) => ({ index: from + i, text })) }),
    rightsChanged: async () => { for (const tell of pushListeners) tell({ body: { _variant: 'AddonPermissionChangedEventBody' } }); await settle(); },
  };
}

test('a scan shows its numbered fragments from one indexing of the file, part by part, and a text file only its original', async () => {
  const { asks, pick, pane, part, rightsChanged } = await mountIndexedFiles();
  await pick('one');
  asks[0].resolve(part('r1', 0, ['<img src=x onerror=alert(1)> 100 zł', 'second']));
  await settle();
  assert.equal(pane().querySelector('img'), null, 'the text of a document is never markup');
  assert.deepEqual([...pane().querySelectorAll('.ps-index-frag')].map((el) => [...el.children].map((child) => child.textContent)), [
    ['Passage 1 · 35 characters', '<img src=x onerror=alert(1)> 100 zł'], ['Passage 2 · 6 characters', 'second'],
  ]);
  assert.match(pane().textContent, /Text from the index.*left out some pages.*may contain errors.*2 of 3 passages loaded/s);

  const more = pane().querySelector('[data-index-more]');
  click(more); click(more);
  await settle();
  assert.deepEqual(asks.map(({ payload }) => payload), [
    { projectId: 'p0-project', fileId: 'one', revision: '', offset: 0, limit: 50 },
    { projectId: 'p0-project', fileId: 'one', revision: 'r1', offset: 2, limit: 50 },
  ], 'a second click does not read a part twice');
  asks[1].reject(refusalOf('Disconnected', 'connection lost at helios.lan'));
  await settle();
  assert.match(pane().textContent, /second.*could not be loaded/s, 'a lost connection takes nothing off the screen');
  assert.doesNotMatch(pane().textContent, /helios/);
  click(more);
  await settle();
  asks[2].reject(refusalOf('Conflict', 'the file was indexed again; read its text from the beginning'));
  await settle();
  assert.match(pane().textContent, /indexed again in the meantime/);
  assert.equal(pane().querySelector('.ps-index-frag'), null, 'parts of two indexings are never mixed');

  click(pane().querySelector('[data-index-start]'));
  await settle();
  assert.equal(asks[3].payload.revision, '');
  asks[3].resolve(part('r2', 0, ['a', 'b', 'c']));
  await settle();
  assert.equal(pane().querySelector('[data-index-more]').hidden, true);
  await rightsChanged();
  assert.deepEqual(asks[4].payload, { projectId: 'p0-project', fileId: 'one', revision: 'r2', offset: 0, limit: 0 });
  asks[4].reject(refusalOf('NotFound', 'file not found'));
  await settle();
  assert.equal(document.querySelector('.ps-index-frag, .ps-compare'), null, 'nothing of a file out of reach stays');

  await pick('note');
  assert.equal(pane().querySelector('tf-code-editor').value, 'original');
  assert.equal(asks.length, 5);
});

test('a scan is shown page by page beside its text, and a withdrawn right takes the picture and the names away', async (t) => {
  const pictures = new Set();
  t.mock.method(URL, 'createObjectURL', (blob) => { const url = `blob:${blob.type}:${blob.size}:${pictures.size}`; pictures.add(url); return url; });
  t.mock.method(URL, 'revokeObjectURL', (url) => { pictures.delete(url); });
  let allowed = true;
  const { asks, draws, pick, pane, part, rightsChanged } = await mountIndexedFiles({
    projectStudioSourcesListRequest: () => {
      if (!allowed) throw refusalOf('PolicyDenied', 'project area access denied');
      return { sources: [{ sourceId: 'scans', name: 'Scans', kind: 'document', status: 'ready' }] };
    },
    projectStudioSourceFileOriginalRequest: () => { if (!allowed) throw refusalOf('PolicyDenied', 'project area access denied'); return {}; },
  });
  const drawn = (pages, size) => ({ image: new Uint8Array(size), pages, revision: 'v1' });
  const button = (name) => pane().querySelector(`.ps-original [data-${name}]`);
  await pick('one');
  asks[0].resolve({ ...part('r1', 0, ['[ukryto] 100 zł'], 1), masked: true });
  await settle();
  assert.match(pane().querySelector('.ps-banner-warn').textContent, /cannot be restored from the index.*“Re-index” next to its source/s);

  draws[0].resolve(drawn(4, 10));
  await settle();
  assert.equal(pane().querySelector('.ps-original img').alt, 'Page 1 of 4 of the original');
  for (let i = 0; i < 3; i += 1) click(button('next'));
  await settle();
  draws[1].resolve(drawn(4, 11));
  await settle();
  draws[2].resolve(drawn(4, 12));
  await settle();
  assert.deepEqual(draws.map(({ payload }) => [payload.revision, payload.page]), [['', 0], ['v1', 1], ['v1', 3]], 'a page only passed by is not drawn');
  assert.equal(pane().querySelector('.ps-original img').alt, 'Page 4 of 4 of the original');
  assert.deepEqual([...pictures].length, 1, 'only the page on the screen is kept');

  click(button('back'));
  await settle();
  draws[3].reject(refusalOf('NotAvailable', 'the pages of this file cannot be drawn'));
  await settle();
  assert.equal(pane().querySelector('.ps-original img'), null);
  assert.match(pane().querySelector('.ps-original').textContent, /Download the original to open it/);
  assert.equal(button('pages').hidden, false, 'one page that cannot be drawn leaves the way to the others');
  click(button('back'));
  await settle();
  draws[4].resolve(drawn(4, 13));
  await settle();
  assert.equal(pictures.size, 1);

  allowed = false;
  await rightsChanged();
  assert.equal(pictures.size, 0);
  assert.equal(document.querySelector('.ps-compare, #ps-files-tree'), null);
  assert.doesNotMatch(document.querySelector('#ps-kb-host').textContent, /Scans|one\.pdf|two\.png/);
  assert.match(document.querySelector('#ps-kb-host').textContent, /Access denied/i);
});

test('an open scan follows an indexing started by someone else, and keeps its page until the file is another one', async (t) => {
  t.mock.method(URL, 'createObjectURL', () => 'blob:page');
  t.mock.method(URL, 'revokeObjectURL', () => {});
  const row = { fileId: 'one', path: 'one.pdf', sizeBytes: 10 };
  let stored = { ...row, status: 'ready', chunkCount: 1, updatedAt: '2026-12-01 10:00:00', sha256: 'v1', error: null };
  const checks = [];
  const lists = () => calls.filter((call) => call.kind === 'projectStudioSourceFilesListRequest').length;
  const { asks, draws, pick, pane, part } = await mountIndexedFiles({
    projectStudioSourceFilesListRequest: () => ({ files: stored ? [{ ...stored }] : [], total: stored ? 1 : 0 }),
    projectStudioSourceFileOriginalRequest: (payload) => {
      checks.push(payload);
      if (payload.revision !== stored.sha256) throw refusalOf('Conflict', 'the file was replaced by another version');
      return {};
    },
  });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const later = async (ms) => { t.mock.timers.tick(ms); await settle(); };
  const page = () => pane().querySelector('.ps-original img')?.alt;
  const status = () => document.querySelector('[data-file-status]').textContent.trim();
  await pick('one');
  draws[0].resolve({ image: new Uint8Array(1), pages: 2, revision: 'v1' });
  asks[0].resolve(part('r1', 0, ['before'], 1));
  await settle();
  click(pane().querySelector('[data-next]'));
  await settle();
  draws[1].resolve({ image: new Uint8Array(1), pages: 2, revision: 'v1' });
  await settle();
  const sheet = pane().querySelector('[data-sheet]');
  const zoom = () => pane().querySelector('[data-zoom]').getAttribute('label');
  assert.equal(zoom(), 'Enlarge');
  click(pane().querySelector('[data-zoom]'));
  assert.equal(zoom(), 'Reduce');
  sheet.focus();

  stored = { ...stored, status: 'indexing', updatedAt: '2026-12-01 10:01:00' };
  await later(10000);
  assert.equal(status(), 'indexing');
  asks[1].reject(refusalOf('NotAvailable', 'the file is not in the index'));
  await settle();
  assert.match(pane().textContent, /not in the index now/);
  assert.doesNotMatch(pane().textContent, /before/);
  await later(3000);
  assert.equal(asks.length, 2, 'the text is asked for only when the row of the file changed');

  stored = { ...stored, status: 'ready', chunkCount: 2, updatedAt: '2026-12-01 10:02:00' };
  await later(3000);
  assert.deepEqual(asks[2].payload, { projectId: 'p0-project', fileId: 'one', revision: '', offset: 0, limit: 50 });
  asks[2].resolve(part('r2', 0, ['after', 'the end'], 2));
  await settle();
  assert.equal(status(), 'ready');
  assert.match(pane().textContent, /after.*2 of 2 passages/s);
  assert.equal(page(), 'Page 2 of 2 of the original');
  assert.equal(pane().querySelector('[data-sheet]'), sheet);
  assert.equal(document.activeElement, sheet);
  assert.equal(pane().querySelector('.ps-original').classList.contains('is-large'), true);
  assert.deepEqual([draws.length, checks.length], [2, 0], 'the same bytes are neither drawn nor checked again');

  stored = { ...stored, status: 'error', error: RAW_READ, chunkCount: 0, updatedAt: '2026-12-01 10:03:00', sha256: 'v2' };
  await later(10000);
  assert.match(document.querySelector('#ps-files-preview').textContent, /could not be read from the image or scan/);
  assert.equal(page(), undefined, 'a page of the version before does not stay');
  assert.match(pane().querySelector('.ps-original').textContent, /replaced by another version/);
  assert.equal(zoom(), 'Enlarge', 'another version starts at its normal size');
  assert.equal(draws.length, 2);

  document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value: 'sources' }, bubbles: true }));
  await settle();
  const asked = lists();
  await later(60000);
  assert.equal(lists(), asked, 'a file that was left is not followed');
});

test('a file out of reach keeps the project open, and a project out of reach is left whole, from any of its views', async (t) => {
  t.mock.method(URL, 'createObjectURL', () => 'blob:page');
  t.mock.method(URL, 'revokeObjectURL', () => {});
  const watches = [];
  t.mock.method(ApiBinary, 'subscribe', async (kind, payload, handlers) => { watches.push(handlers); return () => {}; });
  const project = projectFixture(access({ areas: ['knowledge', 'chat'].map((area) => ({ area, enabled: true, level: 'read' })) }));
  let ended = false;
  let fileGone = false;
  const fixtures = {
    projectStudioProjectTreeRequest: () => ({ projects: ended ? [] : [project], breadcrumbs: [], canCreate: false, canAdminister: false }),
    projectStudioProjectGetRequest: { project },
    projectStudioOverviewRequest: { kpis: {}, activity: [] },
    projectStudioCatalogueGetRequest: { functions: catalogue() },
    projectStudioSourcesListRequest: { sources: [{ sourceId: 'scans', name: 'Scans', kind: 'document', status: 'ready' }] },
    projectStudioSourceFilesListRequest: { files: [{ fileId: 'one', path: 'one.pdf', status: 'ready', chunkCount: 1 }], total: 1 },
    projectStudioSourceFileOriginalRequest: () => { if (fileGone) throw refusalOf('NotFound', 'file not found'); return {}; },
    projectStudioChatsListRequest: () => ({ chats: [{ chatId: 'chat-one', title: 'Private', previewMessageId: '9', lastMessagePreview: 'answer' }] }),
  };
  for (const [kind, answer] of Object.entries(fixtures)) {
    if (kind === 'projectStudioProjectTreeRequest') continue;
    fixtures[kind] = (payload) => {
      if (ended) throw refusalOf('NotFound', 'protocol error NotFound: project not found');
      return typeof answer === 'function' ? answer(payload) : answer;
    };
  }
  const openScan = async () => {
    ended = false;
    const { draws, pick, rightsChanged } = await mountIndexedFiles(fixtures);
    await pick('one');
    draws[0].resolve({ image: new Uint8Array(1), pages: 1, revision: 'v1' });
    await settle();
    assert.ok(document.querySelector('.ps-original img'));
    return rightsChanged;
  };
  const show = (tab) => document.querySelector('#ps-project-tabs')?.dispatchEvent(new CustomEvent('change', { detail: { value: tab }, bubbles: true }));
  const asked = () => calls.filter(({ kind }) => kind === 'projectStudioProjectGetRequest').length;
  const left = () => {
    assert.equal(document.querySelector('#ps-list-view').hidden, false);
    assert.equal(document.querySelector('#ps-project-view').textContent, '');
    assert.doesNotMatch(document.querySelector('main').textContent, /Workflow|Private|NotFound|not found/);
  };

  let recheck = await openScan();
  fileGone = true;
  await recheck();
  assert.equal(document.querySelector('.ps-original'), null);
  assert.match(document.querySelector('#ps-project-view').textContent, /Workflow/);

  fileGone = false;
  recheck = await openScan();
  ended = true;
  await recheck();
  left();
  assert.equal(asked(), 2, 'opened once and asked about once, however many answers were refused');

  await openScan();
  ended = true;
  show('overview'); show('chat');
  await settle();
  left();

  ended = false;
  await mount(project.access, fixtures, { projectId: 'p0-project', tab: 'chat' });
  await settle();
  watches.at(-1).onChunk({ _variant: 'ProjectStudioBody.ChatVisibility', hiddenMessageIds: ['9'] });
  await settle();
  assert.ok(document.querySelector('#ps-chat-shell'), 'one answer out of reach is not the project');
  document.dispatchEvent(new Event('visibilitychange'));
  await settle();
  ended = true;
  watches.at(-1).onEnd();
  await settle();
  left();
});

test('the knowledge is searched once per submitted question, and no other answer is ever shown', async () => {
  const sent = [];
  let allowed = true;
  const { rightsChanged } = await mountIndexedFiles({
    projectStudioSourcesListRequest: () => {
      if (!allowed) throw refusalOf('PolicyDenied', 'project area access denied');
      return { sources: [{ sourceId: 'scans', name: 'Scans', kind: 'document', status: 'ready' }] };
    },
    projectStudioKbSearchRequest: (payload) => new Promise((resolve) => { sent.push({ payload, resolve }); }),
  });
  const show = async (value) => { document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value }, bubbles: true })); await settle(); };
  const box = () => document.querySelector('#ps-kb-query input');
  const type = (text) => { box().value = text; box().dispatchEvent(new Event('input', { bubbles: true })); };
  const run = () => click(document.querySelector('#ps-kb-run'));
  const hit = (snippet) => ({ hits: [{ sourceId: 'scans', sourceName: 'Scans', fileId: 'one', filePath: 'one.pdf', chunkIndex: 0, snippet, score: 0.04 }] });
  const results = () => document.querySelector('#ps-kb-results').textContent;
  await show('search');
  type('Tereza');
  await new Promise((resolve) => { setTimeout(resolve, 250); });
  assert.equal(sent.length, 0, 'typing sends nothing');
  type('Tereza Nováková');
  box().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  run();
  await new Promise((resolve) => { setTimeout(resolve, 250); });
  assert.deepEqual(sent.map(({ payload }) => payload), [{ projectId: 'p0-project', query: 'Tereza Nováková', sourceIds: [], limit: 20 }]);
  type('pickup');
  run();
  sent[1].resolve(hit('newer'));
  await settle();
  sent[0].resolve(hit('older'));
  await settle();
  assert.match(results(), /1 result for “pickup”, best matches first.*newer/s);
  assert.doesNotMatch(results(), /older|0\.04/);

  document.querySelector('#ps-kb-sources-filter').dispatchEvent(new CustomEvent('change', { detail: { id: 'scans', active: true } }));
  click(document.querySelector('#ps-kb-query .tf-searchbox-clear'));
  await settle();
  assert.doesNotMatch(results(), /pickup|newer/, 'a cleared box takes its answer with it');
  type('pickup');
  run();
  type('');
  sent[2].resolve(hit('unwanted'));
  await settle();
  assert.doesNotMatch(results(), /pickup|unwanted/, 'and the one still on its way');
  assert.equal(sent.length, 3, 'clearing sends nothing');
  assert.deepEqual(sent[2].payload.sourceIds, ['scans'], 'the chosen sources stay');

  type('pickup');
  run();
  allowed = false;
  await rightsChanged();
  sent[3].resolve(hit('late'));
  await settle();
  assert.doesNotMatch(document.querySelector('#ps-kb-host').textContent, /late|newer|Scans/);
  assert.equal(sent.length, 4);
});

test('indexed text still on its way is never drawn over another file, in another view or for another account', async () => {
  const { asks, pick, pane, part, rightsChanged } = await mountIndexedFiles();
  await pick('one');
  await pick('two');
  asks[1].resolve(part('r2', 0, ['text of two'], 1, 'image/png'));
  await settle();
  asks[0].resolve(part('r1', 0, ['text of one'], 1));
  await settle();
  assert.match(pane().textContent, /read from the image.*text of two/s);
  assert.doesNotMatch(pane().textContent, /text of one/);

  await pick('one');
  await rightsChanged();
  asks[2].resolve(part('r1', 0, ['allowed before the change'], 1));
  await settle();
  assert.equal(pane().querySelector('.ps-index-frag'), null, 'a first part asked for under the old rights is asked for again');
  asks[3].reject(refusalOf('NotFound', 'project not found'));
  await settle();

  document.querySelector('#ps-kb-view').dispatchEvent(new CustomEvent('change', { detail: { value: 'search' }, bubbles: true }));
  await settle();
  document.querySelector('#ps-kb-query').value = 'x';
  click(document.querySelector('#ps-kb-run'));
  await settle();
  assert.match(document.querySelector('.ps-kb-path').textContent, /^one\.pdf · Passage 2$/);
  const windowText = () => [...document.querySelectorAll('tf-window .ps-index-frag')].map((el) => el.lastElementChild.textContent);
  click(document.querySelector('[data-kb-preview]'));
  await settle();
  asks[4].resolve(part('r1', 0, ['shown in a window'], 1));
  await settle();
  assert.deepEqual(windowText(), ['shown in a window']);
  click([...document.querySelectorAll('[data-action="close-preview"]')].at(-1));
  assert.deepEqual(windowText(), [], 'the closing animation shows no text');
  click(document.querySelector('[data-kb-preview]'));
  await settle();
  ApiBinary.clearSession();
  asks[5].resolve(part('r1', 0, ['of the account that left'], 1));
  await settle();
  assert.deepEqual(windowText(), []);
});

test('a source refused for lack of disk space says so, and the same button adds it once there is space', async () => {
  let full = true;
  await mount(sourceWriter(), {
    projectStudioSourcesListRequest: { sources: [] },
    projectStudioSourceUploadChunkRequest: ({ filename }) => {
      if (full) throw new Error('protocol error BadRequest: upload rejected: insufficient disk space; free space and resume the upload');
      return { fileRef: `ref-${filename}` };
    },
    projectStudioSourceCreateRequest: { sourceId: 'new-source', jobId: null },
  }, { projectId: 'p0-project', tab: 'knowledge' });
  await settle();
  click(document.querySelector('#ps-add-source'));
  await settle();
  const win = [...document.querySelectorAll('.ps-source-form')].at(-1).closest('tf-window');
  const drop = new Event('drop', { bubbles: true, cancelable: true });
  drop.dataTransfer = { files: [new File(['x'], 'report.pdf')] };
  win.querySelector('#ps-src-files [role="button"]').dispatchEvent(drop);
  win.querySelector('#ps-src-name').value = 'Report';
  const add = win.querySelector('[data-action="save"]');
  click(add);
  await settle();
  assert.equal(win.querySelector('[data-form-error]').textContent,
    `Failed to add the source. There is not enough space on the server disk. Ask your administrator to free some space, then click “${add.textContent.trim()}” again. The chosen files stay on the list.`);
  assert.equal(calls.some((call) => call.kind === 'projectStudioSourceCreateRequest'), false);
  full = false;
  click(add);
  await settle();
  assert.deepEqual(calls.filter((call) => call.kind === 'projectStudioSourceCreateRequest').map((call) => call.payload.fileRefs), [['ref-report.pdf']]);
});

test('the activity feed names what happened and never shows raw actions, object types or identifiers', async () => {
  const uuid = '0f8fad5b-d9cb-469f-a165-70867728950e';
  const gone = '7c9e6679-7425-40de-944b-e07fc1f90ae7';
  const entry = (action, objectType, details = {}, overrides = {}) => ({ id: 1, actorUserId: 'u-admin', actorName: 'Ada Admin',
    actorKind: 'user', action, objectType, objectId: uuid, detailsJson: JSON.stringify(details), createdAt: '2026-12-01 10:00:00', ...overrides });
  await mount(access(), { projectStudioOverviewRequest: { kpis: {}, activity: [
    entry('settings.tentagraf_search_changed', 'settings', { enabled: true }),
    entry('settings.graph_extraction_changed', 'settings', { enabled: false }),
    entry('settings.rag_flow_changed', 'settings', { kind: 'search', flow_id: uuid }),
    entry('source.deleted', 'source'),
    entry('source.created', 'source', { name: 'Contracts <2026>', kind: 'files' }),
    entry('project.created', 'project', { name: 'Workflow' }),
    entry('member.added', 'member', { count: 2 }, { actorUserId: gone, actorName: gone }),
    entry('function.saved', 'member', { before: null, after: { function_id: 'pm', name: uuid, builtin: false } }),
    entry('generation.finished', 'generation', { status: 'failed', error: 'secret reason' }, { actorKind: 'agent' }),
    entry('schedule.auto_disabled', 'schedule', { reason: 'secret reason' }, { actorKind: 'system', actorUserId: '', actorName: '' }),
    entry('future.thing_done', 'gadget', {}, { detailsJson: 'not json' }),
  ] } });

  const texts = [...document.querySelectorAll('#ps-activity-feed .ps-activity-text')];
  assert.deepEqual(texts.map((el) => el.textContent), [
    'Ada Admin turned on search with TentaGraf',
    'Ada Admin turned off building TentaGraf while indexing',
    'Ada Admin changed the search flow',
    'Ada Admin deleted a knowledge source · Contracts <2026>',
    'Ada Admin added a knowledge source · Contracts <2026>',
    'Ada Admin created the project',
    'User unavailable added members',
    'Ada Admin saved a project function',
    'AI agent failed to generate test cases',
    'System turned off a test schedule after repeated errors',
    'Ada Admin made a change in the project',
  ]);
  assert.deepEqual(texts.map((el) => el.title), texts.map((el) => el.textContent), 'a clipped entry is readable in full');
});

test('a list that cannot be read says why instead of loading for ever', async () => {
  const refuse = (message, code) => () => { throw Object.assign(new Error(message), { code }); };
  const said = () => document.querySelector('#ps-grid-host').textContent.trim();
  await mount(access(), { projectStudioProjectTreeRequest: refuse('app.project-studio.access', 'PolicyDenied') }, {});
  assert.equal(said(), 'You have no access to projects. Ask an administrator for it.');
  await mount(access(), { projectStudioProjectTreeRequest: refuse('disk full', 'Internal') }, {});
  assert.equal(said(), 'Failed to load projects: disk full');
});

test('service reports open for the customer and for whoever repairs, and for nobody else', () => {
  const functions = catalogue().map((definition) => ({ ...definition,
    grants: definition.grants.map((grant) => (grant.area === 'tasks' ? { ...grant, level: { developer: 'write', observer: 'read' }[definition.functionId] ?? 'none' } : grant)) }));
  const sideOf = (overrides) => {
    const { customer, contractor, reads } = serviceSide(access(overrides), functions);
    return [customer && 'customer', contractor && 'contractor', reads && 'reads'].filter(Boolean).join(' ');
  };
  assert.equal(sideOf({ functions: ['customer'] }), 'customer reads');
  assert.equal(sideOf({ functions: ['developer'], enabledModules: ['service'] }), 'contractor reads', 'also with the tasks of the project switched off');
  assert.equal(sideOf({ projectAdmin: true }), 'contractor reads');
  assert.equal(sideOf({ functions: ['observer'] }), 'reads');
  assert.equal(sideOf({ functions: ['tester'] }), '');
  const tabs = (overrides) => projectTabs(access(overrides), functions).includes('service');
  assert.equal(tabs({ functions: ['customer'], enabledModules: ['service'] }), true);
  assert.equal(tabs({ functions: ['customer'] }), false, 'the module is off');
  assert.equal(tabs({ functions: ['tester'], enabledModules: ['service'] }), false);
});

test('a notification about a service report is worded for the reader and opens that report', async () => {
  const customer = access({ functions: ['customer'], enabledModules: ['service'] });
  const link = { project_id: 'p0-project', report_id: 'r7', report_no: 7, report_title: 'Labels are not printed', step: 'repair', at_ms: 1 };
  const asked = () => calls.filter(({ kind }) => kind === 'projectStudioServiceReportGetRequest').map(({ payload }) => payload.reportId);
  await mount(customer, {
    projectStudioNotificationsListRequest: { notifications: [{ id: 1, projectId: 'p0-project', kind: 'service_step', title: 'Zmiana w zgłoszeniu', body: 'nr 7', linkJson: JSON.stringify(link), readAt: null, createdAt: '2026-12-01 10:00:00' }], unreadCount: 1 },
    projectStudioNotificationsMarkReadRequest: { ok: true },
    projectStudioServiceReportsListRequest: { open: 3 },
    projectStudioServiceReportGetRequest: () => { throw new Error('enough for this test'); },
  });
  const tab = document.querySelector('#ps-project-tabs [id="service"]');
  assert.equal(tab.getAttribute('count'), '3', 'the number of open reports stands on the tab before it is opened');
  document.querySelector('#ps-project-view [data-bell]').dispatchEvent(new MouseEvent('click', { bubbles: true }));
  for (let i = 0; i < 6; i += 1) await flush();
  const notice = document.querySelector('[data-notif]');
  assert.match(notice.textContent, /The repair is ready/);
  assert.match(notice.textContent, /no\. 7: Labels are not printed/);
  assert.deepEqual(asked(), []);
  notice.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  for (let i = 0; i < 8; i += 1) await flush();
  assert.deepEqual(asked(), ['r7']);
});
