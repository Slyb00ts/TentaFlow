// =============================================================================
// File: modules/tentanas/targets.test.js
// Description: The block-target half of the Sharing tab (n12) against a fake
// screen: the table's five columns, the authentication chip that never reads
// like a lock when there is none, the portal cell naming the interface AND the
// address, the detail window's initiator allowlist with its "filter, not a
// login" warning and the redacted configfs preview, pause/resume and the
// retype-gated delete. Runs under happy-dom.
// =============================================================================

import { fakeScreen, flush, click, window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { openTargetDetail } = await import('./targets.js');

const iscsiTarget = (over = {}) => ({
  targetId: 't1',
  name: 'vm-store',
  protocol: 'iscsi',
  wwn: 'iqn.2026-09.local.tentaflow:helios.vm-store',
  enabled: true,
  luns: [{ index: 0, source: 'tank/vm-store', devicePath: '/dev/zvol/tank/vm-store', sizeBytes: 2199023255552, thin: true, uuid: 'u1', groupId: 1, sourceKind: 'zvol' }],
  portals: [{ interface: 'storage0', address: '10.10.0.5', port: 3260, transport: 'tcp' }],
  auth: { method: 'mutual-chap', username: 'vmware01', mutualUsername: 'helios', secret: null, mutualSecret: null, secretSet: true, mutualSecretSet: true, dhchapHash: '', dhchapDhgroup: '' },
  initiators: ['iqn.1998-01.com.vmware:esx01'],
  portGroups: [{ groupId: 1, state: 'optimized', preferred: false }],
  sessions: 2,
  sessionsKnown: true,
  state: 'active',
  stateDetail: '',
  createdAt: '2026-09-03T12:00:00Z',
  updatedAt: '2026-09-03T12:00:00Z',
  ...over,
});

const capabilities = {
  iscsi: true, nvmet: true, iser: true, nvmeRdma: true, dhchap: true,
  interfaces: [
    { name: 'storage0', address: '10.10.0.5', rdma: true, shared: false, supported: true },
    { name: 'lan0', address: '192.168.1.5', rdma: false, shared: true, supported: true },
  ],
  volumes: [],
};

test('the detail window shows the allowlist, both warnings and the redacted configfs', async () => {
  const preview = [
    'mkdir /sys/kernel/config/target/iscsi/iqn.2026-09.local.tentaflow:helios.vm-store/tpgt_1',
    'write /sys/kernel/config/target/iscsi/iqn.2026-09.local.tentaflow:helios.vm-store/tpgt_1/auth/password = ***',
  ].join('\n');
  const screen = fakeScreen({
    tentaNasTargetGetRequest: { target: iscsiTarget(), sessions: [{ client: 'iqn.1998-01.com.vmware:esx01', user: '', connectedAt: null }], configPreview: preview },
  });
  const win = openTargetDetail(screen, 't1', { body: document.body, capabilities });
  await flush();
  await flush();

  const text = win.textContent;
  assert.match(text, /iqn\.2026-09\.local\.tentaflow:helios\.vm-store/);
  assert.match(text, /tank\/vm-store/);
  // §5.5: both sentences the plan asks for are on the screen, always.
  assert.match(text, /filtr, nie login/);
  assert.match(text, /surowy dysk/);
  // The ALUA/ANA group state is visible from the first version (R8).
  assert.match(win.querySelector('#nas-td-groups').textContent, /Aktywna, zalecana/);
  // The preview is what the node writes - the REDACTION happens in Rust
  // (`block::render`, which has no mode that prints a secret), so what this
  // asserts is that the window shows the node's string unaltered and adds
  // nothing of its own. There is no redaction path in JS to exercise.
  const shown = win.querySelector('#nas-td-preview').textContent;
  assert.match(shown, /auth\/password = \*\*\*/);
  assert.ok(!/password = \w/.test(shown.replace('***', '')), shown);
  // The allowlist is editable text, one initiator per line.
  assert.equal(win.querySelector('#nas-td-initiators').getAttribute('value'), 'iqn.1998-01.com.vmware:esx01');
  // n19 writes the method and the user as "CHAP dwustronny · vmware01" (wave-4
  // round-2 critic minor 8): the separator is there, and only with a user.
  const authLine = win.querySelector('[data-f="auth-method"]').parentElement;
  assert.equal(authLine.textContent.replace(/\s+/g, ' ').trim(), 'CHAP dwustronny·vmware01');
  assert.equal(authLine.querySelector('.nas-auth-user .text-3').textContent, '·');
  screen.dispose();
});

test('an allowlist save is refused when the response carried no auth', async () => {
  // The `!t.auth` guard in `saveAllowlist` had no test. It is the difference
  // between refusing and SILENTLY DOWNGRADING: `target_auth_columns` reads a
  // missing `auth` as "the admin chose no authentication" and wipes every
  // stored secret, so an allowlist edit would turn an authenticated target
  // into an open one - with no prompt, no warning and a green job.
  //
  // `to_protocol` always fills `auth` today, so this is a guard against a
  // future response shape. That is exactly why it needs a test: nothing else
  // exercises it, and a guard nobody runs is a comment.
  let sent = null;
  const { auth, ...noAuth } = iscsiTarget();
  const screen = fakeScreen({
    tentaNasTargetGetRequest: { target: noAuth, sessions: [], configPreview: '' },
    tentaNasTargetUpdateRequest: (payload) => { sent = payload; return { job: { jobId: 'j1', kind: 'target_update', subject: 'vm-store' } }; },
  });
  const win = openTargetDetail(screen, 't1', { body: document.body, capabilities, siblings: [], onChange: () => {} });
  await flush();
  await flush();
  click(win.querySelector('[data-act="save"]'));
  await flush();
  await flush();
  assert.equal(sent, null, 'a row with no auth must not be saved back');

  // …and the ordinary row still saves, so this is a guard and not a wall.
  let sent2 = null;
  const screen2 = fakeScreen({
    tentaNasTargetGetRequest: { target: iscsiTarget(), sessions: [], configPreview: '' },
    tentaNasTargetUpdateRequest: (payload) => { sent2 = payload; return { job: { jobId: 'j2', kind: 'target_update', subject: 'vm-store' } }; },
  });
  const win2 = openTargetDetail(screen2, 't1', { body: document.body, capabilities, siblings: [], onChange: () => {} });
  await flush();
  await flush();
  click(win2.querySelector('[data-act="save"]'));
  await flush();
  await flush();
  assert.equal(sent2.auth.method, 'mutual-chap', 'the stored authentication rides along unchanged');
  screen.dispose();
  screen2.dispose();
});

test('the page of a target says what a change made of it as soon as the job ends', async (t) => {
  let now = iscsiTarget({ enabled: false, state: 'disabled' });
  const screen = fakeScreen({
    tentaNasTargetGetRequest: () => ({ target: now, sessions: [], configPreview: '' }),
    tentaNasTargetUpdateRequest: () => ({ job: { jobId: 'j1', kind: 'target_update', subject: 'vm-store' } }),
  });
  t.after(() => screen.dispose());
  let listRead = 0;
  const win = openTargetDetail(screen, 't1', { body: document.body, capabilities, siblings: [], onChange: () => { listRead += 1; } });
  await flush();
  await flush();
  const pause = win.querySelector('[data-act="pause"]');
  assert.equal(pause.getAttribute('label'), 'Wznów cel');
  click(pause);
  await flush();
  await flush();
  now = iscsiTarget();
  const [job] = screen.jobLogs;
  job.onFinish({ status: 'succeeded' });
  await flush();
  assert.equal(pause.getAttribute('label'), 'Zatrzymaj cel');
  assert.equal(listRead, 1);
});

// ---------------------------------------------------------------------------
// Wave 12 (MAJOR 27, n19): Opis, Ostatnie połączenie, Nasłuch, sessions, Rozłącz
// ---------------------------------------------------------------------------

// ----- wave 14: "Otwórz dla wszystkich" and the closed empty list -----------

// ----- Critic RDMA r1 round 2 / owner decisions 2026-09-28 -------------------
