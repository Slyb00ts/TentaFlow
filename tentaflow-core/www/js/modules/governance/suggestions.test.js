// ============ File: suggestions.test.js - What was found for one search must not be offered for another. ============

import '../../sdk-runtime/_dom-test-harness.js';
import { test, mock } from 'node:test';
import assert from 'node:assert/strict';

const { lookup, suggestions } = await import('./widgets.js');
await import('/js/components/tf-combobox.js');

test('a lookup drops answers to a former search and offers everything again once something is picked', async () => {
  mock.timers.enable({ apis: ['setTimeout'] });
  document.body.innerHTML = lookup('ownerId');
  const box = document.querySelector('tf-combobox');
  const input = box.querySelector('input');
  const people = ['Administrator', 'Anna', 'Jan'];
  const answers = {};
  const picked = [];
  suggestions(document.body, 'ownerId', (query) => new Promise((resolve) => {
    answers[query] = async () => {
      resolve(people.filter((name) => name.toLowerCase().includes(query)).map((name) => ({ value: name, label: name })));
      await new Promise(setImmediate);
    };
  }), (value) => picked.push(value));
  const offered = () => [...box.querySelectorAll('.tf-combobox-option:not([hidden])')].map((el) => el.textContent);
  const type = (text) => {
    input.value = text;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    mock.timers.tick(200);
  };

  await answers['']();
  input.focus();
  type('jan');
  await answers.jan();
  assert.deepEqual(offered(), ['Jan']);

  type('');
  assert.deepEqual(offered(), []);
  type('ann');
  await answers['']();
  assert.deepEqual(offered(), []);
  await answers.ann();
  assert.deepEqual(offered(), ['Anna']);

  delete answers[''];
  box.querySelector('.tf-combobox-option').dispatchEvent(new Event('mousedown', { bubbles: true }));
  assert.deepEqual(picked, ['Anna']);
  assert.deepEqual(offered(), []);
  await answers['']();
  assert.deepEqual(offered(), people);
  mock.timers.reset();
});
