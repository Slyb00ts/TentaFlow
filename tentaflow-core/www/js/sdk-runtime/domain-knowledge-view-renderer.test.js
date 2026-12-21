// ============ File: domain-knowledge-view-renderer.test.js - Pin the host boundary for Core knowledge data ============

import './_dom-test-harness.js';
import assert from 'node:assert/strict';
import test from 'node:test';
import { startKnowledgeClient } from '../lib/knowledge/view-client.js';
import { Router } from '../router.js';
import { StateStore } from './state-store.js';
import { ComponentRenderer } from './component-renderer.js';
import { registerKnowledgeViewRenderer } from './domain-knowledge-view-renderer.js';

test('only an allowed local document can leave the host and revocation also invalidates stale controls', async t => {
  const events = [];
  const projects = [];
  const subscriptions = [];
  let receive;
  const route = Router.navigate;
  Router.navigate = (route, params) => projects.push([route, params]);
  t.after(() => { Router.navigate = route; });
  startKnowledgeClient({
    encodeKnowledgeSubscription: (handle, open) => ({ handle, open }),
    decodeKnowledgeFrame: frame => {
      if (frame === null) throw new TypeError('malformed transport bytes');
      return frame;
    },
  }, {}, () => ({
    onFrame: callback => { receive = callback; },
    onLifecycle: callback => t.after(callback),
    attach: client => assert.ok(client),
    isOpen: () => true,
    send: message => subscriptions.push(message),
  }));
  registerKnowledgeViewRenderer();
  const path = [{ kind: 'key', value: 'active' }];
  const picked = ['__ui', 'selection'].map(value => ({ kind: 'key', value }));
  const first = 'a'.repeat(32);
  const second = 'b'.repeat(32);
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  store.applySnapshot({ entries: [{ path, value: first }], state_revision: 0, truncated: false });
  const engine = new ComponentRenderer({
    store,
    locale: 'en-US',
    runLocal: ({ action }) => store.applyLocal(action.path, { kind: 'set', value: action.value }),
    eventDispatcher: { emit: event => events.push([event.event_kind, event.dom_event.detail]) },
  });
  const root = engine.render({
    id: 'view', tag: 0x070B, fields: [[0, path], [1, true]],
    bind: { kind: 'two_way', path: picked },
    handlers: [['node_click', { kind: 'backend', action_id: 'open', params: {} }]],
  });
  document.body.append(root);
  t.after(() => { engine.destroy(root); root.remove(); });
  await Promise.resolve();
  assert.deepEqual(subscriptions, [{ handle: first, open: true }]);
  const privateText = '<img src="https://invalid.test/">private';
  const rank = (order, hits = []) => receive({
    handle: first, kind: 'hits', hits, hitOrder: new Uint32Array(order),
  });
  const own = { number: 1, title: 'Source', author: 'A', docId: 'own', text: privateText };
  const file = {
    number: 2, title: 'Project', author: 'B', projectName: 'Restricted', projectId: 'p1',
    fileId: 'f1', text: privateText,
  };
  rank([0, 0, 0], [own, file, { ...file, number: 3, fileId: 'f2', title: 'Another file' }]);
  receive({ handle: first, kind: 'answer', delta: privateText + ' [' });
  const firstText = root.querySelector('.tf-knowledge-answer').firstChild;
  receive({ handle: first, kind: 'answer', delta: '2] [37] and [1' });
  receive({ handle: first, kind: 'answer', delta: '3] [2]' });
  receive({ handle: first, kind: 'finish' });
  assert.equal(firstText, root.querySelector('.tf-knowledge-answer').firstChild);
  const citation = root.querySelector('.tf-knowledge-citation');
  assert.ok(citation);
  assert.equal(root.querySelector('.tf-knowledge-answer').textContent, privateText + ' [2]  and  [2]');
  assert.ok(root.textContent.includes(privateText));
  assert.equal(root.querySelector('img'), null);
  const [documentButton, projectButton] = root.querySelectorAll('.tf-knowledge-open');
  const escaped = [];
  for (const kind of ['input', 'change', 'click', 'keydown', 'field_change']) {
    root.addEventListener(kind, e => escaped.push(e.detail));
    projectButton.dispatchEvent(new CustomEvent(kind, { bubbles: true, detail: { value: privateText } }));
  }
  assert.deepEqual(escaped, []);
  assert.deepEqual(projects, [['projekty', { projectId: 'p1', tab: 'knowledge' }]]);
  assert.deepEqual(events, []);
  assert.equal(store.read(picked), undefined);
  documentButton.click();
  assert.equal(store.read(picked), 'own');
  assert.deepEqual(events, [['node_click', { node_id: 'own' }]]);
  assert.equal(store.read(path), first);

  // A rank-only delta moves one existing row. The others keep their
  // position relative to each other, their text nodes and keyboard focus.
  const list = root.querySelector('.tf-knowledge-sources');
  const [a, b, c] = list.children;
  const native = documentButton.querySelector('button');
  native.focus();
  const observer = new window.MutationObserver(() => {});
  observer.observe(list, { childList: true, characterData: true, subtree: true });
  rank([3, 1, 2]);
  const mutations = observer.takeRecords();
  assert.deepEqual([...list.children], [c, a, b]);
  assert.deepEqual(mutations.filter(m => m.target === list).flatMap(m => [...m.addedNodes]), [c]);
  assert.deepEqual(mutations.filter(m => m.target === list).flatMap(m => [...m.removedNodes]), [c]);
  assert.ok(!mutations.some(m => (m.target.nodeType === 3 ? m.target.parentElement : m.target)
    .closest('.tf-knowledge-body')));
  assert.equal(document.activeElement, native);
  assert.deepEqual([...list.querySelectorAll('.tf-knowledge-number')].map(el => el.textContent), ['[1]', '[2]', '[3]']);
  rank([2, 3, 1]);
  observer.takeRecords();
  receive({ handle: first, kind: 'answer', delta: '[2]' });
  citation.click();
  assert.equal(document.activeElement, native, 'a citation from the discarded answer cannot move focus');
  const snippet = a.querySelector('.tf-knowledge-snippet').firstChild;
  rank([0, 2, 3], [{ ...own, text: 'Updated' }]);
  assert.deepEqual(observer.takeRecords().map(m => m.target), [snippet]);
  assert.equal(snippet.data, 'Updated');
  observer.disconnect();
  rank([1]);
  assert.equal(root.querySelector('.tf-knowledge-open'), documentButton);
  assert.equal(root.querySelectorAll('.tf-knowledge-open').length, 1);
  assert.equal(root.querySelector('.tf-knowledge-answer'), null);
  assert.ok(!root.textContent.includes(privateText));
  assert.ok(!root.textContent.includes('Restricted'));
  projectButton.click();
  assert.equal(projects.length, 1);
  rank([]);
  assert.equal(root.querySelector('.tf-knowledge-sources'), null);
  rank([0], [own]);
  documentButton.click();
  assert.equal(events.length, 1, 'a returning identity does not reactivate its old control');
  const reappeared = root.querySelector('.tf-knowledge-open');
  rank([1, 1]);
  assert.equal(root.querySelector('.tf-knowledge-sources'), null);
  assert.deepEqual(subscriptions.at(-1), { handle: first, open: false });
  rank([0], [own]);
  reappeared.click();
  assert.equal(events.length, 1);
  assert.ok(!root.textContent.includes(privateText));

  store.applyPatch({ base_revision: 0, new_revision: 1, ops: [{ path, op: { kind: 'set', value: second } }] });
  receive({ handle: first, kind: 'answer', delta: privateText });
  documentButton.click();
  assert.ok(!root.textContent.includes(privateText));
  assert.equal(events.length, 1);
  await Promise.resolve();
  assert.deepEqual(subscriptions.slice(1), [{ handle: first, open: false }, { handle: second, open: true }]);
  const page = {
    handle: second, start: true, done: true, scope: 'account:mine',
    removeNodes: [], removeEdges: [], links: { ids: [], sources: [], targets: [], kinds: [], weights: [] },
  };
  receive({ ...page, kind: 'graph', links: {
    ids: [17, 18], sources: [0, 0], targets: [1, 2], kinds: ['mention', 'project-link'], weights: [25, 100],
  }, nodes: [
    { id: '0', label: 'Mine', nodeType: 'note', docId: 'local' },
    { id: '1', label: privateText, nodeType: 'entity' },
    { id: '2', label: 'Team', nodeType: 'project', projectId: 'p2' },
  ] });
  const graph = root.querySelector('tf-relation-graph');
  assert.deepEqual(graph.edges.map(edge => edge.weight), [0.25, 1]);
  graph.setFilters({ minWeight: 0.5 });
  assert.equal(graph._graph.edgeCount, 1);
  const adjacency = graph._graph.adj;
  receive({ ...page, kind: 'patch', nodes: [], links: {
    ids: [17], sources: [0], targets: [1], kinds: ['mention'], weights: [65],
  } });
  assert.equal(graph._graph.adj, adjacency);
  assert.equal(graph._graph.edgeCount, 2);
  const emit = (kind, id) => graph.dispatchEvent(new CustomEvent(kind, { bubbles: true, detail: { node_id: id } }));
  emit('node_click', '1');
  emit('node_open', '1');
  emit('node_open', '2');
  assert.equal(store.read(picked), 'own');
  emit('node_open', '0');
  assert.equal(store.read(picked), 'local');
  assert.equal(projects[1][1].projectId, 'p2');
  assert.deepEqual(events.slice(1), [['node_click', { node_id: 'local' }]]);
  receive({ ...page, kind: 'patch', nodes: [], removeNodes: [0] });
  emit('node_open', '0');
  assert.equal(events.length, 2);
  receive({ handle: second, kind: 'clear' });
  receive({ ...page, kind: 'graph', nodes: [{ id: '0', label: privateText }] });
  emit('node_open', '2');
  assert.equal(projects.length, 2);
  assert.equal(root.querySelector('tf-relation-graph'), null);
  assert.equal(root.textContent, '');

  const third = 'c'.repeat(32);
  store.applyPatch({ base_revision: 1, new_revision: 2, ops: [{ path, op: { kind: 'set', value: third } }] });
  await Promise.resolve();
  receive({ handle: third, kind: 'hits', hitOrder: Uint32Array.of(0), hits: [own] });
  assert.ok(root.textContent.includes(privateText));
  receive(null);
  assert.deepEqual(subscriptions.at(-1), { handle: third, open: false });
  assert.ok(!root.textContent.includes(privateText));
});
