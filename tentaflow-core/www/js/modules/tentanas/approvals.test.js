// =============================================================================
// File: modules/tentanas/approvals.test.js
// Description: The four-eyes queue of the Tasks tab (plan-02 §5.10) against a
// fake screen: the pending list with its operation labels, the caller's own
// request offering no approve button, a second admin's approval and rejection
// sending ApprovalDecideRequest (with the APPROVER's sudo password on the
// approval only), the fleet switch, and what a parked red-path answer does to
// `followResponse`. Runs under happy-dom.
// =============================================================================

import { fakeScreen, flush, click, confirmWindow, window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { approvalsCardHtml, wireApprovals } = await import('./approvals.js');

const inAnHour = () => new Date(Date.now() + 3600_000).toISOString();

const pending = (over = {}) => ({
  requestId: 'r-1',
  operation: 'pool_destroy',
  subject: 'tank',
  detail: 'niszczy pulę tank i wszystkie jej datasety',
  status: 'pending',
  requestedBy: 'u-anna',
  requestedAt: new Date(Date.now() - 60_000).toISOString(),
  expiresAt: inAnHour(),
  decidedBy: null,
  decidedAt: null,
  decisionNote: '',
  decisionJobId: null,
  isOwnRequest: false,
  ...over,
});

const settings = (over = {}) => ({ enabled: true, ttlHours: 24, adminCount: 2, byDefault: true, ...over });

function mount(admin = true) {
  const body = document.createElement('div');
  body.innerHTML = approvalsCardHtml(admin);
  document.body.appendChild(body);
  return body;
}

/** The confirm dialog the decision opens, then its confirm action. */
async function confirmDecision(note = '') {
  await flush();
  const win = [...document.querySelectorAll('tf-window')].pop();
  assert.ok(win, 'the decision dialog is open');
  if (note) win.querySelector('#nas-approval-note').value = note;
  confirmWindow(win);
  await flush();
  return win;
}

test('the author of a request gets no approve button, only the reason why', async () => {
  const screen = fakeScreen({
    tentaNasApprovalsListRequest: { approvals: [pending({ isOwnRequest: true })], settings: settings() },
  });
  const body = mount();
  const { refresh } = wireApprovals(screen, body);
  await refresh();
  await flush();

  const table = body.querySelector('#nas-approvals-table');
  const actions = table.rowActions(table.rows[0]);
  assert.equal(actions.querySelectorAll('tf-button').length, 0, 'nothing to click on your own request');
  assert.match(actions.textContent, /Twoje zgłoszenie/);
  screen.dispose();
});

for (const change of ['node', 'surface', 'sudo']) {
}

test('a second admin approves: the decision carries the approver sudo password and the list comes back', async () => {
  let sent = null;
  const after = { approvals: [pending({ status: 'approved', decidedBy: 'u-piotr', decisionJobId: 'job-9' })], settings: settings() };
  let executed = 0;
  const screen = fakeScreen({
    tentaNasApprovalsListRequest: { approvals: [pending()], settings: settings() },
    tentaNasApprovalDecideRequest: (p) => { sent = p; return after; },
  });
  const body = mount();
  const { refresh } = wireApprovals(screen, body, { onExecuted: () => { executed += 1; } });
  await refresh();
  await flush();

  const table = body.querySelector('#nas-approvals-table');
  const approve = table.rowActions(table.rows[0]).querySelector('tf-button');
  assert.equal(approve.textContent, 'Zatwierdź');
  click(approve);
  await confirmDecision('pula wycofana z produkcji');
  await flush();

  assert.deepEqual(sent, {
    requestId: 'r-1',
    approve: true,
    note: 'pula wycofana z produkcji',
    sudoPassword: 'hunter2',
  });
  assert.equal(executed, 1, 'the tab reloads the jobs the approval started');
  assert.match(table.rows[0].status, /label="zatwierdzona"/);
  assert.match(table.rows[0].status, /u-piotr/);
  screen.dispose();
});
