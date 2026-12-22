// =============================================================================
// File: modules/organizations.test.js
// Description: The page "Organizacje" against the real Polish texts and
// components: what the delete window says before it lets anybody delete, which
// organization the request names, and what the progress tells the administrator
// to do.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { Router } = await import('/js/router.js');
const { default: Screen } = await import('./organizations.js');
const M = await import('./organizations-model.js');

const norm = (s) => String(s).replace(/\s+/g, ' ').trim();
const settle = () => new Promise((r) => setTimeout(r, 15));
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); };

const org = (orgId, name, over = {}) => ({
  orgId, name, createdAt: '2026-12-01 08:00:00', isDefault: false, members: 2, topics: 3, bytes: 347_078_656, nodes: ['serwer-a'], deletion: null, ...over,
});
const data = (over = {}) => ({ topics: 0, partitions: 0, bytes: 0, groups: 0, bridges: 0, statisticsRows: 0, journalRows: 0, atLeast: false, ...over });
const node = (nodeId, over = {}) => ({
  nodeId, label: `serwer-${nodeId.toLowerCase()}`, thisNode: false, answer: 'ok', lastSeenMs: null, data: data(), state: 'waiting', error: null, finishedAtMs: null, ...over,
});
const database = (over = {}) => ({
  targetId: 'db1', label: 'dziennik', place: 'pg1:5432/tf/public', kind: 'journal', managed: true, rows: 5, state: 'pending', rowsDeleted: 0, rowsAtLeast: false, error: null, confirmedBy: null, confirmedAtMs: null, script: 'DELETE FROM x;', ...over,
});
const preview = (over = {}) => ({
  orgId: 'org-2', name: 'Szpital', topics: ['wyniki'], bridges: ['mqtt'], members: 2, databases: [], blockers: [],
  nodes: [node('A', { thisNode: true, data: data({ topics: 1, partitions: 4, bytes: 2048 }) })], ...over,
});

const realAction = ApiBinary.action;
const realNavigate = Router.navigate;
const calls = [];
const moves = [];

async function open(params, answers) {
  ApiBinary.action = async (kind, payload) => {
    calls.push([kind, payload]);
    const answer = answers[kind];
    return typeof answer === 'function' ? answer(payload) : answer;
  };
  Router.navigate = async (id, to = null) => { moves.push([id, to]); return true; };
  document.body.innerHTML = `<main id="main">${Screen.render(params)}</main>`;
  Screen.mount(params);
  await settle();
  return document.getElementById('main');
}

afterEach(() => {
  Screen.unmount();
  document.body.innerHTML = '';
  ApiBinary.action = realAction;
  Router.navigate = realNavigate;
  calls.length = 0;
  moves.length = 0;
});

const table = (root, role) => root.querySelector(`tf-table[data-role="${role}"]`);
const cells = (t) => [...t.shadowRoot.querySelectorAll('tbody tr')].map((tr) => norm(tr.textContent));
const buttonsOf = (t) => [...t.shadowRoot.querySelectorAll('tbody tf-button')];

test('the list keeps the deleted ones apart and locks the default one', async () => {
  const root = await open({}, {
    iamOrganizationsOverviewRequest: {
      orgs: [
        org('org-default', 'TentaFlow', { isDefault: true }),
        org('org-2', 'Szpital', { unanswered: ['serwer-b'], outdated: ['serwer-c'] }),
        org('org-3', 'Przychodnia', { deletion: { state: 'waiting_node', subject: 'serwer-b' } }),
        org('org-4', 'Stara', { deletion: { state: 'done', subject: '' } }),
      ],
    },
  });
  const rows = cells(table(root, 'current'));
  assert.equal(rows.length, 3);
  // The default organization is named in the reader's language, not by the English name in the database.
  assert.match(rows[0], /^Organizacja domyślna\s*Utworzona 01\.12\.2026/);
  assert.doesNotMatch(rows[0], /TentaFlow/);
  assert.match(rows[1], /331 MB.*Aktywna/);
  // Regression (TB-08 S3): said once above the list, not in a narrow column of every row.
  assert.doesNotMatch(rows[1], /Brak danych/);
  assert.equal(
    norm(root.querySelector('[data-role="unanswered"] tf-alert').getAttribute('message')),
    'Brak danych z serwera serwer-b: jest wyłączony albo nie odpowiada. Topiki i dane w tabeli nie obejmują tego, co jest na nim. '
      + 'Serwer serwer-c ma starszą wersję TentaFlow i nie mówi, co na nim jest. Zaktualizuj go.',
  );
  assert.match(rows[2], /Usuwanie: czeka na serwer serwer-b/);
  assert.deepEqual(cells(table(root, 'deleted')).map((r) => /Stara.*Usunięta/.test(r)), [true]);
  const buttons = buttonsOf(table(root, 'current'));
  assert.deepEqual(buttons.map((b) => b.dataset.act), ['members', 'delete', 'members', 'delete', 'progress']);
  const [, locked, , remove, progress] = buttons;
  assert.ok(locked.hasAttribute('disabled'));
  assert.equal(locked.title, 'Organizacji domyślnej nie można usunąć');
  assert.equal(remove.dataset.act, 'delete');
  progress.click();
  assert.deepEqual(moves, [['organizations', { org: 'org-3' }]]);
});

