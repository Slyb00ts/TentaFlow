// ===== File: lib/start-over.test.js - the page of an ended session: emptied at once, replaced once the node answers =====

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.ResizeObserver ??= class { observe() {} disconnect() {} };
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { Router } = await import('/js/router.js');
let tell;
ApiBinary.onLifecycle = (cb) => { tell = cb; };

let pages = 0;
/** A page with a view, a window over it and the connection bar; its address names what was looked at. */
async function endPage({ viewed, ...options }) {
  document.body.innerHTML = '<div id="app-root"><main id="main">secret</main></div><tf-window>secret</tf-window><div class="conn-bar">offline</div>';
  if (viewed) {
    Router.register('files', { show() {} });
    await Router.navigate('files', { key: 'secret.txt' });
  } else {
    window.history.replaceState(null, '', '/?pair=x#/files?key=mine.txt');
  }
  const { startOver } = await import(`./start-over.js?page=${pages += 1}`);
  let reloads = 0;
  startOver({ ...options, reload: () => { reloads += 1; } });
  startOver({ ...options, reload: () => { reloads += 1; } });
  return { reloads: () => reloads, address: window.location.href.slice(window.location.origin.length) };
}

test('nothing of the session is left, and the page is replaced only when the node answers', async () => {
  // The first page has shown no view yet: its address is a link somebody opened, and it stays for the login.
  assert.equal((await endPage({ viewed: false })).address, '/?pair=x#/files?key=mine.txt');
  const page = await endPage({ viewed: true });
  assert.equal(document.body.textContent, 'offline');
  assert.equal(page.address, '/', 'the next person is not led to the last view');
  await assert.rejects(ApiBinary.one('anything'), { code: 'SessionEnded' });
  tell({ type: 'reconnect-scheduled' });
  assert.equal(page.reloads(), 0);
  tell({ type: 'open' });
  assert.equal(page.reloads(), 1);
  assert.match((await endPage({ viewed: true, keepAddress: true })).address, /#\/files\?key=secret\.txt$/, 'a session that ran out brings the person back');
});
