// ===== File: modules/flows-builder/canvas.test.js - what the canvas keeps for the author while the window changes and while a block is being filled in =====
//
// Both were lost once: a window made small and large again left the first block under the palette,
// and a block was called incomplete although the text it needed stood in the field.

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { window } = globalThis;
globalThis.CSS = window.CSS;
globalThis.Document = window.Document;
const observers = [];
globalThis.ResizeObserver = class {
  constructor(callback) { observers.push(callback); }
  observe() {} unobserve() {} disconnect() {}
};

const { FlowCanvas } = await import('./canvas.js');
const { FlowConfig } = await import('./config.js');

const PROTECTION = {
  nodeType: 'data_protection', inputPorts: ['in'], outputPorts: ['full', 'review', 'blocked'],
  paramsSchema: { type: 'object', required: ['mode'], properties: {
    mode: { type: 'string', enum: ['detect', 'pseudonymize', 'anonymize'] },
    target: { type: 'string' }, purpose: { type: 'string', format: 'textarea' }, format: { type: 'string', enum: ['text', 'json'] },
    ttl_seconds: { type: 'integer' }, private_fields: { type: 'array', format: 'lines' }, public_fields: { type: 'array', format: 'lines' },
  } },
};

function place(opts = {}) {
  const root = document.body.appendChild(document.createElement('div'));
  let size = { width: 924, height: 780 };
  root.getBoundingClientRect = () => ({ left: 0, top: 0, ...size });
  const canvas = new FlowCanvas(root, opts);
  const resized = observers.at(-1);
  canvas.setTemplates([PROTECTION, { nodeType: 'output', inputPorts: ['text'], outputPorts: [] }]);
  return { canvas, resize: (width, height) => { size = { width, height }; resized(); } };
}

test('a window made small and large again, or a panel opened and closed, gives back the view the author left', () => {
  const { canvas, resize } = place();
  canvas.setData([0, 1, 2, 3].map((i) => ({ id: `n${i}`, type: 'output', x: i * 370, y: 0, config: {} })), []);
  canvas.setZoom(0.58);
  const left = { ...canvas.view };
  const edges = (index) => [canvas.nodes[index].x, canvas.nodes[index].x + 280].map((x) => x * canvas.view.zoom + canvas.view.x);

  for (const selected of [null, 'n3']) {
    canvas.selectNode(selected);
    for (const [width, height] of [[700, 780], [360, 640], [500, 700]]) {
      resize(width, height);
      assert.equal(canvas.view.zoom, left.zoom);
      // The block the inspector describes stays in sight, otherwise the drawing keeps its beginning.
      const [from, to] = edges(selected ? 3 : 0);
      assert.ok(from >= 0 && to <= width, `${selected} at ${width}: ${from}..${to}`);
    }
    canvas.render();
    resize(924, 780);
    assert.deepEqual(canvas.view, left);
  }

  // What the author does on the small canvas is their new view; a graph that fits is then shown whole.
  resize(500, 700);
  canvas.centerOn(1250, 50);
  resize(924, 780);
  assert.equal(canvas.view.zoom, left.zoom);
  assert.ok(edges(0)[0] >= 0 && edges(3)[1] <= 924);
});