test('a user who is not the administrator of the platform sees only that, also with the address typed', async () => {
  const denied = () => { throw new Error('protocol error PolicyDenied: IamOrganizationsOverviewRequest requires Admin session'); };
  for (const params of [{}, { org: 'org-2' }]) {
    const root = await open(params, { iamOrganizationsOverviewRequest: denied, iamOrganizationDeletionProgressRequest: denied });
    const text = norm(root.textContent) + norm(root.querySelector('tf-empty-state')?.getAttribute('message'));
    assert.match(text, /Tę stronę widzi tylko administrator platformy\./);
    assert.doesNotMatch(text, /protocol error|PolicyDenied|Spróbuj ponownie/);
    assert.equal(root.querySelector('[data-act="add"]'), null);
    Screen.unmount();
  }
});

test('the button that adds one shows once the list is there', async () => {
  const root = await open({}, { iamOrganizationsOverviewRequest: { orgs: [org('org-default', 'TentaFlow', { isDefault: true })] } });
  assert.equal(root.querySelector('[data-role="actions"]').hidden, false);
  assert.equal(root.querySelector('[data-role="unanswered"]').hidden, true, 'every server answered');
});

test('deleting names the organization by its id and waits for the answer of the servers and for the retyped name', async () => {
  let answer = null;
  const root = await open({}, {
    iamOrganizationsOverviewRequest: { orgs: [org('org-2', 'Szpital'), org('org-22', 'Szpital 2')] },
    iamOrganizationDeletionPreviewRequest: () => new Promise((resolve) => { answer = resolve; }),
    iamDeleteOrganizationRequest: {},
  });
  buttonsOf(table(root, 'current')).find((b) => b.dataset.act === 'delete').click();
  await settle();
  const win = document.querySelector('tf-window');
  const button = win.querySelector('[data-action="confirm"]');
  const input = win.querySelector('#retype-input');
  typeInto(input, 'Szpital');
  assert.ok(button.hasAttribute('disabled'), 'nobody deletes before the servers answered');
  answer({ preview: preview({ nodes: [...preview().nodes, node('B', { answer: 'off', lastSeenMs: Date.now() - 86_400_000 * 9 })], databases: [database(), database({ targetId: 'db2', managed: false, rows: null })] }) });
  await settle();
  const places = cells(table(win, 'places'));
  assert.match(places[0], /serwer-a \(ten serwer\).*Działa.*1 topik, 4 partycje, 2 KB/);
  assert.match(places[1], /serwer-b.*Wyłączony od .*Usunie swoje dane, gdy wróci\./);
  assert.match(places[2], /Dziennik w bazie danych: dziennik.*5 wierszy/);
  assert.match(places[3], /Sami nic tu nie usuniemy\. Dostaniesz skrypt/);
  typeInto(input, 'Szpital 2');
  assert.ok(button.hasAttribute('disabled'));
  typeInto(input, 'Szpital');
  assert.ok(!button.hasAttribute('disabled'));
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  await settle();
  assert.deepEqual(calls.at(-1), ['iamDeleteOrganizationRequest', { orgId: 'org-2', confirmName: 'Szpital' }]);
  assert.deepEqual(moves, [['organizations', { org: 'org-2' }]]);
});

test('what stands in the way is said, and nothing can be typed or pressed', async () => {
  const root = await open({}, {
    iamOrganizationsOverviewRequest: { orgs: [org('org-2', 'Szpital')] },
    iamOrganizationDeletionPreviewRequest: {
      preview: preview({ blockers: [{ kind: 's3_instance', subject: 'Archiwum' }, { kind: 'node_unsupported', subject: 'serwer-b' }] }),
    },
  });
  buttonsOf(table(root, 'current')).find((b) => b.dataset.act === 'delete').click();
  await settle();
  const win = document.querySelector('tf-window');
  const reasons = [...win.querySelectorAll('[data-role="blockers"] li')].map((li) => norm(li.textContent));
  assert.match(reasons[0], /aplikację S3 „Archiwum”.*odinstaluj/);
  assert.match(reasons[1], /Serwer serwer-b ma starszą wersję/);
  assert.equal(win.querySelector('.confirm-type').hidden, true);
  typeInto(win.querySelector('#retype-input'), 'Szpital');
  assert.ok(win.querySelector('[data-action="confirm"]').hasAttribute('disabled'));
});

