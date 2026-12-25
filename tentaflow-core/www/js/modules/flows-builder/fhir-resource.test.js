// ===== File: modules/flows-builder/fhir-resource.test.js - the "FHIR resource" and "File" blocks: the form, what the next block may read, and what they say when they cannot work =====

import { I18n, window } from '../tentabus/_test-setup.js';
import { beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.CSS ??= window.CSS;
globalThis.Document ??= window.Document;
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };

await import('/js/components/index.js');
const { FlowCanvas } = await import('/js/modules/flows-builder/canvas.js');
const { FlowConfig } = await import('/js/modules/flows-builder/config.js');
const { blockLine } = await import('/js/modules/flows-builder/cards.js');
const { explainServiceAccountError } = await import('/js/modules/flows-builder/bus-consumer.js');
const { messageFields } = await import('/js/modules/flows-builder/message-fields.js');
const { failureReason } = await import('/js/lib/failure-reason.js');
const { mountFileBlock } = await import('/js/modules/flows-builder/file-block.js');

const LANGUAGES = ['pl', 'en', 'de', 'es', 'fr'];
const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const texts = (lang) => JSON.parse(read(`../../../i18n/${lang}.json`));
const rust = (path) => read(`../../../../../${path}`);
const seeded = (type) => rust('tentaflow-core/src/db/seed.rs').match(new RegExp(`\\n {12}"${type}",\\n[\\s\\S]*?r#"(\\{"properties".*?)"#,\\n {8}\\),`))[1];
const TEMPLATE = { nodeType: 'fhir_resource', category: 'transform', inputPorts: ['in'], inputPortTypes: ['any'],
  outputPorts: ['full', 'error'], outputPortTypes: ['any', 'json'], paramsSchema: seeded('fhir_resource') };

let canvas;
let root;
beforeEach(() => {
  document.body.replaceChildren();
  const stage = document.body.appendChild(document.createElement('div'));
  Object.defineProperties(stage, { clientWidth: { value: 1200 }, clientHeight: { value: 800 } });
  root = document.body.appendChild(document.createElement('div'));
  canvas = new FlowCanvas(stage, {});
  canvas.setTemplates([TEMPLATE]);
});

function open(config) {
  canvas.setData([{ id: 'f', type: 'fhir_resource', x: 0, y: 0, config }], []);
  const form = new FlowConfig(root, { getCanvas: () => canvas, onConfigChange: (id, patch) => canvas.updateNodeConfig(id, patch) });
  form.show(canvas.node('f'), TEMPLATE);
}
const config = () => JSON.parse(JSON.stringify(canvas.node('f').config));
const at = (path) => root.querySelector(`[data-fhir="${path}"]`);
const click = (selector) => root.querySelector(selector).click();
const change = (el, value) => {
  // happy-dom upgrades a select before its options are parsed.
  el._onLightMutation?.();
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value, free: true } }));
};
/** As a pick from the list does it. */
const pick = (el, value) => el._commitOption(el.options.findIndex((option) => option.value === value));

test('a place chosen by what it holds brings its name, a typed expression may be any', () => {
  open({ action: 'read' });
  click('[data-act="add-row"][data-path="fields"]');
  const place = at('fields.0.expression');
  assert.deepEqual(place.options.find(({ value, group }) => value === 'name.family' && group === 'Pacjent'),
    { value: 'name.family', label: 'Nazwisko (name.family)', group: 'Pacjent' });
  pick(place, 'name.family');
  assert.equal(at('fields.0.expression').value, 'Nazwisko (name.family)');

  click('[data-act="add-row"][data-path="fields"]');
  change(at('fields.1.expression'), "identifier.where(system = 'urn:oid:2.16.840.1.113883.3.4424.1.1.616').value");
  change(at('fields.1.name'), 'pesel');
  // A name written by hand stays, one that came with the place follows it.
  pick(at('fields.0.expression'), 'birthDate');
  assert.deepEqual(config().fields, [{ expression: 'birthDate', name: 'data_urodzenia' },
    { expression: "identifier.where(system = 'urn:oid:2.16.840.1.113883.3.4424.1.1.616').value", name: 'pesel' }]);
  assert.equal(root.querySelector('[data-row="fields.1"] [role="alert"]').hidden, true, 'reading takes any expression of FHIRPath');

  change(at('fields.1.name'), 'data_urodzenia');
  assert.equal(at('fields.0.name').getAttribute('error'), 'Ta nazwa już jest.');
  click('[data-act="remove"][data-path="fields.1"]');
  assert.equal(at('fields.0.name').hasAttribute('error'), false);

  const paths = (settings) => messageFields({ shaper: { type: 'fhir_resource', config: settings }, entry: null }).map(({ path }) => path.join('.'));
  assert.deepEqual(paths(config()), ['payload', 'payload.data_urodzenia']);
  change(at('pass'), 'resource');
  assert.deepEqual(paths(config()), ['payload', 'vars.data_urodzenia']);
  assert.deepEqual(paths({ ...config(), action: 'check' }), ['payload']);
});