test('a text counts at a pause in the typing, is one step to undo, and a cable pulled right after it is connected', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const told = [];
  let form = null;
  const { canvas } = place({ onChange: () => { told.push(canvas.edges.length); form?.refreshContext(); } });
  canvas.setData([
    { id: 'guard', type: 'data_protection', x: 0, y: 0, config: { mode: 'pseudonymize', target: 'model', format: 'text' } },
    { id: 'out', type: 'output', x: 400, y: 0, config: {} },
  ], []);
  form = new FlowConfig(document.body.appendChild(document.createElement('div')), {
    getCanvas: () => canvas, onConfigChange: (id, patch, edit) => canvas.updateNodeConfig(id, patch, edit),
  });
  canvas.selectNode('guard');
  form.show(canvas.nodes[0], PROTECTION);
  const area = form.root.querySelector('[data-bind="purpose"] textarea');
  const type = (text) => { area.value = text; area.dispatchEvent(new window.Event('input', { bubbles: true })); };
  const incomplete = () => canvas.nodesLayer.querySelector('[data-node-id="guard"]').classList.contains('error');

  area.focus();
  assert.ok(incomplete());
  for (const text of ['Odpowiedź', 'Odpowiedź na', 'Odpowiedź na wniosek']) { type(text); t.mock.timers.tick(500); }
  assert.ok(!incomplete() && canvas.incompleteNodeCount() === 0);
  assert.ok(document.activeElement === area && area.isConnected, 'the field is not redrawn under the cursor');
  assert.ok(form.typing, 'an autosave does not store a text that is still being typed');
  assert.equal(canvas.history.length, 2);

  // The rest of the text is committed by the press on the port itself, and nobody hears of it before the cable is dropped.
  type('Odpowiedź na wniosek klienta');
  told.length = 0;
  const pointer = (name, target) => {
    document.elementFromPoint = () => target;
    const event = new window.Event(name, { bubbles: true, cancelable: true });
    target.dispatchEvent(Object.assign(event, { pointerId: 1, button: 0, clientX: 0, clientY: 0 }));
  };
  pointer('pointerdown', canvas.nodesLayer.querySelector('[data-node-id="guard"] [data-port="full"]'));
  assert.equal(canvas.nodes[0].config.purpose, 'Odpowiedź na wniosek klienta');
  assert.deepEqual(told, []);
  pointer('pointerup', canvas.nodesLayer.querySelector('[data-node-id="out"] [data-port="text"]'));
  assert.deepEqual(canvas.edges.map((edge) => [edge.from_node, edge.to_node]), [['guard', 'out']]);
  assert.ok(told.length > 0 && !form.typing);

  canvas.undo();
  assert.deepEqual([canvas.edges.length, canvas.nodes[0].config.purpose], [0, 'Odpowiedź na wniosek klienta']);
  canvas.undo();
  assert.equal(canvas.nodes[0].config.purpose, undefined);
  t.mock.timers.tick(500);
  assert.equal(canvas.nodes[0].config.purpose, undefined);
  canvas.redo();
  assert.equal(canvas.nodes[0].config.purpose, 'Odpowiedź na wniosek klienta');
});

const pull = (canvas, from, to) => {
  for (const [name, node, side] of [['pointerdown', from, 'out'], ['pointerup', to, 'in']]) {
    const target = canvas.nodesLayer.querySelector(`[data-node-id="${node}"] .fb-port-${side}`);
    document.elementFromPoint = () => target;
    target.dispatchEvent(Object.assign(new window.Event(name, { bubbles: true, cancelable: true }), { pointerId: 1, button: 0, clientX: 0, clientY: 0 }));
  }
};

test('a block of an addon is joined to a block with JSON on either side, and a sound with JSON is refused', () => {
  const refused = [];
  const { canvas } = place({ onInvalidConnection: (text) => refused.push(text) });
  const template = (nodeType, input, output) => ({ nodeType, inputPorts: ['in'], outputPorts: ['full'], inputPortTypes: [input], outputPortTypes: [output] });
  // `any` is what the server makes of `object` in an older package.
  canvas.setTemplates([template('bus', 'json', 'json'), template('addon.ocena.ekg', 'any', 'any'), template('addon.firmy.nip', 'any', 'json'), template('speech', 'text', 'audio')]);
  canvas.setData(['bus', 'addon.ocena.ekg', 'addon.firmy.nip', 'speech'].map((type, i) => ({ id: `n${i}`, type, x: i * 370, y: 0, config: {} })), []);
  for (const [from, to] of [['n0', 'n1'], ['n1', 'n0'], ['n1', 'n2'], ['n2', 'n0']]) pull(canvas, from, to);
  assert.deepEqual(canvas.edges.map((edge) => `${edge.from_node}>${edge.to_node}`), ['n0>n1', 'n1>n0', 'n1>n2', 'n2>n0']);
  assert.deepEqual(refused, []);
  pull(canvas, 'n3', 'n0');
  assert.equal(canvas.edges.length, 4);
  assert.equal(refused.length, 1);
});

test('the console has a colour and a name in every language for each port type of the server', () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
  const body = read('../../../../src/flow_engine/types.rs').match(/pub fn as_wire_str[\s\S]*?\n    }/)[0];
  const types = [...body.matchAll(/=> "(\w+)"/g)].map((match) => match[1]);
  assert.ok(types.includes('json') && types.length >= 8, String(types));
  const css = read('../../../css/flows-builder.css');
  for (const type of types.filter((name) => name !== 'any')) assert.match(css, new RegExp(`\\.fb-port-type-${type}\\s*{`));
  for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
    const names = JSON.parse(read(`../../../i18n/${lang}.json`)).flows_builder.ports;
    for (const type of types) assert.ok(names[type], `${lang}: ${type}`);
  }
});