test('the progress says what each server does and takes the word that a script was run', async () => {
  const progress = {
    orgId: 'org-2', name: 'Szpital', requestedBy: 'Anna', requestedAtMs: Date.now(), overall: { state: 'waiting_database', subject: 'dziennik' },
    nodes: [
      node('A', { thisNode: true, state: 'done', finishedAtMs: Date.now(), data: data({ topics: 3 }) }),
      node('B', { state: 'failed', error: 'disk is full' }),
      node('C', { answer: 'off' }),
      node('D', { answer: 'unsupported' }),
      node('E', { state: 'running' }),
      node('F', { answer: 'off', state: 'done', finishedAtMs: Date.now(), data: data({ topics: 2 }) }),
    ],
    databases: [database({ managed: false }), database({ targetId: 'db2', state: 'confirmed', confirmedBy: 'Jan', confirmedAtMs: Date.now() })],
  };
  const root = await open({ org: 'org-2' }, {
    iamOrganizationDeletionProgressRequest: { progress },
    iamConfirmDatabaseClearedRequest: {},
  });
  assert.equal(root.querySelector('[data-role="title"]').textContent, 'Usuwanie organizacji Szpital');
  assert.equal(root.querySelector('[data-role="overall"] tf-alert').getAttribute('title'), 'Czeka na administratora bazy danych');
  const rows = cells(table(root, 'steps'));
  assert.match(rows[0], /Gotowe.*3 topiki.*Zakończono dziś/);
  assert.match(rows[1], /Błąd.*Ponawia próby sam\..*Powód: disk is full/);
  assert.match(rows[2], /Czeka na serwer serwer-c.*Nie odpowiada/);
  assert.match(rows[3], /Czeka na serwer serwer-d.*po aktualizacji/);
  assert.match(rows[4], /Trwa/);
  assert.match(rows[5], /Gotowe.*2 topiki.*Zakończono dziś/, 'a server that is off now and was done stays done');
  assert.match(rows[6], /Czeka na administratora bazy/);
  assert.match(rows[7], /Gotowe.*potwierdzono: Jan/);
  const scripts = buttonsOf(table(root, 'steps')).filter((b) => b.dataset.act === 'script');
  assert.equal(scripts.length, 1);
  scripts[0].click();
  const win = document.querySelector('tf-window');
  assert.equal(win.querySelector('[data-role="script"]').textContent, 'DELETE FROM x;');
  win.querySelector('[data-act="confirm"]').click();
  await settle();
  assert.deepEqual(calls.find(([kind]) => kind === 'iamConfirmDatabaseClearedRequest')[1], { orgId: 'org-2', targetId: 'db1' });
});

test('the script waits for the last server that may still write, and two databases of one name are told apart', async () => {
  const progress = {
    orgId: 'org-2', name: 'Szpital', requestedBy: null, requestedAtMs: Date.now(), overall: { state: 'waiting_node', subject: 'serwer-b' }, stillWriting: 'serwer-b',
    nodes: [node('A', { thisNode: true, state: 'done' }), node('B', { answer: 'off' })],
    databases: [
      database({ managed: false, script: '' }),
      database({ targetId: 'db2', place: 'pg2:5432/tf/public', state: 'failed', error: 'permission denied', script: '' }),
    ],
  };
  const root = await open({ org: 'org-2' }, { iamOrganizationDeletionProgressRequest: () => ({ progress }) });
  const rows = cells(table(root, 'steps'));
  assert.match(rows[2], /pg1:5432\/tf\/public.*Czeka na serwer serwer-b.*Skrypt pojawi się/);
  assert.match(rows[3], /pg2:5432\/tf\/public.*Błąd.*permission denied/);
  assert.equal(buttonsOf(table(root, 'steps')).filter((b) => b.dataset.act === 'script').length, 0);
  const ready = M.progressRows({ ...progress, stillWriting: null });
  assert.deepEqual(ready.map((row) => row.script), [false, false, true, true]);
});

