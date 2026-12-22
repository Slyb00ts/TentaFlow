// ============ File: jobs.test.js - A task opened at one call reads in names; identifiers wait folded and ready to copy. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
globalThis.CSS ??= window.CSS;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
globalThis.fetch = async (url) => new Response(readFileSync(new URL(`../../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } });
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
const { showJob } = await import('./jobs.js');
const { modelVersion, ruleProfile, versionsNamed } = await import('./widgets.js');

const id = (n) => `${String(n).padStart(8, '0')}-aaaa-4bbb-8ccc-dddddddddddd`;
const digest = 'ab12'.repeat(16);
const [task, run, node, author, service] = [1, 2, 3, 4, 5].map(id);
const attempt = (n, inputs) => ({
  attemptId: id(n), operationId: id(n + 100), parentOperationId: id(n + 200), stepId: id(n + 300), nodeId: node, kind: 'chat', modelRole: 'primary',
  modelId: 'org/gemma-4', modelVersion: digest, versionSource: 'sha256', status: 'completed', performer: { kind: 'addon', id: service, name: 'Notes' },
  startedAt: '2026-12-20T10:00:00Z', finishedAt: '2026-12-20T10:00:05Z', inputs,
});
const input = (n) => ({ assetId: id(n), versionId: id(n + 1), assessmentId: id(n + 2), selection: JSON.stringify({ kind: 'page', page: 7, sha256: digest }) });
const row = {
  taskId: task, runId: run, conversationId: id(6), questionId: id(7), parentTaskId: null, nodeId: node, actorKind: 'user', actorId: author, actorName: 'Anna Nowak',
  origin: 'chat', operation: 'chat', status: 'completed', startedAt: '2026-12-20T10:00:00Z', finishedAt: '2026-12-20T10:01:00Z', revision: 1, attempts: 2,
  models: [['org/gemma-4', digest, 'primary']], writableHere: true, personalSource: 'detector', purposeRevision: null,
  privacy: { personal: 'no', purpose: 'Support', activityId: null, externalRef: 'REG-1' },
};
const answer = {
  row, versions: [['org/gemma-4', digest, '2026-12-01T08:00:00Z']], activities: [], runOpens: true, total: 2,
  attempts: [attempt(10, [input(20)]), attempt(11, [input(20), input(30)])], history: [{
    actorKind: 'user', actorId: author, actorName: 'Anna Nowak', changedAt: '2026-12-20T11:00:00Z', revision: 1, reason: '', fields: [{ field: 'purpose', before: '', after: 'Support' }],
  }],
  inputs: [{ assetId: id(20), versionId: id(21), name: 'contract.docx', kind: 'project_file', versionNumber: 3 }],
};

const places = { assets: [{ assetId: id(20), name: 'contract.docx', kind: 'project_file', place: ['Contracts', id(8), '2026'], updatedAt: '2026-12-20T09:00:00Z', removed: false }] };

/// What a reader sees without unfolding anything.
function visible(root) {
  const copy = document.createElement('div');
  copy.innerHTML = root.innerHTML;
  for (const hidden of copy.querySelectorAll('[hidden], tf-disclosure:not([open]) .tf-disclosure__body')) hidden.remove();
  return copy.textContent.replace(/\s+/g, ' ');
}

test('a task opened at one call unfolds only that call, in names, with every identifier folded and ready to copy', async () => {
  document.body.innerHTML = '<div id="host"></div>';
  const host = document.getElementById('host');
  const scrolled = [];
  window.HTMLElement.prototype.scrollIntoView = function scrollIntoView(options) { scrolled.push([this.dataset.attempt, options.block]); };
  await showJob({ host, state: { tab: 'jobs', id: task, attempt: id(11) }, signal: new AbortController().signal, can: () => true, send: async (action) => structuredClone(action === 'AssetLabels' ? places : answer), entitle() {}, go() {} });

  await new Promise((done) => { setTimeout(done, 0); });
  const calls = [...host.querySelectorAll('.dg-call')];
  assert.deepEqual(calls.map((call) => call.querySelector('.dg-call-more').hidden), [true, false]);
  assert.deepEqual(scrolled, [[id(11), 'start']]);
  assert.doesNotMatch(visible(host), /[0-9a-f]{8}-[0-9a-f]{4}|[0-9a-f]{32}/, 'no identifier or digest outside a fold');

  const call = visible(calls[1]);
  const since = new Date('2026-12-01T08:00:00Z').toLocaleString('en');
  const started = new Date('2026-12-20T10:00:00Z').toLocaleString('en');
  for (const shown of ['gemma-4', since, started, 'Notes', I18n.t('governance.role_primary'), I18n.t('governance.proof_sha256'), 'contract.docx', ' · Contracts › 2026 · Version 3', 'Resource unavailable']) assert.ok(call.includes(shown), `${shown} in: ${call}`);
  for (const key of ['performer', 'model_role', 'model_version', 'version_source', 'started_at', 'finished_at']) assert.ok(call.includes(I18n.t('governance.' + key)), key);

  const folds = [...calls[1].querySelectorAll('tf-disclosure')];
  assert.deepEqual(folds.map((fold) => [fold.getAttribute('label'), fold.open]), [['Input data technical details', false], ['Call technical details', false]]);
  const copied = folds.map((fold) => [...fold.querySelectorAll('[data-copy]')].map((button) => button.dataset.copy));
  assert.deepEqual(copied[0], [20, 30].flatMap((n) => [id(n), id(n + 1), digest, id(n + 2)]));
  assert.deepEqual(copied[1], ['org/gemma-4', digest, id(111), id(11), id(211), service, id(311), node]);
  assert.match(folds[0].querySelector('h4').textContent, /^contract\.docx .*Version 3/, 'identifiers stand under the name of their input');
});

test('a task marked under its open form keeps what was typed and is saved only over the mark shown', async () => {
  document.body.innerHTML = '<div id="host"></div>';
  const host = document.getElementById('host');
  const field = (key) => host.querySelector(`[data-field="${key}"]`);
  const save = async () => {
    host.querySelector('[data-action="save"]').click();
    await new Promise((done) => { setTimeout(done, 0); });
  };
  const stored = { ...row.privacy, personal: 'unknown' };
  const [sent, saved] = [[], []];
  const send = async (action, fields) => {
    if (action === 'GetTask') return structuredClone({ ...answer, row: { ...row, personalSource: 'metadata', privacy: stored } });
    sent.push([fields.shown.personal, fields.privacy.personal, fields.privacy.purpose, fields.reason]);
    if (fields.shown.personal !== stored.personal) throw new Error('the resource changed on the server');
    return { id: fields.taskId };
  };
  await showJob({ host, state: { tab: 'jobs', id: task, mode: 'edit' }, signal: new AbortController().signal, can: (right) => right !== 'activities.read', send, entitle() {}, go() {}, saved: (id) => saved.push(id) });
  field('personal').value = 'no';
  field('purpose').value = 'Customer service';
  field('reason').value = 'Checked';
  stored.personal = 'yes';
  await save();
  assert.deepEqual(['personal', 'purpose', 'reason'].map((key) => field(key).value), ['yes', 'Customer service', 'Checked']);
  assert.ok(host.querySelector('[data-met]').textContent.includes(I18n.t('governance.met_mark', { mark: 'No' })));
  assert.deepEqual(saved, []);

  field('personal').value = 'no';
  await save();
  assert.deepEqual(sent, [['unknown', 'no', 'Customer service', 'Checked'], ['yes', 'no', 'Customer service', 'Checked']]);
  assert.deepEqual(saved, [task]);
});

test('a file from a chat was given whole unless a call says otherwise, and two alike are told apart', async () => {
  const [one, two] = [40, 50].map((n) => ({ assetId: id(n), versionId: id(n + 1), name: 'Plik z czatu · TXT · 196 B', kind: 'chat_file', versionNumber: 1 }));
  const use = ({ assetId, versionId }, selection = '') => ({ assetId, versionId, assessmentId: null, selection });
  const part = JSON.stringify({ kind: 'file_part', characters: 90 });
  const changed = JSON.stringify({ kind: 'file_changed', characters: 80 });
  const task = {
    ...answer, attempts: [attempt(10, [use(one), use(two, changed)]), attempt(11, [use(one, part)])], inputs: [one, two],
  };
  const labels = { assets: [[one, '100'], [two, '900']].map(([asset, ms]) => ({ ...asset, place: [], updatedAt: `2026-12-20T09:00:00.${ms}Z`, removed: false })) };
  const show = async (can) => {
    document.body.innerHTML = '<div id="host"></div>';
    const host = document.getElementById('host');
    const send = async (action) => structuredClone(action === 'AssetLabels' ? labels : { ...task, inputs: can('catalog.read') ? task.inputs : [] });
    await showJob({ host, state: { tab: 'jobs', id: task }, signal: new AbortController().signal, can, send, entitle() {}, go() {} });
    await new Promise((done) => { setTimeout(done, 0); });
    const lines = (at) => [...at.querySelectorAll('.dg-linked .dg-secondary')].map((line) => line.textContent);
    return { card: lines(host.querySelector('[data-inputs]')), call: lines(host.querySelector('.dg-call')), folds: [...host.querySelectorAll('.dg-call h4')].map((name) => name.textContent) };
  };
  const { card, call, folds } = await show(() => true);
  assert.match(card[0], /^Last change: .*\.100.* · Version 1 · Whole file; Beginning of the file, 90 characters$/);
  assert.match(card[1], /^Last change: .*\.900.* · Version 1 · File content changed in a flow, 80 characters$/);
  assert.match(call[0], / · Version 1 · Whole file$/);
  assert.notEqual(folds[0], folds[1].replace('File content changed in a flow, 80 characters', 'Whole file'));

  const hidden = await show((right) => right !== 'catalog.read');
  assert.deepEqual(hidden.card, ['Beginning of the file, 90 characters', 'File content changed in a flow, 80 characters']);
});

test('every version of the local detector reads by its rules, and one recorded without them is given none', () => {
  const model = 'bardsai/eu-pii-anonimization-multilang-v2';
  const [weights, newer] = ['07a9'.repeat(10), 'b1c2'.repeat(10)];
  const recorded = [weights, `${weights}/pl-documents-2026-12.6`, `${weights}/pl-documents-2026-12.7`];
  const used = (versions) => versions.map((version, n) => [model, version, `2026-12-${20 + n}T08:00:00Z`]);
  const read = (versions) => versions.map((version) => modelVersion(model, version, used(versions)));
  assert.deepEqual(read(recorded), ['profile not recorded', 'profile PL 2026-12.6', 'profile PL 2026-12.7']);

  // The same rules over other weights are another version still.
  const twins = read([recorded[2], `${newer}/pl-documents-2026-12.7`]);
  assert.notEqual(twins[0], twins[1]);
  for (const name of twins) assert.match(name, /^profile PL 2026-12\.7, (?!.*[0-9a-f]{7})/);

  assert.equal(ruleProfile(`${model}@${recorded[2]}/document/2`), 'profile PL 2026-12.7');
  for (const typed of ['prof', 'Profile PL 2026-12.7', 'profile not']) assert.deepEqual(versionsNamed(typed), [model]);
  assert.deepEqual(versionsNamed('gemma'), []);
  assert.equal(modelVersion('org/gemma-4', weights, [['org/gemma-4', weights, '2026-12-01T08:00:00Z']]), `version since ${new Date('2026-12-01T08:00:00Z').toLocaleDateString('en')}`);
});
