// ===== File: modules/flows-builder/combine-fields.test.js - "Połącz" as one document: the names of its fields, where it may go, what it says when it cannot =====

import '../tentabus/_test-setup.js';
import { beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { window } = globalThis;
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

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const paramsSchema = read('../../../../src/db/seed.rs').match(/\n {12}"combine",\n[\s\S]*?r#"(\{"properties".*?)"#,\n {8}\),/)[1];
const template = (nodeType, inputs, outputs, extra = {}) => ({
  nodeType, inputPorts: Object.keys(inputs), inputPortTypes: Object.values(inputs), outputPorts: Object.keys(outputs), outputPortTypes: Object.values(outputs), ...extra,
});
const COMBINE = template('combine', { in: 'any' }, { full: 'text' }, { paramsSchema });
const TEMPLATES = [COMBINE, template('trigger', {}, { text: 'text' }), template('external_service', { in: 'any' }, { full: 'json', failed: 'json' }),
  template('llm', { in: 'text' }, { full: 'text' }), template('output', { text: 'text', json: 'json' }, {})];
const line = (from, to, fromPort = 'full', toPort = 'in') => ({ id: `${from}-${to}`, from_node: from, to_node: to, from_port: fromPort, to_port: toPort });

let canvas;
let form;
let root;
beforeEach(() => {
  document.body.replaceChildren();
  const stage = document.body.appendChild(document.createElement('div'));
  Object.defineProperties(stage, { clientWidth: { value: 1200 }, clientHeight: { value: 800 } });
  root = document.body.appendChild(document.createElement('div'));
  canvas = new FlowCanvas(stage, { onChange: () => form?.refreshContext() });
  canvas.setTemplates(TEMPLATES);
  canvas.setData([
    { id: 't', type: 'trigger', x: 0, y: 0, config: {} },
    { id: 'lab', type: 'external_service', label: 'Wyniki żelaza', x: 300, y: 0, config: {} },
    { id: 'leki', type: 'external_service', x: 300, y: 200, config: {} },
    { id: 'all', type: 'combine', x: 600, y: 0, config: { separator: '\n\n' } },
    { id: 'out', type: 'output', x: 900, y: 0, config: {} },
  ], [line('t', 'lab', 'text'), line('t', 'leki', 'text'), line('lab', 'all'), line('leki', 'all'), line('all', 'out', 'full', 'text')]);
  form = new FlowConfig(root, { getCanvas: () => canvas, onConfigChange: (id, patch) => canvas.updateNodeConfig(id, patch) });
  form.show(canvas.node('all'), COMBINE);
});

const all = () => canvas.node('all');
const names = () => (all().config.fields ?? []).map(({ from, name }) => [from, name]);
const inputs = () => [...root.querySelectorAll('.fb-combine-fields tf-input')];
const change = (el, value) => {
  // happy-dom upgrades a select before its options are parsed.
  el._onLightMutation?.();
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
};
const choose = (result) => change(root.querySelector('[data-bind="result"]'), result);
const into = () => canvas.edges.find((edge) => edge.to_node === 'out').to_port;

test('one choice names every input after its block and sends the document where JSON is taken; the other brings the text back', () => {
  assert.ok(root.querySelector('[data-bind="separator"]'));
  assert.equal(inputs().length, 0);
  choose('fields');
  assert.deepEqual(names(), [['lab', 'wyniki_zelaza'], ['leki', 'wywolaj_usluge']]);
  assert.deepEqual(inputs().map((el) => [el.getAttribute('label'), el.value]), [['Wyniki żelaza', 'wyniki_zelaza'], ['Wywołaj usługę', 'wywolaj_usluge']]);
  assert.match(root.textContent, /has\(payload\.wyniki_zelaza\)/);
  assert.ok(!root.querySelector('[data-bind="separator"]'));
  assert.equal(into(), 'json');
  assert.equal(blockLine(all(), COMBINE).about, 'Wynik: Jeden dokument z polami');
  choose('text');
  assert.equal(into(), 'text');
  assert.ok(root.querySelector('[data-bind="separator"]'));
});

test('a field keeps its name whatever happens to the block before it, and a new line gets a free one', () => {
  choose('fields');
  change(inputs()[0], ' laboratorium ');
  canvas.updateNodeLabel('lab', 'Ferrytyna');
  assert.deepEqual(names()[0], ['lab', 'laboratorium']);
  assert.deepEqual([inputs()[0].getAttribute('label'), inputs()[0].value], ['Ferrytyna', 'laboratorium']);

  canvas.nodes.push({ id: 'leki2', type: 'external_service', x: 300, y: 400, config: {} });
  assert.ok(canvas.tryConnect('leki2', 'all'));
  assert.deepEqual(names(), [['lab', 'laboratorium'], ['leki', 'wywolaj_usluge'], ['leki2', 'wywolaj_usluge_2']]);

  // A model put on the line: what it hands on is still the laboratory.
  canvas._insertOn(canvas.edges.find((edge) => edge.id === 'lab-all'), { id: 'opis', type: 'llm', config: {} });
  canvas._geometryChanged();
  assert.deepEqual(names().find(([from]) => from === 'opis'), ['opis', 'laboratorium']);
  canvas.removeNodes(['opis']);
  assert.deepEqual(names().find(([from]) => from === 'lab'), ['lab', 'laboratorium']);

  canvas.selectEdge('leki-all');
  canvas.deleteSelected();
  assert.deepEqual(names().map(([, name]) => name).sort(), ['laboratorium', 'wywolaj_usluge_2']);
});

test('a missing name and one given twice are said at the field, and so is a block that takes no JSON', () => {
  choose('fields');
  change(inputs()[1], 'wyniki_zelaza');
  assert.deepEqual(inputs().map((el) => el.getAttribute('error')), Array(2).fill('To pole ma już inne wejście. Każde musi mieć własną nazwę.'));
  change(inputs()[1], '');
  assert.deepEqual(inputs().map((el) => el.getAttribute('error')), [null, 'Wpisz nazwę pola.']);
  assert.ok(!root.querySelector('tf-alert'));

  choose('text');
  canvas.nodes.push({ id: 'model', type: 'llm', x: 900, y: 300, config: {} });
  assert.ok(canvas.tryConnect('all', 'model'));
  choose('fields');
  assert.match(root.querySelector('tf-alert').getAttribute('message'), /^Blok „Wywołanie LLM” nie przyjmuje danych JSON/);
  assert.ok(canvas.connectionRefusal('all', 'model'));
});

test('the block after it is offered the names', () => {
  choose('fields');
  const paths = messageFields({ shaper: all(), entry: canvas.node('t') }).map(({ path }) => path.join('.'));
  assert.deepEqual(paths, ['payload', 'payload.wyniki_zelaza', 'payload.wywolaj_usluge']);
});

test('a refused save and a stopped run are told in the reader\'s words, in every language', () => {
  const refusals = {
    combine_no_name: { node: 'Karta', input: 'external_service' }, combine_same_name: { node: 'combine', name: 'leki' },
    combine_starts_loop: { node: 'Karta' }, port_types: { node: 'Karta', from_type: 'json', to: 'Opis', to_type: 'text' },
  };
  const handlers = read('../../../../src/dispatch/handlers.rs');
  for (const kind of Object.keys(refusals)) assert.ok(handlers.includes(`"${kind}"`), kind);
  const explain = (kind) => explainServiceAccountError(`protocol error bad_request: x [sa:${kind} ${JSON.stringify(refusals[kind])}]`);
  assert.equal(explain('combine_no_name'), 'Blok „Karta”: wejście z bloku „Wywołaj usługę” nie ma nazwy pola. Wpisz ją w ustawieniach bloku.');
  assert.equal(explain('combine_same_name'), 'Blok „Połącz”: dwa wejścia mają pole „leki”. Każde musi mieć własną nazwę.');
  assert.match(explain('port_types'), /^Blok „Karta” oddaje dane JSON, a blok „Opis” przyjmuje tylko tekst\./);
  const stop = 'node \'c\' failed: combine.file_input "zdjęcia \\"RTG\\"": one document takes text and JSON, this input is a file';
  assert.equal(failureReason(stop), 'Do pola „zdjęcia "RTG"” trafił plik albo obraz. Jeden dokument składa się tylko z tekstu i danych JSON.');

  const keys = Object.keys(JSON.parse(read('../../../i18n/pl.json')).flows_config).filter((key) => key.startsWith('combine_'));
  assert.ok(keys.length >= 10);
  for (const lang of ['en', 'de', 'es', 'fr']) {
    const texts = JSON.parse(read(`../../../i18n/${lang}.json`)).flows_config;
    for (const key of keys) assert.ok(texts[key], `${lang}: ${key}`);
    for (const kind of Object.keys(refusals)) assert.ok(texts.sa_error[kind], `${lang}: ${kind}`);
  }
});
