// ===== File: modules/flows-builder/hl7-message.test.js - the "HL7 message" block: its form, what the next block may read, and what it says when it cannot work =====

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

const LANGUAGES = ['pl', 'en', 'de', 'es', 'fr'];
const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const texts = (lang) => JSON.parse(read(`../../../i18n/${lang}.json`));
const rust = (path) => read(`../../../../../${path}`);
const paramsSchema = rust('tentaflow-core/src/db/seed.rs').match(/\n {12}"hl7_message",\n[\s\S]*?r#"(\{"properties".*?)"#,\n {8}\),/)[1];
const TEMPLATE = { nodeType: 'hl7_message', category: 'transform', inputPorts: ['in'], inputPortTypes: ['any'],
  outputPorts: ['full', 'error'], outputPortTypes: ['json', 'json'], paramsSchema };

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
  canvas.setData([{ id: 'h', type: 'hl7_message', x: 0, y: 0, config }], []);
  const form = new FlowConfig(root, { getCanvas: () => canvas, onConfigChange: (id, patch) => canvas.updateNodeConfig(id, patch) });
  form.show(canvas.node('h'), TEMPLATE);
}
const config = () => JSON.parse(JSON.stringify(canvas.node('h').config));
const at = (path) => root.querySelector(`[data-hl7="${path}"]`);
const click = (selector) => root.querySelector(selector).click();
const change = (el, value) => {
  // happy-dom upgrades a select before its options are parsed.
  el._onLightMutation?.();
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value, free: true } }));
};
/** As a pick from the list does it. */
const pick = (el, value) => el._commitOption(el.options.findIndex((option) => option.value === value));

test('a place chosen by what it holds brings its name, a typed one may be any', () => {
  open({ action: 'read' });
  click('[data-act="add-row"][data-path="fields"]');
  const place = at('fields.0.place');
  assert.deepEqual(place.options.find(({ value }) => value === 'PID-3.1'), { value: 'PID-3.1', label: 'Numer pacjenta (PID-3.1)', group: 'Pacjent' });
  assert.equal(place.options.some(({ value }) => value.startsWith('OBX')), false, 'a message has many results: they are read as a list');
  pick(place, 'PID-3.1');
  assert.equal(at('fields.0.place').value, 'Numer pacjenta (PID-3.1)');

  click('[data-act="add-row"][data-path="fields"]');
  change(at('fields.1.place'), ' pid-3[2].1');
  change(at('fields.1.name'), 'pesel');
  // A name written by hand stays, one that came with the place follows it.
  change(at('fields.1.place'), 'pid.19');
  pick(at('fields.0.place'), 'PID-5.1');
  assert.deepEqual(config().fields, [{ place: 'PID-5.1', name: 'nazwisko' }, { place: 'PID-19', name: 'pesel' }]);

  const alert = () => root.querySelector('[data-row="fields.1"] [role="alert"]');
  assert.equal(alert().hidden, true);
  change(at('fields.1.place'), 'nazwisko');
  assert.match(alert().textContent, /PID-5\.1/);
  change(at('fields.1.name'), 'nazwisko');
  assert.equal(at('fields.0.name').getAttribute('error'), 'Ta nazwa już jest.');
  click('[data-act="remove"][data-path="fields.1"]');
  assert.equal(at('fields.0.name').hasAttribute('error'), false);
  assert.equal(config().fields.length, 1);
});

