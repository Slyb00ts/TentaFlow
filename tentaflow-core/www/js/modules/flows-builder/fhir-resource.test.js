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
const { readPlaces, refusalText, renderFilePlacesCard } = await import('/js/modules/settings-file-places.js');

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
  stage.getBoundingClientRect = () => ({ left: 0, top: 0, width: 1200, height: 800 });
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

test('every word of the forms is there in five languages', () => {
  const full = { fields: [{ expression: '', name: '' }], set: [{ place: '', value: '' }], dictionaries: [{ place: '', name: '' }], check: true };
  for (const lang of LANGUAGES) {
    const { places, kinds } = texts(lang).fhir_resource;
    assert.deepEqual([Object.keys(places).length, Object.keys(kinds).length], [31, 9], lang);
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
  // `kind` is refused only when a saved flow names a resource this server no longer has.
  const fhirRuns = runs(fhir);
  assert.ok(fhirRuns.delete('kind'));
  assert.deepEqual([saves(fhir).size, fhirRuns.size, saves(file).size, runs(file).size, rules.size], [13, 9, 5, 9, 35],
    `${[...saves(fhir)]} | ${[...fhirRuns]} | ${[...saves(file)]} | ${[...runs(file)]}`);
  const keys = (type, words) => [...seeded(type).matchAll(new RegExp(`"${words}\\.([a-z_]+)"`, 'g'))].map((match) => match[1]);
  for (const lang of LANGUAGES) {
    for (const [words, type, save, run] of [['fhir_resource', 'fhir_resource', saves(fhir), fhirRuns], ['file_block', 'file', saves(file), runs(file)]]) {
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
    'Blok „Zapisz”: wybierz miejsce na pliki.');
  assert.equal(failureReason('node f: fhir_resource.not_valid [{"place":"Patient.gender","rule":"code","level":"error","about":"http://hl7.org/fhir/ValueSet/administrative-gender"}]: the resource breaks the rules of FHIR R4'),
    'Zasób jest niezgodny z FHIR R4. Patient.gender: kodu nie ma w wymaganym słowniku.');
  assert.equal(failureReason('fhir_resource.no_resource []: what came'), I18n.t('fhir_resource.stop.no_resource'));
  assert.equal(failureReason('node f: fhir_resource.unfinished []: the checking of the resource did not end within 20 s'), I18n.t('fhir_resource.stop.unfinished'));
  assert.equal(failureReason('node z: file.read_only []: flows may only read from this place'), I18n.t('file_block.stop.read_only'));
});

test('the list of places is read from the card, and a refusal of the node is said in words', () => {
  document.body.innerHTML = renderFilePlacesCard('');
  const rows = document.querySelector('#file-places-rows');
  rows.innerHTML = `<div class="fp-place" data-id="p1"><tf-input data-role="name" value=" Wyniki "></tf-input>
    <tf-input data-role="kind" value="bucket"></tf-input><tf-input data-role="instance" value="s3-1"></tf-input>
    <tf-input data-role="bucket" value="wyniki"></tf-input><tf-input data-role="prefix" value=""></tf-input><tf-toggle data-role="writable" checked></tf-toggle></div>`;
  rows.querySelector('[data-role="writable"]').checked = true;
  assert.deepEqual(readPlaces(document), [{ id: 'p1', name: 'Wyniki', writable: true, kind: 'bucket', instance: 's3-1', bucket: 'wyniki', prefix: '' }]);
  assert.equal(refusalText({ message: 'protocol error BadRequest: refusal:file_places_folder_ours "Wyniki": the folder holds data of this server' }),
    'Miejsce „Wyniki”: w tym folderze są dane programu. Wybierz inny folder.');
  assert.equal(refusalText({ message: 'network down' }), I18n.t('settings.file_places.save_failed'));
  const codes = found(rust('tentaflow-core/src/flow_engine/places.rs'), /\("([a-z_]+)",\s*"/g, /refused\("([a-z_]+)"/g, /whole\("([a-z_]+)"/g);
  for (const lang of LANGUAGES) assert.deepEqual(Object.keys(texts(lang).settings.file_places.refused).sort(), [...codes].sort(), lang);
});

function found(source, ...patterns) {
  return new Set(patterns.flatMap((pattern) => [...source.matchAll(pattern)].map((match) => match[1])));
}
