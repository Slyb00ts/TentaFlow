// =============================================================================
// Plik: modules/tentanas/pool-wizard-elastic.test.js
// Opis: Rzeczywisty kreator i komponenty DOM z kontrolowanym transportem NAS.
// =============================================================================
import { fakeScreen, flush, click, typeInto, window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { openPoolWizard } = await import('./pool-wizard.js');
const GB = 1024 ** 3;
const disks = [32, 64, 64, 64].map((n, i) => ({ diskId: `id${i}`, name: `sd${i}`, serial: `serial${i}`, sizeBytes: n * GB, health: 'ok', model: 'Disk', kind: 'hdd' }));
const job = { jobId: 'j1', kind: 'elastic_create', status: 'succeeded', log: [], progressPct: 100 };
function preview(p) {
  return { plan: { usableBytes: 96 * GB, rawBytes: 160 * GB, parityBytes: 64 * GB, cacheBytes: 0, faultTolerance: p.parityDiskIds.length, refusals: [], warnings: [], unionPath: `/mnt/${p.name}`, wipedDevices: [...p.dataDiskIds, ...p.parityDiskIds].map((id) => '/dev/' + disks.find((d) => d.diskId === id).name), stepsPreview: 'mkfs; mount' } };
}
const next = (win) => click(win.querySelector('[data-wizard-next]'));
const back = (win) => click(win.querySelector('[data-wizard-back]'));
const change = (el, value) => el.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { value } }));
function check(win, id, role = 'disks', checked = true) {
  const cb = win.querySelector(`#nas-pw-${role} [data-disk="${id}"] tf-checkbox`);
  cb.checked = checked;
  cb.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { checked } }));
}
function setup(fixtures = {}, options = {}) {
  const screen = fakeScreen({ tentaNasElasticCapabilitiesRequest: { capabilities: { mergerfs: true, snapraid: true, filesystems: ['xfs', 'ext4'], detail: '' }, freeDisks: disks }, tentaNasElasticArrayPlanRequest: preview, tentaNasElasticArrayCreateRequest: { job }, tentaNasJobGetRequest: { job }, ...fixtures });
  screen.nodeId = 'node-orion'; screen.tab = 'pools';
  const win = openPoolWizard(screen, options);
  return { screen, win };
}
async function toParity(win) {
  await flush();
  change(win.querySelector('#nas-pw-kind'), 'elastic'); next(win);
  check(win, 'id0'); check(win, 'id1'); next(win);
  typeInto(win.querySelector('#nas-pw-name'), 'media');
}
async function toSummary(win) {
  await toParity(win);
  check(win, 'id2', 'parity');
  click(win.querySelector('[data-pw-preview]')); await flush(); await flush();
  next(win); typeInto(win.querySelector('#nas-pw-confirm'), 'media');
}
for (const reply of [{}, { plan: { refusals: [] } }, { plan: { ...preview({ name: 'media', dataDiskIds: ['id0'], parityDiskIds: [] }).plan, refusals: [{ detail: 'disk_in_use' }] } }]) {
}
for (const outcome of ['approval', 'unknown']) {
}
for (const stale of ['node', 'tab', 'window', 'disposed']) {
  test('opóźnione sudo po zmianie ' + stale + ' nie wysyła create', async () => {
    const { screen, win } = setup(); await toSummary(win);
    let send; let resolve;
    screen.withSudo = (fn, title, guard) => new Promise((r) => { send = () => { assert.equal(guard(), false); return fn('secret'); }; resolve = r; });
    next(win);
    if (stale === 'node') screen.nodeId = 'other';
    if (stale === 'tab') screen.tab = 'jobs';
    if (stale === 'window') win.remove();
    if (stale === 'disposed') screen.disposed = true;
    resolve(await send()); await flush();
    assert.equal(screen.calls.some((c) => c.kind.includes('Create')), false); screen.dispose();
  });
}
for (const stale of ['node', 'tab', 'window']) {
}
