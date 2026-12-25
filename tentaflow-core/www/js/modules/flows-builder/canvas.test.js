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

/** `shrunk` is how small the whole program is drawn at the moment. */
function place(opts = {}, shrunk = 1) {
  const root = document.body.appendChild(document.createElement('div'));
  let size = { width: 924, height: 780 };
  root.getBoundingClientRect = () => ({ left: 0, top: 0, width: size.width * shrunk, height: size.height * shrunk });
  Object.defineProperties(root, { clientWidth: { get: () => size.width }, clientHeight: { get: () => size.height } });
  const canvas = new FlowCanvas(root, opts);
  const resized = observers.at(-1);
  canvas.setTemplates([PROTECTION, { nodeType: 'output', inputPorts: ['text'], outputPorts: [] }]);
  return { canvas, resize: (width, height) => { size = { width, height }; resized(); } };
}

test('a drawing opened while the program is still coming in, drawn small, stands where it will stay', () => {
  const views = [1, 0.1].map((shrunk) => {
    const { canvas } = place({}, shrunk);
    canvas.setData([0, 1, 2].map((i) => ({ id: `n${i}`, type: 'output', x: i * 370, y: 0, config: {} })), []);
    canvas.openView();
    return { ...canvas.view };
  });
  assert.deepEqual(views[1], views[0]);
});

