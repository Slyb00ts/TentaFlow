// ===== File: modules/flows-builder/rest-service.test.js - a published flow as a REST service in the flow settings window =====

import { window } from '../tentabus/_test-setup.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
globalThis.location ??= { origin: 'https://szpital.example:8090' };
await import('/js/components/index.js');
const { openPublicationWindow } = await import('/js/modules/flows-builder/publication.js');
const { BuilderOverview } = await import('/js/modules/flows-builder/overview.js');

const STORED = '{"nodes":[{"id":"t"}],"edges":[]}';
const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
afterEach(() => document.body.replaceChildren());

/** Opens the settings of a flow; `sent` collects what is saved, `refusal` is what the server answers with. */
async function open({ current = 'próbka nowa', flowJson = STORED, refusal = null } = {}) {
  const sent = [];
  const saved = [];
  const win = openPublicationWindow({
    flow: { id: 'flow-1', name: 'Próbka', flowJson },
    current,
    onSaved: (result) => saved.push(result),
    deps: { call: async (payload) => { if (refusal) throw new Error(refusal); sent.push(payload); }, readList: async () => ({ flows: [] }) },
  });
  await settle();
  const part = win.querySelector('[data-section="rest-service"]');
  const schema = part.querySelector('tf-textarea');
  const type = (text) => {
    schema.value = text;
    schema.dispatchEvent(new CustomEvent('input', { bubbles: true }));
  };
  const flip = (toggle) => {
    toggle.toggleAttribute('checked');
    toggle.dispatchEvent(new CustomEvent('change', { bubbles: true }));
  };
  const save = async () => {
    win.querySelector('[data-act="submit"]').click();
    await settle();
  };
  const addresses = () => [...part.querySelectorAll('tf-input')].map((input) => input.getAttribute('value'));
  /** Whether a person sees the element without opening anything. */
  const seen = (el) => !el.closest('[hidden]') && !el.closest('tf-disclosure:not([open])');
  return { win, part, schema, type, flip, save, addresses, seen, sent, saved, toggle: part.querySelector('tf-toggle') };
}

test('a published flow gets an address and a description of its data', async () => {
  const { part, flip, type, save, addresses, seen, sent, saved, toggle, schema } = await open();
  flip(toggle);
  const [address, job, description] = part.querySelectorAll('tf-input');
  assert.deepEqual([address, job, description, schema].map(seen), [true, false, false, false], 'what only a developer needs is in the fold');
  assert.deepEqual(addresses(), [
    `POST ${location.origin}/v1/flows/pr%C3%B3bka%20nowa`,
    `POST ${location.origin}/v1/flows/pr%C3%B3bka%20nowa/jobs`,
    `GET ${location.origin}/v1/flows/pr%C3%B3bka%20nowa/openapi.json`,
  ]);
  assert.match(part.textContent, /klucz API z prawem do tego przepływu/);
  type('{"type": ');
  await save();
  assert.equal(sent.length, 0);
  assert.match(schema.getAttribute('error'), /JSON Schema/);
  assert.ok(seen(schema), 'the field at fault is in sight');
  type('{"type": "object"}');
  await save();
  const service = { input_schema: { type: 'object' } };
  assert.deepEqual(sent, [{ flowId: 'flow-1', flowJson: JSON.stringify({ ...JSON.parse(STORED), rest_service: service }) }]);
  assert.deepEqual(saved[0].restService, service);
});

test('the address is copied without the word before it, and a refusal of the browser is said', async (t) => {
  const { part, flip, toggle } = await open();
  flip(toggle);
  const copied = [];
  const clipboard = { writeText: async (text) => { copied.push(text); } };
  Object.defineProperty(globalThis.navigator, 'clipboard', { configurable: true, value: clipboard });
  t.after(() => { delete globalThis.navigator.clipboard; });
  for (const button of part.querySelectorAll('.fb-address tf-button')) button.click();
  await settle();
  const address = `${location.origin}/v1/flows/pr%C3%B3bka%20nowa`;
  assert.deepEqual(copied, [address, `${address}/jobs`, `${address}/openapi.json`]);
  clipboard.writeText = async () => { throw new Error('denied'); };
  part.querySelector('.fb-address tf-button').click();
  await settle();
  assert.match(document.body.textContent, /Zaznacz adres i skopiuj go ręcznie/);
});

test('a part that is switched off shows only its switch', async () => {
  const { win, seen } = await open({ current: null });
  const fields = [...win.querySelectorAll('tf-input, tf-textarea, tf-select')];
  assert.equal(fields.length, 11);
  assert.deepEqual(fields.filter(seen), []);
  assert.equal([...win.querySelectorAll('tf-toggle')].filter(seen).length, 4);
});

test('a new description of the data leaves the SOAP side and the description of the result alone', async () => {
  const soap = { output_schema: { type: 'object', properties: { nr: { type: 'integer' } } }, soap: true };
  const flowJson = JSON.stringify({ ...JSON.parse(STORED), rest_service: { input_schema: { type: 'object' }, ...soap } });
  const { win, type, save, sent } = await open({ flowJson });
  type('{"type": "object", "required": ["pesel"]}');
  await save();
  assert.deepEqual(JSON.parse(sent[0].flowJson).rest_service, { input_schema: { type: 'object', required: ['pesel'] }, ...soap });
  win.remove();
  const same = await open({ flowJson });
  await same.save();
  assert.deepEqual(same.sent.filter((change) => change.flowJson), [], 'saved untouched, the declaration is not sent again');
});

test('without a name in the API there is no service', async () => {
  const flowJson = '{"nodes":[],"edges":[],"rest_service":{}}';
  const { win, part, flip, save, sent, toggle } = await open({ flowJson });
  assert.ok(toggle.hasAttribute('checked'));
  flip(win.querySelector('tf-toggle'));
  assert.ok(toggle.hasAttribute('disabled'));
  assert.match(part.textContent, /Najpierw udostępnij przepływ w API/);
  await save();
  assert.deepEqual(sent, [{ flowId: 'flow-1', publishedModelName: '', flowJson: '{"nodes":[],"edges":[]}' }]);
});

test('a data description the server refuses is explained at its field', async () => {
  const { win, flip, type, save, toggle, schema } = await open({ refusal: 'flow rest service: invalid schema: unsupported keyword `if`' });
  flip(toggle);
  type('{"if": {}}');
  await save();
  assert.match(schema.getAttribute('error'), /Serwer nie przyjął tego opisu: unsupported keyword `if`/);
  assert.ok(win.isConnected, 'the window stays open');
});

test('the panel of a flow says whether it is a service and where', () => {
  const card = (state) => {
    const root = document.createElement('div');
    const panel = new BuilderOverview({ mode: 'flow', name: 'Próbka', flowVariables: [], ...state });
    panel.tab = 'share';
    panel.draw(root);
    return [...root.querySelectorAll('.fb-share')].find((el) => /usługę REST/.test(el.textContent)).textContent;
  };
  const flowRow = { publishedModelName: 'próbka nowa' };
  assert.match(card({ flowRow, flowRestService: {} }), /włączone.*POST https:\/\/szpital\.example:8090\/v1\/flows\/pr%C3%B3bka%20nowa$/);
  assert.match(card({ flowRow, flowRestService: null }), /wyłączone/);
  assert.match(card({ flowRow: {}, flowRestService: {} }), /wyłączone/, 'without a name there is no address');
});
