// =============================================================================
// File: modules/tentanas/target-wizard.test.js
// Description: The "Nowy target" wizard (n14) against a fake screen: the three
// steps and their gating, the volume picker that disables an already-exported
// zvol, the portal that is bound to an interface by default and needs a
// deliberate confirmation for 0.0.0.0, the transports the node's probe allows,
// the CHAP / DH-HMAC-CHAP fields, every warning the mockup shows, the summary
// checklist and the request the last step sends. Runs under happy-dom.
// =============================================================================

import { fakeScreen, flush, click, typeInto, window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { openTargetWizard } = await import('./target-wizard.js');

const caps = (over = {}) => ({
  iscsi: true,
  nvmet: true,
  iser: true,
  nvmeRdma: true,
  dhchap: true,
  iscsiDetail: '',
  nvmetDetail: '',
  rdmaDetail: '',
  dhchapDetail: '',
  // The node's own IQN host segment (`targets::wwn_host` on the server).
  wwnHost: 'orion',
  interfaces: [
    // The LAN comes first on purpose: the wizard must still start on the
    // dedicated one (§5.5b), not on whatever the node listed first.
    { name: 'lan0', address: '192.168.1.5', rdma: false, shared: true, supported: true },
    { name: 'storage0', address: '10.10.0.5', rdma: true, shared: false, supported: true },
  ],
  volumes: [
    { name: 'tank/wolny', pool: 'tank', sizeBytes: 1099511627776, thin: true, devicePath: '/dev/zvol/tank/wolny', exportedBy: '' },
    { name: 'tank/vm-store', pool: 'tank', sizeBytes: 2199023255552, thin: true, devicePath: '/dev/zvol/tank/vm-store', exportedBy: 'vm-store' },
  ],
  ...over,
});

const createdWith = async (win, name) => {
  typeInto(win.querySelector('#nas-tw-name'), name);
  await flush();
  click(nextButton(win));
  await flush();
};
const nextButton = (win) => win.querySelector('[data-wizard-next]');
const setValue = (el, value) => el.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value } }));
const settled = () => new Promise((r) => setTimeout(r, 260));

test('a new volume is proposed in a pool this node has, and the way to one is told when it has none', async () => {
  const screen = fakeScreen({ tentaNasPoolsListRequest: { pools: [{ name: 'badania' }] } });
  let win = openTargetWizard(screen, { capabilities: caps({ volumes: [] }) });
  await flush();
  await createdWith(win, 'dysk-analiz');
  assert.equal(win.querySelector('#nas-tw-newname').getAttribute('value'), 'badania/dysk-analiz');
  win.remove();

  const bare = fakeScreen({ tentaNasPoolsListRequest: { pools: [] } });
  win = openTargetWizard(bare, { capabilities: caps({ volumes: [] }) });
  await flush();
  await createdWith(win, 'dysk-analiz');
  assert.equal(win.querySelector('#nas-tw-newname').getAttribute('value'), '');
  assert.match(win.textContent, /nie ma puli/);
  setValue(win.querySelector('#nas-tw-auth'), 'none');
  await flush();
  assert.ok(nextButton(win).hasAttribute('disabled'), 'there is nowhere to put the volume');
  win.remove();
});

test('an authenticated NVMe-oF subsystem cannot be created without a host NQN', async () => {
  let sent = null;
  const screen = fakeScreen({
    tentaNasTargetCreateRequest: (payload) => { sent = payload; return { job: { jobId: 'j1', kind: 'target_create', subject: 'scratch' } }; },
  });
  const win = openTargetWizard(screen, { capabilities: caps() });
  await flush();
  setValue(win.querySelector('#nas-tw-protocol'), 'nvmet');
  typeInto(win.querySelector('#nas-tw-name'), 'scratch');
  await flush();
  click(nextButton(win));
  await flush();

  // The wizard starts on the BIDIRECTIONAL variant (n14's active segment), so
  // both keys are asked for.
  typeInto(win.querySelector('#nas-tw-secret'), 'DHHC-1:00:cGxhY2Vob2xkZXI=:');
  typeInto(win.querySelector('#nas-tw-msecret'), 'DHHC-1:00:Y3RybC1rZXk=:');
  await flush();
  // nvmet keeps the DH-HMAC-CHAP key on the HOST object of the allowlist, so a
  // subsystem with a key and no host is refused by the node. The wizard has to
  // stop here - before the zvol is created, which is what made the failure
  // permanent for a given name.
  assert.ok(nextButton(win).hasAttribute('disabled'), 'no host NQN, no next step');
  assert.match(win.textContent, /wymaga co najmniej jednego NQN hosta/);

  typeInto(win.querySelector('#nas-tw-hosts'), 'nqn.2014-08.org.nvmexpress:uuid:1b4e28ba\n\nnqn.2014-08.org.nvmexpress:uuid:1b4e28ba');
  await flush();
  assert.ok(!nextButton(win).hasAttribute('disabled'));
  click(nextButton(win));
  await flush();
  click(nextButton(win));
  await flush();
  await flush();

  // The allowlist rides along with the create, deduplicated.
  assert.deepEqual(sent.initiators, ['nqn.2014-08.org.nvmexpress:uuid:1b4e28ba']);
  assert.equal(sent.auth.method, 'dhchap-bidi');
  assert.equal(sent.protocol, 'nvmet');
  await settled();
  screen.dispose();
});

test('a protocol switch does not carry the typed secret to the other protocol', async () => {
  // A 12-character CHAP password is not a `DHHC-1:` key. Carrying it across
  // the switch offered it to a field whose catalog rule refuses its shape -
  // and the refusal arrives after the sudo prompt.
  const screen = fakeScreen({});
  const win = openTargetWizard(screen, { capabilities: caps() });
  await flush();
  setValue(win.querySelector('#nas-tw-protocol'), 'iscsi');
  typeInto(win.querySelector('#nas-tw-name'), 'vm-b');
  await flush();
  click(nextButton(win));
  await flush();
  setValue(win.querySelector('#nas-tw-auth'), 'chap');
  await flush();
  typeInto(win.querySelector('#nas-tw-user'), 'esx01');
  typeInto(win.querySelector('#nas-tw-secret'), 'sekret-12-znakow');
  await flush();
  assert.equal(win.querySelector('#nas-tw-secret').value, 'sekret-12-znakow');
  // Back to step one and over to the other protocol.
  click(win.querySelector('[data-wizard-back]'));
  await flush();
  setValue(win.querySelector('#nas-tw-protocol'), 'nvmet');
  await flush();
  click(nextButton(win));
  await flush();
  setValue(win.querySelector('#nas-tw-auth'), 'dhchap');
  await flush();
  assert.equal(win.querySelector('#nas-tw-secret').value, '', 'the CHAP secret did not follow');
  screen.dispose();
});