test('a resource made here starts with what is usually wanted, and is checked', () => {
  open({ action: 'read', fields: [{ expression: 'name.family', name: 'nazwisko' }] });
  change(at('action'), 'create');
  assert.equal(at('check').hasAttribute('checked'), true, 'a resource made here is checked');
  pick(at('kind'), 'Observation');
  assert.equal(at('kind').value, 'Wynik badania (Observation)');
  const made = config();
  assert.equal(made.kind, 'Observation');
  assert.deepEqual(made.set.slice(0, 3), [
    { place: 'status', value: "'final'" }, { place: 'code.coding.code', value: 'payload.kod' }, { place: 'code.text', value: 'payload.opis' }]);
  assert.equal(at('set.0.place').options.every(({ group }) => group === undefined), true, 'the places are those of the kind made');

  change(at('set.1.place'), 'kod badania');
  assert.match(root.querySelector('[data-row="set.1"] [role="alert"]').textContent, /name\.family/);
  change(at('form'), 'xml');
  assert.equal(config().form, 'xml');

  change(at('action'), 'convert');
  const turned = config();
  assert.deepEqual([turned.kind, turned.form, turned.check], [undefined, 'json', undefined]);
  assert.equal(at('check').hasAttribute('checked'), false);
  assert.equal(root.querySelector('[data-path="dictionaries"]'), null, 'no dictionary without a check');
  const toggle = at('check');
  toggle.checked = true;
  toggle.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } }));
  click('[data-act="add-row"][data-path="dictionaries"]');
  change(at('dictionaries.0.name'), 'loinc.json');
  assert.deepEqual(config().dictionaries, [{ place: '', name: 'loinc.json' }]);
  assert.match(blockLine(canvas.node('f'), TEMPLATE).about, /^Co zrobić: Zamień JSON na XML albo XML na JSON$/, 'the card shows no lists of rows');
});

// FHIR refuses a contact without its kind (rule cpt-2), so a new patient does not start with one.
test('a patient made here starts with places that pass the check by themselves', () => {
  open({ action: 'create' });
  pick(at('kind'), 'Patient');
  assert.deepEqual(config().set.map(({ place }) => place),
    ['identifier.value', 'name.family', 'name.given', 'gender', 'birthDate', 'address.line']);
  const offered = at('set.0.place').options.map(({ value }) => value);
  assert.ok(offered.includes('telecom.system') && offered.includes('telecom.value'));
});

test('every word of the forms is there in five languages', () => {
  const full = { fields: [{ expression: '', name: '' }], set: [{ place: '', value: '' }], dictionaries: [{ place: '', name: '' }], check: true };
  for (const lang of LANGUAGES) {
    const { places, kinds } = texts(lang).fhir_resource;
    assert.deepEqual([Object.keys(places).length, Object.keys(kinds).length], [32, 9], lang);
    // A label with brackets of its own would be read as a place.
    for (const text of [...Object.values(places), ...Object.values(kinds)]) assert.doesNotMatch(text, /[()]/u, `${lang}: ${text}`);
  }
  for (const action of ['check', 'convert', 'read', 'create']) {
    open({ ...full, action, kind: 'Patient' });
    const options = [...root.querySelectorAll('tf-combobox')].flatMap((el) => (el.options ?? []).flatMap(({ label, group }) => [label, group ?? '']));
    assert.doesNotMatch([root.innerHTML, ...options].join('\n'), /fhir_resource\./, action);
  }
});

