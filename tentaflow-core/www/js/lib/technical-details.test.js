// ===== File: lib/technical-details.test.js - the text of the server under the sentence a toast or an alert tells =====

import '../modules/tentabus/_test-setup.js';
import test from 'node:test';
import assert from 'node:assert/strict';

const { worded } = await import('/js/protocol/server-words.js');
const { toast, dismissToast } = await import('/js/utils.js');
await import('/js/components/tf-alert.js');

const failed = () => worded(Object.assign(new Error('protocol error Internal: <b>disk</b> on fire'), { code: 'Internal' })).message;

test('a toast and an alert keep the text of the server behind a general sentence', () => {
  const message = `Nie zapisano. ${failed()}`;
  toast(message, 'error');
  const shown = document.querySelector('.toast');
  assert.equal(shown.querySelector('summary').textContent, 'Szczegóły techniczne');
  assert.equal(shown.querySelector('.technical-details__text').textContent, '<b>disk</b> on fire');
  dismissToast(message, 'error');

  const alert = document.createElement('tf-alert');
  alert.setAttribute('message', failed());
  document.body.appendChild(alert);
  assert.equal(alert.querySelector('.technical-details__text').textContent, '<b>disk</b> on fire');
  alert.setAttribute('message', 'Zapisano.');
  assert.equal(alert.querySelector('details'), null);
});

test('a toast stays as long as its details are open', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const message = failed();
  toast(message, 'error');
  const fold = document.querySelector('.toast details');
  t.mock.timers.tick(9_000);
  fold.open = true;
  t.mock.timers.tick(30_000);
  assert.ok(document.querySelector('.toast'));
  fold.open = false;
  t.mock.timers.tick(10_000);
  t.mock.timers.tick(200);
  assert.equal(document.querySelector('.toast'), null);
});
