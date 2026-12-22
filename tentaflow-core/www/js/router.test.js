// =============================================================================
// File: router.test.js
// Description: The router's leave guard. `unmount` is TOLD, not asked, so a
// screen holding work that exists nowhere else - the TentaQuant notebook keeps
// its cells in the open view until a save lands - needs one place to refuse a
// navigation. `canUnmount` is that place, and these cases pin what a refusal
// does: no teardown, no mount, and an address bar that still names the screen
// the user is actually on.
// =============================================================================

// The shared bootstrap brings the happy-dom window AND the `/js/` resolver
// hook, without which router.js cannot import its absolute-path utils.
import './modules/tentaquant/_test-setup.js';
import { window } from './sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { Router } = await import('./router.js');

/// A screen that records its lifecycle, so a refused navigation can be shown to
/// have touched nothing rather than merely to have returned false.
function register(id, over = {}) {
  const screen = {
    calls: [],
    async render() { screen.calls.push('render'); return `<div data-screen="${id}"></div>`; },
    async mount() { screen.calls.push('mount'); },
    async unmount() { screen.calls.push('unmount'); },
    ...over,
  };
  Router.register(id, screen);
  return screen;
}

const asked = [];
let release = false;
const guarded = register('guarded', {
  canUnmount(next) {
    asked.push(next);
    return Promise.resolve(release);
  },
});
const plain = register('plain');
const other = register('other');

window.document.body.innerHTML = '<div id="main"></div>';

test('a screen that refuses to be left keeps the view it holds', async () => {
  assert.equal(await Router.navigate('guarded'), true);
  guarded.calls.length = 0;
  other.calls.length = 0;

  const open = window.document.createElement('tf-window');
  window.document.body.append(open);

  release = false;
  assert.equal(await Router.navigate('other'), false, 'the navigation did not happen');
  assert.equal(open.isConnected, true, 'a window of the view stays with it');
  assert.deepEqual(asked, ['other'], 'and the screen was told where the user was heading');
  assert.deepEqual(guarded.calls, [], 'nothing was torn down');
  assert.deepEqual(other.calls, [], 'and nothing was mounted over it');
  assert.equal(Router.current(), 'guarded');
  assert.equal(window.location.hash, '#/guarded', 'the address bar still names the mounted screen');

  release = true;
  assert.equal(await Router.navigate('other'), true);
  assert.equal(open.isConnected, false, 'and goes once the view is left');
  await Router.navigate('guarded');
});

test('a guard that throws does not strand the router on the old screen', async () => {
  // The previous test leaves `guarded` refusing to be left; release it first.
  release = true;
  register('angry', { canUnmount() { throw new Error('nope'); } });
  await Router.navigate('angry');
  assert.equal(Router.current(), 'angry');
  // A guard is a question about unsaved work; a broken one must not become a
  // screen the user can never leave.
  assert.equal(await Router.navigate('plain'), true);
  assert.equal(Router.current(), 'plain');
});

test('the menu names the section on screen, or none when it cannot be told', () => {
  const lit = (sidebar, id, params = null) => {
    window.document.body.innerHTML = `<aside class="sidebar">${sidebar.map(([view, instance]) =>
      `<div class="nav-item${view === 'data-protection' ? ' active' : ''}" data-view="${view}"${instance ? ` data-instance="${instance}"` : ''}></div>`).join('')}</aside>`;
    Router.highlightNav(id, params);
    return [...window.document.querySelectorAll('.nav-item.active')].map((el) => el.dataset.instance ?? el.dataset.view);
  };
  const one = [['data-protection'], ['flows'], ['ml-studio', 'ml']];
  const two = [['data-protection'], ['ml-studio', 'a'], ['ml-studio', 'b']];
  assert.deepEqual(lit(one, 'ml-studio', { projectId: 'p' }), ['ml'], 'a link without the instance finds the only one');
  assert.deepEqual(lit(two, 'ml-studio', { projectId: 'p' }), [], 'and does not guess between two');
  assert.deepEqual(lit(two, 'ml-studio', { instance: 'b' }), ['b']);
  assert.deepEqual(lit(one, 'projekty', { projectId: 'p' }), [], 'the section left behind is not lit');
  assert.deepEqual(lit(one, 'data-protection', { tab: 'policy' }), ['data-protection']);
  assert.deepEqual(lit(one, 'flow-builder', { id: 'f' }), ['flows']);
});