test('segments that repeat are read as a list, and the next block is told every name', () => {
  open({ action: 'read', fields: [{ place: 'PID-5.1', name: 'nazwisko' }] });
  pick(root.querySelector('[data-act="add-list"]'), 'OBX');
  const [results] = config().lists;
  assert.equal(results.name, 'wyniki');
  assert.equal(results.segment, 'OBX');
  assert.deepEqual(results.fields.slice(0, 4).map(({ place, name }) => [place, name]),
    [['OBX-3.1', 'kod_parametru'], ['OBX-3.2', 'parametr'], ['OBX-5', 'wartosc'], ['OBX-6.1', 'jednostka']]);

  change(root.querySelector('[data-act="add-list"]'), 'wyniki pacjenta');
  assert.match(root.textContent, /trzy litery lub cyfry/);
  change(root.querySelector('[data-act="add-list"]'), 'zlb');
  assert.deepEqual(config().lists[1], { name: 'zlb', segment: 'ZLB', fields: [{ place: '', name: '' }] });
  change(at('lists.1.fields.0.place'), 'OBX-3');
  assert.match(root.querySelector('[data-row="lists.1.fields.0"] [role="alert"]').textContent, /ZLB-/);
  // A name inside a list is its own: it may stand outside of it as well.
  change(at('lists.0.fields.2.name'), 'nazwisko');
  assert.equal(root.querySelectorAll('[error]').length, 0);

  const paths = (settings) => messageFields({ shaper: { type: 'hl7_message', config: settings }, entry: null }).map(({ path }) => path.join('.'));
  assert.deepEqual(paths(config()), ['payload', 'payload.nazwisko', 'payload.wyniki', 'payload.zlb']);
  change(at('pass'), 'message');
  assert.deepEqual(paths(config()), ['payload', 'vars.nazwisko', 'vars.wyniki', 'vars.zlb']);
  assert.deepEqual(paths({ ...config(), action: 'change' }), ['payload']);
});

test('what is written comes from the field of the same name, and another action takes only its own settings', () => {
  open({ action: 'read', fields: [{ place: 'PID-5.1', name: 'nazwisko' }] });
  change(at('action'), 'create');
  assert.equal(at('check').hasAttribute('checked'), true, 'a message made here is checked');
  change(at('version'), '2.6');
  pick(at('kind'), 'ORU^R01');
  assert.equal(at('kind').value, 'Wyniki badań (ORU^R01)');
  click('[data-act="add-row"][data-path="set"]');
  pick(at('set.0.place'), 'PID-5.1');
  pick(root.querySelector('[data-act="add-list"]'), 'OBX');
  const made = config();
  assert.deepEqual(made.set, [{ place: 'PID-5.1', value: 'payload.nazwisko' }]);
  assert.equal(made.kind, 'ORU^R01');
  assert.equal(made.version, '2.6');
  assert.equal(made.add[0].from, 'payload.wyniki');
  assert.deepEqual(made.add[0].set.filter(({ place }) => ['OBX-2', 'OBX-5', 'OBX-11'].includes(place)).map(({ value }) => value), ["'ST'", 'item.wartosc', "'F'"]);

  change(at('action'), 'change');
  change(at('remove'), 'zpi; nte');
  const changed = config();
  assert.deepEqual([changed.kind, changed.version, changed.remove], [undefined, undefined, ['ZPI', 'NTE']]);
  assert.equal(at('check').hasAttribute('checked'), false);
  assert.match(blockLine(canvas.node('h'), TEMPLATE).about, /^Co zrobić: Zmień wiadomość$/, 'the card shows no lists of rows');
});

test('every word of the form is there in five languages', async () => {
  const full = { fields: [{ place: '', name: '' }], set: [{ place: '', value: '' }], lists: [{ name: '', segment: 'OBX', fields: [] }], add: [{ segment: 'AL1', from: '', set: [] }] };
  for (const lang of LANGUAGES) {
    const { places, lists, kinds, segments } = texts(lang).hl7_message;
    assert.deepEqual([Object.keys(places).length, Object.keys(lists).length, Object.keys(kinds).length, Object.keys(segments).length], [53, 6, 9, 5], lang);
    // A label with brackets of its own would be read as a place.
    for (const text of [...Object.values(places), ...Object.values(kinds)]) assert.doesNotMatch(text, /[()]/);
  }
  for (const action of ['read', 'change', 'create', 'split']) {
    open({ ...full, action });
    const options = [...root.querySelectorAll('tf-combobox')].flatMap((el) => el.options.flatMap(({ label, group }) => [label, group ?? '']));
    assert.doesNotMatch([root.innerHTML, ...options].join('\n'), /hl7_message\./, action);
  }
});