test('a window made small and large again, or a panel opened and closed, gives back the view the author left', () => {
  const { canvas, resize } = place();
  canvas.setData([0, 1, 2, 3].map((i) => ({ id: `n${i}`, type: 'output', x: i * 370, y: 0, config: {} })), []);
  canvas.setZoom(0.58);
  const left = { ...canvas.view };
  const edges = (index) => [canvas.nodes[index].x, canvas.nodes[index].x + 168].map((x) => x * canvas.view.zoom + canvas.view.x);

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

  // What the author does on the small canvas is their new view, and it stays when there is more room.
  resize(500, 700);
  canvas.centerOn(800, 50);
  resize(924, 780);
  assert.equal(canvas.view.zoom, left.zoom);
  assert.ok(edges(3)[0] >= 0 && edges(3)[1] <= 924);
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
  assert.ok(!incomplete());
  assert.ok(document.activeElement === area && area.isConnected, 'the field is not redrawn under the cursor');
  assert.ok(form.typing, 'an autosave does not store a text that is still being typed');
  assert.equal(canvas.history.length, 2);

  // The rest of the text is committed by the press on the port itself, and nobody hears of it before the cable is dropped.
  type('Odpowiedź na wniosek klienta');
  told.length = 0;
  const pointer = (name, target, clientX = 0) => {
    document.elementFromPoint = () => target;
    const event = new window.Event(name, { bubbles: true, cancelable: true });
    target.dispatchEvent(Object.assign(event, { pointerId: 1, button: 0, clientX, clientY: 0 }));
  };
  pointer('pointerdown', canvas.nodesLayer.querySelector('[data-node-id="guard"] [data-port="full"]'));
  assert.equal(canvas.nodes[0].config.purpose, 'Odpowiedź na wniosek klienta');
  assert.deepEqual(told, []);
  const entry = canvas.nodesLayer.querySelector('[data-node-id="out"] [data-port="text"]');
  pointer('pointermove', entry, 40);
  pointer('pointerup', entry, 40);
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

const crowd = (at) => at.map(([x, y], i) => ({ id: `n${i}`, type: 'data_protection', position: { x, y }, config: {} }));
/** The least room between two blocks: beside each other for those in one row, below each other for those in one column. */
function room(canvas) {
  const found = { x: Infinity, y: Infinity };
  const boxes = canvas.nodes.map((node) => canvas._box(node));
  boxes.forEach((a, i) => boxes.slice(0, i).forEach((b) => {
    const x = Math.max(a.x - b.x - b.w, b.x - a.x - a.w);
    const y = Math.max(a.y - b.y - b.h, b.y - a.y - a.h);
    if (y < 0) found.x = Math.min(found.x, x);
    if (x < 0) found.y = Math.min(found.y, y);
  }));
  return found;
}

test('a flow with its blocks side by side opens with room between them, and one with room stays as it was', () => {
  const { canvas } = place();
  // Touching, one over the other, all in one place.
  canvas.setData(crowd([[0, 0], [262, 0], [524, 0], [524, 110], [900, 40]]), [{ from_node: 'n0', to_node: 'n1' }]);
  assert.ok(room(canvas).x >= 80 && room(canvas).y >= 40, JSON.stringify(room(canvas)));
  const [first, second, third, below] = canvas.nodes;
  assert.deepEqual([first.x, first.y], [0, 0]);
  assert.ok(first.y === second.y && second.y === third.y && third.x === below.x, 'the rows and columns of the author stay');
  assert.ok(canvas.root.querySelector('path[d^="M"]'), 'the arrow is drawn');
  canvas.setData(crowd([[50, 50], [50, 50], [50, 50]]), []);
  assert.ok(room(canvas).x >= 80);

  const roomy = crowd([[0, 0], [400, 0], [400, 200], [800, -200], [813, 77]]);
  canvas.setData(structuredClone(roomy), []);
  assert.deepEqual(canvas.getData().nodes.map((node) => node.position), roomy.map((node) => node.position));
});

test('a block let go on another or right beside it slides off, and a process is left to its author', () => {
  const { canvas } = place();
  canvas.setData(crowd([[0, 0], [400, 0], [800, 0]]), []);
  const drop = (x, y) => {
    const node = canvas.nodes[2];
    Object.assign(node, { x: 512, y: 0 });
    canvas._gesture = null;
    const gesture = canvas._dragGesture('n2');
    gesture.move({}, x - 512, y);
    gesture.end();
    return [node.x, node.y];
  };
  assert.deepEqual(drop(600, 300), [600, 300], 'where there is room it stays where it was put');
  for (const [x, y] of [[256, 0], [430, 0], [300, 60], [168, 10], [90, 0]]) {
    drop(x, y);
    assert.ok(room(canvas).x >= 80 && room(canvas).y >= 40, `${x} ${y}: ${JSON.stringify(canvas.nodes.map((node) => [node.x, node.y]))}`);
    assert.deepEqual(canvas.nodes.slice(0, 2).map((node) => [node.x, node.y]), [[0, 0], [256, 0]], 'the others do not move');
  }
  const added = canvas.addStep({ nodeType: 'output' }, { at: { x: 340, y: 40 } });
  assert.ok(added && room(canvas).x >= 80 && room(canvas).y >= 40);
});

test('a block of an addon is joined to a block with JSON on either side, and a sound with JSON is refused', () => {
  const { canvas } = place();
  const template = (nodeType, input, output) => ({ nodeType, inputPorts: ['in'], outputPorts: ['full'], inputPortTypes: [input], outputPortTypes: [output] });
  // `any` is what the server makes of `object` in an older package.
  canvas.setTemplates([template('bus', 'json', 'json'), template('addon.ocena.ekg', 'any', 'any'), template('addon.firmy.nip', 'any', 'json'), template('speech', 'text', 'audio')]);
  canvas.setData(['bus', 'addon.ocena.ekg', 'addon.firmy.nip', 'speech'].map((type, i) => ({ id: `n${i}`, type, x: i * 370, y: 0, config: {} })), []);
  for (const [from, to] of [['n0', 'n1'], ['n1', 'n0'], ['n1', 'n2'], ['n2', 'n0']]) assert.ok(!canvas.connectionRefusal(from, to), `${from} to ${to}`);
  assert.ok(canvas.connectionRefusal('n3', 'n0'));
});

test('the console has a name in every language for each port type of the server', () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
  const body = read('../../../../src/flow_engine/types.rs').match(/pub fn as_wire_str[\s\S]*?\n    }/)[0];
  const types = [...body.matchAll(/=> "(\w+)"/g)].map((match) => match[1]);
  assert.ok(types.includes('json') && types.length >= 8, String(types));
  for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
    const names = JSON.parse(read(`../../../i18n/${lang}.json`)).flows_builder.ports;
    for (const type of types) assert.ok(names[type], `${lang}: ${type}`);
  }
});