test('every refusal of a save and of a run has a sentence of its own', () => {
  const found = (source, ...patterns) => new Set(patterns.flatMap((pattern) => [...source.matchAll(pattern)].map((match) => match[1])));
  const saves = (block) => found(block, /SettingsError::about\(\s*[^,]+,\s*"([a-z_]+)"/g, /SettingsError::new\(\s*"([a-z_]+)"/g, /require\([^;]*?"([a-z_]+)",\s*"[^"]*",?\s*\)/g);
  const runs = (block) => found(block, /(?:Refusal|Self)::new\(\s*"([a-z_]+)"/g, /code: "([a-z_]+)"/g, /\{NODE_TYPE\}\.([a-z_]+) /g, /PlaceError::\w+(?:\(_\))? => "([a-z_]+)"/g);
  const fhir = rust('tentaflow-core/src/flow_engine/node_adapters/fhir_resource.rs').split('#[cfg(test)]')[0];
  const file = rust('tentaflow-core/src/flow_engine/node_adapters/files.rs').split('#[cfg(test)]')[0];
  const rules = found(rust('tentaflow-health/src/fhir/problem.rs').split('pub enum Rule')[1].split('impl Rule')[0], /^ {4}([A-Z]\w+),$/gm);
  // Both blocks check a folder or a bucket they name the same way, so both refuse with these codes too.
  const placeCodes = found(rust('tentaflow-core/src/flow_engine/places.rs').split('#[cfg(test)]')[0], /Err\(\(\s*"([a-z_]+)"/g);
  assert.deepEqual([...placeCodes].sort(), ['bucket', 'folder_disk', 'folder_missing', 'folder_ours', 'folder_whole', 'prefix']);
  const withPlaces = (codes) => new Set([...codes, ...placeCodes]);
  // The save of a flow refuses a "File" block that writes where it read in a folder of the server.
  const settled = found(rust('tentaflow-core/src/dispatch/handlers.rs').split('fn settle_file_places')[1].split('\n}\n')[0], /"code": "([a-z_]+)"/g);
  assert.deepEqual([...settled], ['folder_write']);
  // `kind` is refused only when a saved flow names a resource this server no longer has.
  const fhirRuns = runs(fhir);
  assert.ok(fhirRuns.delete('kind'));
  assert.deepEqual([saves(fhir).size, fhirRuns.size, saves(file).size, runs(file).size, rules.size], [13, 9, 5, 10, 35],
    `${[...saves(fhir)]} | ${[...fhirRuns]} | ${[...saves(file)]} | ${[...runs(file)]}`);
  const keys = (type, words) => [...seeded(type).matchAll(new RegExp(`"${words}\\.([a-z_]+)"`, 'g'))].map((match) => match[1]);
  for (const lang of LANGUAGES) {
    for (const [words, type, save, run] of [['fhir_resource', 'fhir_resource', withPlaces(saves(fhir)), fhirRuns], ['file_block', 'file', new Set([...withPlaces(saves(file)), ...settled]), runs(file)]]) {
      const { error, stop, rule, ...labels } = texts(lang)[words];
      assert.deepEqual(keys(type, words).filter((key) => typeof labels[key] !== 'string'), [], `${lang} ${words}`);
      assert.deepEqual(Object.keys(error).sort(), [...save].sort(), `${lang} ${words}`);
      assert.deepEqual(Object.keys(stop).filter((key) => !['at', 'line', 'other'].includes(key)).sort(), [...run].sort(), `${lang} ${words}`);
      if (rule) assert.deepEqual(Object.keys(rule).sort(), [...rules].map((name) => name.replace(/(?!^)([A-Z])/g, '_$1').toLowerCase()).sort(), lang);
    }
  }

  assert.equal(explainServiceAccountError('protocol error BadRequest: flow validation failed: x [sa:fhir_resource {"node":"Utwórz wynik","code":"kind","name":"Pacjent"}]'),
    'Blok „Utwórz wynik”: FHIR R4 nie ma zasobu „Pacjent”. Wybierz rodzaj z listy.');
  assert.equal(explainServiceAccountError('protocol error BadRequest: flow validation failed: x [sa:file {"node":"Zapisz","code":"place_empty","name":""}]'),
    'Blok „Zapisz”: wybierz folder albo bucket.');
  assert.equal(explainServiceAccountError('protocol error PolicyDenied: block \'Zapisz\': only an administrator may let a block write files to a folder of the server [sa:file {"code":"folder_write","name":"","node":"Zapisz"}]'),
    'Blok „Zapisz”: zapis do folderu na serwerze może włączyć tylko administrator. Zostaw odczyt albo poproś administratora.');
  assert.equal(failureReason('node f: fhir_resource.not_valid [{"place":"Patient.gender","rule":"code","level":"error","about":"http://hl7.org/fhir/ValueSet/administrative-gender"}]: the resource breaks the rules of FHIR R4'),
    'Zasób jest niezgodny z FHIR R4. Patient.gender: kodu nie ma w wymaganym słowniku.');
  assert.equal(failureReason('fhir_resource.no_resource []: what came'), I18n.t('fhir_resource.stop.no_resource'));
  assert.equal(failureReason('node z: file.folder []: the folder is not one flows may use'), I18n.t('file_block.stop.folder'));
  assert.equal(failureReason('node f: fhir_resource.unfinished []: the checking of the resource did not end within 20 s'), I18n.t('fhir_resource.stop.unfinished'));
});

/** The form of a "File" block as somebody sees it: an administrator or not, with these buckets to choose from. */
async function fileForm(config, admin, buckets = []) {
  const host = document.createElement('div');
  document.body.replaceChildren(host);
  const changes = [];
  let now = structuredClone(config);
  mountFileBlock(host, {
    config: () => now,
    change: (patch) => { changes.push(patch); now = { ...now, ...patch }; },
    administrator: async () => admin,
    buckets: async (writes) => buckets.filter((one) => one.writes === writes),
  });
  await new Promise((done) => setTimeout(done));
  return { host, changes, field: (name) => host.querySelector(`[data-file="${name}"]`) };
}

test('an administrator gives a folder; anybody else keeps it greyed out and gives a new block only a bucket', async () => {
  const folder = { action: 'write', place: { kind: 'folder', path: '/srv/szpital/wyniki' }, name: 'wyniki/{payload.numer}.json' };
  const admin = await fileForm(folder, true);
  assert.equal(admin.field('kind').hasAttribute('disabled'), false);
  assert.equal(admin.field('path').hasAttribute('disabled'), false);
  assert.equal(admin.field('path').getAttribute('value'), '/srv/szpital/wyniki');
  assert.match(admin.host.textContent, new RegExp(I18n.t('file_block.folder_hint').slice(0, 30)));

  const author = await fileForm(folder, false);
  assert.equal(author.field('kind').hasAttribute('disabled'), true);
  assert.equal(author.field('path').hasAttribute('disabled'), true);
  assert.equal(author.field('name').hasAttribute('disabled'), false);
  assert.equal(author.field('action').hasAttribute('disabled'), false);

  const fresh = await fileForm({ action: 'write', name: '' }, false, [
    { instance: 's3-1', bucket: 'wyniki-laboratorium', label: 'wyniki-laboratorium', writes: true },
    { instance: 's3-1', bucket: 'tylko-odczyt', label: 'tylko-odczyt', writes: false },
  ]);
  assert.equal(fresh.field('path'), null);
  assert.equal(fresh.field('kind').value, 'bucket');
  const kinds = [...fresh.field('kind').querySelectorAll('option')].map((option) => [option.value, option.disabled]);
  assert.deepEqual(kinds, [['folder', true], ['bucket', false]]);
  assert.deepEqual(fresh.field('bucket').options.map(({ label }) => label), ['wyniki-laboratorium']);
  assert.match(fresh.host.textContent, new RegExp(I18n.t('file_block.bucket_hint_write')));
  const picker = fresh.field('bucket');
  picker.value = picker.options[0].value;
  picker.dispatchEvent(new window.CustomEvent('change', { detail: { value: picker.options[0].value } }));
  assert.deepEqual(fresh.changes.at(-1), { place: { kind: 'bucket', instance: 's3-1', bucket: 'wyniki-laboratorium', prefix: '' } });
});

function found(source, ...patterns) {
  return new Set(patterns.flatMap((pattern) => [...source.matchAll(pattern)].map((match) => match[1])));
}