test('every refusal of a save and of a run has a sentence of its own', () => {
  const block = rust('tentaflow-core/src/flow_engine/node_adapters/hl7_message.rs').split('#[cfg(test)]')[0];
  const found = (source, ...patterns) => new Set(patterns.flatMap((pattern) => [...source.matchAll(pattern)].map((match) => match[1])));
  const saves = found(block, /SettingsError::about\(\s*[^,]+,\s*"([a-z_]+)"/g, /SettingsError::new\(\s*"([a-z_]+)"/g, /require\([^;]*?"([a-z_]+)",\s*"[^"]*",?\s*\)/g);
  const runs = found(block, /(?:Refusal|Self)::new\(\s*"([a-z_]+)"/g, /code: "([a-z_]+)"/g, /\{NODE_TYPE\}\.([a-z_]+) /g);
  const rules = found(rust('tentaflow-health/src/hl7v2/problem.rs').split('impl Rule')[0], /^ {4}([A-Z]\w+),$/gm);
  // Only the answer of an MLLP bridge to a hospital system carries these two; a block of a flow never does.
  for (const answered of ['OwnRules', 'NotNow']) assert.ok(rules.delete(answered), answered);
  assert.deepEqual([saves.size, runs.size, rules.size], [13, 8, 18], `${[...saves]} | ${[...runs]} | ${[...rules]}`);
  const seeded = [...paramsSchema.matchAll(/"hl7_message\.([a-z_]+)"/g)].map((match) => match[1]);
  assert.equal(seeded.length, 16);
  for (const lang of LANGUAGES) {
    const { error, stop, rule, ...words } = texts(lang).hl7_message;
    assert.deepEqual(seeded.filter((key) => typeof words[key] !== 'string'), [], lang);
    assert.deepEqual(Object.keys(error).sort(), [...saves].sort(), lang);
    assert.deepEqual(Object.keys(stop).filter((key) => !['at', 'line', 'other'].includes(key)).sort(), [...runs].sort(), lang);
    assert.deepEqual(Object.keys(rule).sort(), [...rules].map((name) => name.replace(/(?!^)([A-Z])/g, '_$1').toLowerCase()).sort(), lang);
  }

  assert.equal(explainServiceAccountError('protocol error BadRequest: flow validation failed: x [sa:hl7_message {"node":"Czytaj wynik","code":"name_empty","name":"PID-5.1"}]'),
    'Blok „Czytaj wynik”: wpisz nazwę w przepływie dla PID-5.1.');
  assert.equal(failureReason('node h: hl7_message.not_valid [{"place":"PID-7","rule":"format"},{"place":"OBX[2]-3","rule":"value_missing"}]: the message breaks the rules of HL7'),
    'Wiadomość jest niezgodna z normą HL7. PID-7: wartość jest źle zapisana; OBX[2]-3: brakuje wymaganej wartości.');
  assert.equal(failureReason('hl7_message.unreadable [{"place":"#2","rule":"segment"}]: a segment'), 'Nie da się odczytać wiadomości HL7. Linia 2: segment ma złą nazwę.');
  assert.equal(failureReason('hl7_message.value [{"place":"PID-5.1"}]: the value'), 'Nie udało się obliczyć wartości dla PID-5.1. Sprawdź, czy przepływ ma to pole.');
  assert.equal(failureReason('hl7_message.no_message []: what came'), I18n.t('hl7_message.stop.no_message'));
  assert.equal(failureReason('hl7_message.new_one []: a newer server'), I18n.t('hl7_message.stop.other'));
});
