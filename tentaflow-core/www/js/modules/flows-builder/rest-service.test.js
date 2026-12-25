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
  const switches = part.querySelectorAll('tf-toggle');
  /** Whether a person sees the element without opening anything. */
  const seen = (el) => !el.closest('[hidden]') && !el.closest('tf-disclosure:not([open])');
  return { win, part, schema, type, flip, save, addresses, seen, sent, saved, toggle: switches[0], soap: switches[1] };
}

test('a published flow gets an address and a description of its data', async () => {
  const { part, flip, type, save, addresses, seen, sent, saved, toggle, schema } = await open();
  flip(toggle);
  const [address, wsdl, job, description] = part.querySelectorAll('tf-input');
  assert.deepEqual([address, wsdl, job, description, schema].map(seen), [true, false, false, false, false], 'what only a developer needs is in the fold');
  assert.deepEqual(addresses(), [
    `POST ${location.origin}/v1/flows/pr%C3%B3bka%20nowa`,
    `${location.origin}/v1/flows/pr%C3%B3bka%20nowa/soap?wsdl`,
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
  assert.deepEqual(copied, [address, `${address}/soap?wsdl`, `${address}/jobs`, `${address}/openapi.json`]);
  clipboard.writeText = async () => { throw new Error('denied'); };
  part.querySelector('.fb-address tf-button').click();
  await settle();
  assert.match(document.body.textContent, /Zaznacz adres i skopiuj go ręcznie/);
});

test('a part that is switched off shows only its switch', async () => {
  const { win, seen } = await open({ current: null });
  const fields = [...win.querySelectorAll('tf-input, tf-textarea, tf-select')];
  assert.equal(fields.length, 12);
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

/** The rows of a table of fields as text, and what a person does with it. */
function table(part, which) {
  const el = part.querySelectorAll('.fb-described-fields')[which];
  const rows = () => el.querySelector('tf-table').rows.map((row) => [row.name.getAttribute('label'), row.kind, row.required].join(' '));
  const fill = async (name, kind, required) => {
    const win = [...document.querySelectorAll('tf-window')].at(-1);
    if (name !== undefined) win.querySelector('tf-input').value = name;
    if (kind) win.querySelector('tf-select').value = kind;
    if (required !== undefined) win.querySelector('tf-toggle').toggleAttribute('checked', required);
    win.querySelector('[data-act="submit"]').click();
    await settle();
    return win;
  };
  return {
    el, rows,
    add: (...field) => { el.querySelector(':scope > tf-button').click(); return fill(...field); },
    change: (at, ...field) => { el.querySelector('tf-table').dispatchEvent(new CustomEvent('row-click', { detail: { row: el.querySelector('tf-table').rows[at] } })); return fill(...field); },
  };
}

test('the same service is offered by SOAP with the fields somebody clicked together', async () => {
  const { part, flip, save, seen, sent, toggle, soap, schema } = await open();
  flip(toggle);
  const [takes, gives] = [table(part, 0), table(part, 1)];
  assert.deepEqual([soap, takes.el].map(seen), [true, false]);
  flip(soap);
  assert.ok([...part.querySelectorAll('tf-input')].slice(0, 2).every(seen), 'the address of the description is in sight');
  await takes.add('pesel');
  await takes.add('data_od', 'date', false);
  await gives.add('liczba', 'integer');
  assert.deepEqual([takes.rows(), gives.rows()], [['pesel tekst tak', 'data_od data nie'], ['liczba liczba całkowita tak']]);
  const input_schema = { type: 'object', required: ['pesel'], properties: { pesel: { type: 'string' }, data_od: { type: 'string', format: 'date' } } };
  assert.deepEqual(JSON.parse(schema.value), input_schema, 'the text for developers says the same');
  await save();
  assert.deepEqual(JSON.parse(sent[0].flowJson).rest_service, { input_schema, output_schema: { type: 'object', required: ['liczba'], properties: { liczba: { type: 'integer' } } }, soap: true });
});

test('a field is renamed in its place, and what the table does not show stays', async () => {
  const input_schema = {
    type: 'object', additionalProperties: false, required: ['nr', 'pesel'],
    properties: { nr: { type: 'integer', minimum: 1 }, pesel: { type: 'string', pattern: '^\\d{11}$', description: 'PESEL' }, leki: { type: 'array', items: { type: 'string' } } },
  };
  const flowJson = JSON.stringify({ ...JSON.parse(STORED), rest_service: { input_schema, output_schema: { type: 'object', properties: {} }, soap: true } });
  const { part, type, save, sent } = await open({ flowJson });
  const takes = table(part, 0);
  assert.deepEqual(takes.rows(), ['nr liczba całkowita tak', 'pesel tekst tak', 'leki lista nie']);
  const refused = await takes.change(1, 'nr');
  assert.match(refused.querySelector('tf-input').getAttribute('error'), /już jest/);
  await takes.change(1, '1 pesel');
  assert.match([...document.querySelectorAll('tf-window')].at(-1).querySelector('tf-input').getAttribute('error'), /zaczyna się od litery/);
  for (const window of [...document.querySelectorAll('tf-window')].slice(1)) window.remove();
  await takes.change(1, 'pacjent');
  await takes.change(0, 'nr', 'text', false);
  await takes.change(2, 'leki', undefined, true);
  await save();
  const { nr: _, pesel, leki } = input_schema.properties;
  assert.deepEqual(JSON.parse(sent[0].flowJson).rest_service.input_schema, { type: 'object', additionalProperties: false, required: ['pacjent', 'leki'], properties: { nr: { type: 'string' }, pacjent: pesel, leki } });
  type('{"type": "object", "properties": {"wiek": {"type": "integer"}}}');
  assert.deepEqual(takes.rows(), ['wiek liczba całkowita nie'], 'the table follows the text');
  type('{"type": "object", "oneOf": []}');
  assert.match(takes.el.textContent, /JSON Schema/);
});

test('a field goes away, and switching SOAP off leaves the descriptions', async () => {
  const output_schema = { type: 'object', properties: { nr: { type: 'integer' } } };
  const flowJson = JSON.stringify({ ...JSON.parse(STORED), rest_service: { input_schema: { type: 'object', properties: { a: { type: 'string' }, b: { type: 'string' } }, required: ['a', 'b'] }, output_schema, soap: true } });
  const { part, flip, save, sent, soap } = await open({ flowJson });
  const takes = table(part, 0);
  takes.el.querySelector('tf-table').dispatchEvent(new CustomEvent('row-click', { detail: { row: takes.el.querySelector('tf-table').rows[0] } }));
  [...document.querySelectorAll('tf-window')].at(-1).querySelector('[data-extra="remove"]').click();
  assert.deepEqual(takes.rows(), ['b tekst tak']);
  flip(soap);
  await save();
  assert.deepEqual(JSON.parse(sent[0].flowJson).rest_service, { input_schema: { type: 'object', properties: { b: { type: 'string' } }, required: ['b'] }, output_schema });
});

test('a refusal of the server is said beside the tables of a SOAP service', async () => {
  const { win, part, flip, save, toggle, soap } = await open({ refusal: 'flow rest service: soap: a field cannot be called `_xml`' });
  flip(toggle);
  flip(soap);
  await save();
  assert.match(part.querySelector('[role="alert"]').textContent, /a field cannot be called `_xml`/);
  assert.ok(win.isConnected);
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