test('members are added, given another role and taken out, and a refusal is said in the window', async () => {
  const roles = ['org_admin', 'org_operator', 'org_viewer', 'dpo', 'supervisor'];
  let members = [{ userId: 'u-anna', username: 'anna', displayName: 'Anna Nowak', role: 'org_admin' }];
  const root = await open({}, {
    iamOrganizationsOverviewRequest: { orgs: [org('org-2', 'Szpital')] },
    iamOrganizationMembersRequest: () => ({ members, roles }),
    iamListUsersRequest: {
      users: [
        { id: 'u-anna', username: 'anna', displayName: 'Anna Nowak', isActive: true },
        { id: 'u-jan', username: 'jan', displayName: '', isActive: true },
        { id: 'u-old', username: 'old', displayName: 'Dawny', isActive: false },
      ],
    },
    iamSetOrganizationMemberRequest: ({ userId, role }) => {
      const rest = members.filter((m) => m.userId !== userId);
      members = [...rest, { userId, username: userId.slice(2), displayName: '', role }];
      return {};
    },
    iamRemoveOrganizationMemberRequest: ({ userId }) => {
      if (userId === 'u-anna') throw new Error('protocol error Conflict: organizations.member_self: you cannot remove yourself');
      members = members.filter((m) => m.userId !== userId);
      return {};
    },
  });
  buttonsOf(table(root, 'current')).find((b) => b.dataset.act === 'members').click();
  await settle();
  const win = document.querySelector('tf-window');
  assert.equal(win._titleEl.textContent, 'Członkowie organizacji Szpital');
  const names = () => [...win.querySelectorAll('.tb-member-name')].map((el) => [...el.children].map((part) => part.textContent).join(' '));
  assert.deepEqual(names(), ['Anna Nowak anna']);
  const user = win.querySelector('[data-role="user"]');
  assert.equal(user.value, 'u-jan', 'only an active account outside the organization can be added');
  assert.equal(win.querySelector('[data-role="role"]').value, 'org_viewer');

  win.querySelector('[data-role="add"] [data-act="add"]').click();
  await settle();
  assert.deepEqual(calls.find(([kind]) => kind === 'iamSetOrganizationMemberRequest'), ['iamSetOrganizationMemberRequest', { orgId: 'org-2', userId: 'u-jan', role: 'org_viewer' }]);
  assert.deepEqual(names(), ['Anna Nowak anna', 'jan']);
  assert.ok(win.querySelector('[data-role="add"] [data-act="add"]').hasAttribute('disabled'), 'nobody is left to add');

  const janRole = win.querySelector('[data-user="u-jan"] [data-role="member-role"]');
  janRole.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value: 'org_operator' } }));
  await settle();
  assert.ok(calls.some(([kind, p]) => kind === 'iamSetOrganizationMemberRequest' && p.userId === 'u-jan' && p.role === 'org_operator'));

  win.querySelector('[data-user="u-anna"] [data-act="remove"]').click();
  await settle();
  const error = win.querySelector('[data-role="error"]');
  assert.equal(error.hidden, false);
  assert.equal(norm(error.textContent), 'Nie możesz usunąć z organizacji samego siebie. Poproś o to innego administratora.');
  assert.deepEqual(names(), ['Anna Nowak anna', 'jan']);

  win.querySelector('[data-user="u-jan"] [data-act="remove"]').click();
  await settle();
  assert.equal(error.hidden, true);
  assert.deepEqual(names(), ['Anna Nowak anna']);

  const listed = calls.filter(([kind]) => kind === 'iamOrganizationsOverviewRequest').length;
  win.querySelector('[data-act="close"]').click();
  await new Promise((r) => setTimeout(r, 300)); // the window fades out before it leaves the page
  await settle();
  assert.equal(calls.filter(([kind]) => kind === 'iamOrganizationsOverviewRequest').length, listed + 1, 'the list is read again after a change');
});

test('a number that may be too low is never shown as exact', () => {
  const rows = M.progressRows({
    nodes: [node('A', { state: 'done', data: data({ topics: 3, atLeast: true }) }), node('B', { state: 'running', data: data({ atLeast: true }) })],
    databases: [database({ rowsDeleted: 7, rowsAtLeast: true }), database({ rowsAtLeast: true, state: 'done' })],
    stillWriting: null,
  });
  assert.deepEqual(rows.map((row) => norm(row.removed)), ['Co najmniej 3 topiki', 'Liczba nieznana', 'Co najmniej 7 wierszy', 'Liczba nieznana']);
});

test('a refusal is told in plain words', () => {
  assert.match(M.errorText(new Error("organizations.still_writing: 'serwer-b' has not stopped writing yet")), /^Nie wszystkie serwery przestały zapisywać/);
  assert.equal(M.errorText(new Error('organizations.name_taken: there is an organization of that name')), 'Jest już organizacja o tej nazwie.');
  assert.equal(M.errorText(new Error('protocol error Conflict: organizations.name_taken: there is an organization of that name')), 'Jest już organizacja o tej nazwie.');
  assert.equal(M.errorText(new Error('request timed out')), 'request timed out');
});
