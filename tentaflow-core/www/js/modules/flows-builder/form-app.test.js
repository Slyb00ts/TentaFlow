// ===== File: modules/flows-builder/form-app.test.js - the fields of an application with a form in the flow settings window =====

import { window } from '../tentabus/_test-setup.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
globalThis.location ??= { origin: 'https://szpital.example:8090' };
await import('/js/components/index.js');
const { openPublicationWindow } = await import('/js/modules/flows-builder/publication.js');
const { fieldId } = await import('/js/modules/flows-builder/form-app.js');

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
afterEach(() => document.body.replaceChildren());

/** Opens the settings of a flow with `app` in it; `sent` collects what is saved. */
async function open(app = null) {
  const sent = [];
  const flowJson = JSON.stringify({ nodes: [], edges: [], ...(app ? { app } : {}) });
  const win = openPublicationWindow({
    flow: { id: 'flow-1', name: 'Ryzyko', flowJson }, current: null,
    deps: { call: async (payload) => { sent.push(JSON.parse(payload.flowJson).app); }, readList: async () => ({ flows: [] }) },
  });
  await settle();
  const part = win.querySelector('[data-section="form-app"]');
  const rows = () => [...part.querySelectorAll('.fb-form-field')];
  return {
    part, rows, sent,
    flip: () => {
      const toggle = part.querySelector('tf-toggle');
      toggle.toggleAttribute('checked');
      toggle.dispatchEvent(new CustomEvent('change', { bubbles: true }));
    },
    name: (at, text) => {
      const input = rows()[at].querySelector('tf-input');
      input.value = text;
      input.dispatchEvent(new CustomEvent('input', { bubbles: true }));
    },
    kind: (at, value) => {
      const select = rows()[at].querySelector('tf-select');
      select.value = value;
      select.dispatchEvent(new CustomEvent('change', { bubbles: true }));
    },
    hint: (at) => rows()[at].querySelector('tf-input').getAttribute('hint'),
    press: (el) => el.click(),
    add: () => part.querySelector('tf-button[label="Dodaj pole"]').click(),
    save: async () => { win.querySelector('[data-act="submit"]').click(); await settle(); },
  };
}

test('an author lists the fields and the flow becomes an application', async () => {
  const form = await open();
  form.flip();
  await form.save();
  assert.equal(form.sent.length, 0, 'a field has a name');
  form.name(0, 'Wiek pacjenta');
  assert.equal(form.hint(0), 'W blokach: payload.wiek_pacjenta');
  form.kind(0, 'Number');
  form.rows()[0].querySelector('tf-checkbox').checked = true;
  form.add();
  form.name(1, 'Płeć');
  form.kind(1, 'Choice');
  await form.save();
  assert.equal(form.sent.length, 0);
  assert.match(form.rows()[1].textContent, /co najmniej jedną odpowiedź/);
  form.rows()[1].querySelector('tf-tag-input').tags = ['K', 'M'];
  form.press(form.rows()[1].querySelector('tf-button[icon="arrow-up"]'));
  await form.save();
  assert.deepEqual(form.sent, [{ fields: [
    { id: 'plec', name: 'Płeć', kind: 'Choice', options: ['K', 'M'] },
    { id: 'wiek_pacjenta', name: 'Wiek pacjenta', kind: 'Number', required: true },
  ] }]);
});

test('a saved field keeps what the blocks read it by', async () => {
  const form = await open({ fields: [{ id: 'wiek', name: 'Wiek', kind: 'Number' }] });
  form.name(0, 'Wiek w latach');
  form.add();
  form.name(1, 'Wiek');
  assert.deepEqual([form.hint(0), form.hint(1)], ['W blokach: payload.wiek', 'W blokach: payload.wiek_2']);
  await form.save();
  assert.deepEqual(form.sent[0].fields.map((field) => [field.id, field.name]), [['wiek', 'Wiek w latach'], ['wiek_2', 'Wiek']]);
});

test('switched off, the flow is no application', async () => {
  const form = await open({ fields: [{ id: 'wiek', name: 'Wiek', kind: 'Number' }] });
  form.flip();
  await form.save();
  assert.deepEqual(form.sent, [undefined]);
});

test('a name becomes something a block can read', () => {
  for (const [name, id] of [['Ciśnienie (mmHg)', 'cisnienie_mmhg'], ['2. próba', '_2_proba'], ['In', 'in_'], ['日本', 'field'], ['Łódź', 'lodz']]) {
    assert.equal(fieldId(name), id);
  }
});
