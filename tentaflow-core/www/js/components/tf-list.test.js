// =============================================================================
// File: components/tf-list.test.js
// Description: <tf-list> items mode and rowSource mode: keyed row reuse,
// releaseRow, the virtual window (row budget, positions, scroll batched per
// frame, a list without a bounded height windowed by the viewport),
// scrollToTop, the item-click detail of each mode, the horizontal tab list
// (roles, ArrowLeft / ArrowRight) and clicks on controls inside a row.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

await import('./tf-list.js');
await import('./tf-button.js');

const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));

function mount() {
  document.body.innerHTML = '';
  const list = document.createElement('tf-list');
  document.body.appendChild(list);
  return list;
}

function source(keys, { rowHeight = null, log = null } = {}) {
  const state = { keys };
  return {
    state,
    get count() { return state.keys.length; },
    keyAt: (i) => state.keys[i],
    rowHeight,
    renderRow: (i, key) => {
      if (log) log.push(`render:${key}`);
      const span = document.createElement('span');
      span.textContent = key;
      return span;
    },
    releaseRow: (_el, key) => { if (log) log.push(`release:${key}`); },
  };
}

test('rowSource keeps a row per key, reorders without re-rendering, releases removed rows', () => {
  const list = mount();
  const log = [];
  const src = source(['a', 'b', 'c'], { log });
  list.rowSource = src;
  const byKey = (k) => list.querySelector(`.tf-list-item[data-key="${k}"]`);
  const b = byKey('b');
  assert.deepEqual(log, ['render:a', 'render:b', 'render:c']);
  log.length = 0;

  src.state.keys = ['c', 'b', 'd'];
  list.refresh();
  assert.deepEqual([...list.querySelectorAll('.tf-list-item')].map((r) => r.dataset.key), ['c', 'b', 'd']);
  assert.equal(byKey('b'), b, 'b kept its element');
  assert.deepEqual(log.sort(), ['release:a', 'render:d']);
  assert.equal(b.getAttribute('aria-posinset'), '2');
  assert.equal(b.getAttribute('aria-setsize'), '3');
  assert.equal(list.hasAttribute('virtual'), false);
});

test('a virtual source keeps at most 120 rows for 10 000 keys and follows the scroll', async () => {
  const list = mount();
  const keys = Array.from({ length: 10000 }, (_, i) => `k${i}`);
  const log = [];
  list.rowSource = source(keys, { rowHeight: 24, log });
  assert.ok(list.hasAttribute('virtual'));
  assert.ok(list.renderedRowCount > 0 && list.renderedRowCount <= 120);
  assert.equal(list.querySelector('.tf-list__spacer').style.height, '240000px');

  const scroller = list.querySelector('.tf-list');
  scroller.scrollTop = 24 * 7000;
  scroller.dispatchEvent(new Event('scroll'));
  scroller.dispatchEvent(new Event('scroll'));
  const beforeFrame = list.renderedRowCount;
  assert.ok(list.querySelector('[data-key="k0"]'), 'nothing moves before the frame');
  await frame();
  assert.ok(list.renderedRowCount <= 120);
  assert.equal(list.querySelector('[data-key="k0"]'), null, 'rows far above are released');
  const row = list.querySelector('[data-key="k7000"]');
  assert.ok(row);
  assert.equal(row.style.transform, `translateY(${24 * 7000}px)`);
  assert.ok(log.includes('release:k0'));
  assert.ok(beforeFrame > 0);
});

test('setting items after a rowSource releases every source row', () => {
  const list = mount();
  const log = [];
  list.rowSource = source(['a', 'b'], { log });
  log.length = 0;
  list.items = [{ id: 'x', title: 'X' }];
  assert.deepEqual(log.sort(), ['release:a', 'release:b']);
  assert.equal(list.querySelectorAll('.tf-list-item').length, 1);
  assert.equal(list.querySelector('.tf-list__spacer'), null);
});

// A list in the `default` app layout has no bounded height: it grows with its
// rows, so its own clientHeight equals its content and the page scrolls.
function unbounded(list, { top = 100 } = {}) {
  const scroller = list.querySelector('.tf-list');
  const state = { top };
  const height = () => list.querySelector('.tf-list__spacer')?.offsetHeight
    || parseFloat(list.querySelector('.tf-list__spacer')?.style.height || '0');
  Object.defineProperty(scroller, 'clientHeight', { configurable: true, get: height });
  Object.defineProperty(scroller, 'scrollHeight', { configurable: true, get: height });
  scroller.getBoundingClientRect = () => ({ top: state.top, bottom: state.top + height(), height: height(), left: 0, right: 0, width: 0 });
  return state;
}

test('a virtual list without a bounded height renders only the rows the viewport shows', async () => {
  const list = mount();
  const keys = Array.from({ length: 10000 }, (_, i) => `k${i}`);
  const src = source(keys, { rowHeight: 24 });
  const page = unbounded(list);
  const realInner = window.innerHeight;
  Object.defineProperty(window, 'innerHeight', { configurable: true, value: 800 });
  try {
    list.rowSource = src;
    assert.ok(list.renderedRowCount > 0 && list.renderedRowCount <= 120, `rendered ${list.renderedRowCount}`);
    assert.ok(list.querySelector('[data-key="k0"]'), 'the top of the list is on screen');

    // The page scrolled the list 5000 rows up.
    page.top = 100 - 24 * 5000;
    document.dispatchEvent(new Event('scroll'));
    await frame();
    assert.ok(list.renderedRowCount <= 120);
    assert.equal(list.querySelector('[data-key="k0"]'), null);
    assert.ok(list.querySelector('[data-key="k5000"]'), 'the rows the page scrolled to');
  } finally {
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: realInner });
  }
});

test('a disconnected list stops listening to page scroll', () => {
  const list = mount();
  list.rowSource = source(['a'], { rowHeight: 24 });
  list.remove();
  let scheduled = 0;
  const realRaf = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = (cb) => { scheduled += 1; return realRaf(cb); };
  try {
    document.dispatchEvent(new Event('scroll'));
    assert.equal(scheduled, 0);
  } finally {
    globalThis.requestAnimationFrame = realRaf;
  }
});

// ----- N3 S5: selection and keyboard -----

function key(el, k) {
  const e = new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
  el.dispatchEvent(e);
  return e;
}

test('arrows move the selection in display order, Enter activates, the ends clamp', () => {
  const list = mount();
  list.rowSource = source(['a', 'b', 'c']);
  list.navigable = true;
  const box = list.querySelector('.tf-list');
  const events = [];
  list.addEventListener('item-select', (e) => events.push(['select', e.detail.key, e.detail.index]));
  list.addEventListener('item-activate', (e) => events.push(['activate', e.detail.key, e.detail.index]));
  assert.equal(key(box, 'Enter').defaultPrevented, false, 'nothing selected: Enter is not ours');
  assert.equal(key(box, 'ArrowDown').defaultPrevented, true);
  key(box, 'ArrowDown');
  key(box, 'ArrowDown');
  key(box, 'ArrowDown');
  key(box, 'ArrowUp');
  key(box, 'Enter');
  key(box, 'Home');
  key(box, 'End');
  assert.deepEqual(events, [
    ['select', 'a', 0], ['select', 'b', 1], ['select', 'c', 2],
    ['select', 'b', 1], ['activate', 'b', 1], ['select', 'a', 0], ['select', 'c', 2],
  ]);
  assert.equal(list.selectedKey, 'c');
  // Keys inside a row's own control are not the list's.
  const inner = list.querySelector('[data-key="a"] span');
  events.length = 0;
  key(inner, 'ArrowDown');
  assert.deepEqual(events, []);
});

test('a virtual list scrolls the selected row into its window and renders it', () => {
  const list = mount();
  const keys = Array.from({ length: 1000 }, (_, i) => `k${i}`);
  list.rowSource = source(keys, { rowHeight: 20 });
  list.navigable = true;
  const box = list.querySelector('.tf-list');
  list.selectedKey = 'k500';
  key(box, 'ArrowDown');
  assert.equal(list.selectedKey, 'k501');
  const row = list.querySelector('[data-key="k501"]');
  assert.ok(row, 'the row exists although it was far below the window');
  assert.equal(box.getAttribute('aria-activedescendant'), row.id);
  assert.ok(list.renderedRowCount <= 120);
});

test('a click selects and focuses a navigable list before item-click', () => {
  const list = mount();
  list.rowSource = source(['a', 'b']);
  list.navigable = true;
  let seen = null;
  list.addEventListener('item-click', () => { seen = list.selectedKey; });
  list.querySelector('[data-key="b"]').click();
  assert.equal(seen, 'b');
  assert.equal(document.activeElement, list.querySelector('.tf-list'));
});

// A row holding a label and its own close control, like a tab.
function tabSource(keys) {
  const src = source(keys);
  src.renderRow = (_i, k) => {
    const wrap = document.createElement('span');
    const label = document.createElement('span');
    label.className = 'label';
    label.textContent = k;
    const close = document.createElement('tf-button');
    close.className = 'close';
    wrap.append(label, close);
    return wrap;
  };
  return src;
}

test('horizontal + navigable: a tablist of tabs moved with ArrowLeft / ArrowRight', () => {
  const list = mount();
  list.orientation = 'horizontal';
  list.rowSource = source(['a', 'b', 'c']);
  list.navigable = true;
  list.selectedKey = 'a';
  const box = list.querySelector('.tf-list');
  assert.equal(list.hasAttribute('horizontal'), true);
  assert.equal(box.getAttribute('role'), 'tablist');
  assert.equal(box.getAttribute('aria-orientation'), 'horizontal');
  const rows = [...list.querySelectorAll('.tf-list-item')];
  assert.deepEqual(rows.map((r) => r.getAttribute('role')), ['tab', 'tab', 'tab']);
  assert.deepEqual(rows.map((r) => r.getAttribute('aria-selected')), ['true', 'false', 'false']);
  const events = [];
  list.addEventListener('item-select', (e) => events.push(['select', e.detail.key]));
  list.addEventListener('item-activate', (e) => events.push(['activate', e.detail.key]));
  assert.equal(key(box, 'ArrowDown').defaultPrevented, false, 'up / down are not a tab bar\'s');
  key(box, 'ArrowRight');
  key(box, 'ArrowRight');
  key(box, 'ArrowRight');
  key(box, 'ArrowLeft');
  key(box, 'End');
  key(box, 'Home');
  key(box, 'Enter');
  assert.deepEqual(events, [
    ['select', 'b'], ['select', 'c'], ['select', 'b'], ['select', 'c'], ['select', 'a'],
    ['activate', 'a'],
  ]);
  assert.equal(box.getAttribute('aria-activedescendant'), rows[0].id);
  // Back to vertical: a listbox of options again.
  list.orientation = 'vertical';
  assert.equal(box.getAttribute('role'), 'listbox');
  assert.equal(box.hasAttribute('aria-orientation'), false);
  assert.equal(rows[0].getAttribute('role'), 'option');
});

test('a tab holds no focusable control; Delete clicks the selected tab\'s close control', () => {
  const list = mount();
  list.orientation = 'horizontal';
  list.rowSource = tabSource(['a', 'b']);
  list.navigable = true;
  list.selectedKey = 'b';
  const box = list.querySelector('.tf-list');
  const close = list.querySelector('[data-key="b"] .close');
  close.replaceWith(close.cloneNode(false));
  list.refresh(new Set(['b']));
  const inner = list.querySelector('[data-key="b"] .close button');
  assert.ok(inner, 'tf-button renders its inner button');
  assert.equal(inner.getAttribute('tabindex'), '-1');
  assert.equal(inner.getAttribute('aria-hidden'), 'true');
  assert.equal(list.querySelector('[data-key="b"]').getAttribute('aria-keyshortcuts'), 'Delete');
  const closed = [];
  for (const k of ['a', 'b']) {
    list.querySelector(`[data-key="${k}"] .close`).addEventListener('click', () => closed.push(k));
  }
  const clicks = [];
  list.addEventListener('item-click', (e) => clicks.push(e.detail.key));
  assert.equal(key(box, 'Delete').defaultPrevented, true);
  assert.deepEqual(closed, ['b']);
  assert.deepEqual(clicks, [], 'closing is not activating');
  // Disabled close control: Delete does nothing.
  list.querySelector('[data-key="a"] .close').setAttribute('disabled', '');
  list.selectedKey = 'a';
  assert.equal(key(box, 'Delete').defaultPrevented, false);
  assert.deepEqual(closed, ['b']);
  // Back to a vertical list: the control is reachable again.
  list.orientation = 'vertical';
  assert.equal(inner.hasAttribute('tabindex'), false);
  assert.equal(inner.hasAttribute('aria-hidden'), false);
  assert.equal(key(box, 'Delete').defaultPrevented, false);
});

test('a click on a control inside a row is that control\'s: no item-click, no selection', () => {
  const list = mount();
  list.orientation = 'horizontal';
  list.rowSource = tabSource(['a', 'b']);
  list.navigable = true;
  list.selectedKey = 'a';
  const clicks = [];
  list.addEventListener('item-click', (e) => clicks.push(e.detail.key));
  list.querySelector('[data-key="b"] .close').click();
  assert.deepEqual(clicks, []);
  assert.equal(list.selectedKey, 'a');
  list.querySelector('[data-key="b"] .label').click();
  assert.deepEqual(clicks, ['b']);
  assert.equal(list.selectedKey, 'b');
  // Items mode follows the same rule.
  const plain = mount();
  plain.items = [{ id: '1', title: 'A' }];
  const control = document.createElement('button');
  plain.querySelector('.tf-list-item').appendChild(control);
  let fired = false;
  plain.addEventListener('item-click', () => { fired = true; });
  control.focus();
  const text = plain.querySelector('.tf-list-item-title').firstChild;
  plain.items = [{ id: '1', title: 'B', sub: 'Details', chip: 'New', icon: 'info' }];
  assert.ok(document.activeElement === control, 'the focused control was detached');
  assert.equal(text.data, 'B');
  plain.items = [{ id: '1', title: 'C' }];
  assert.equal(plain.querySelector('.tf-list-item').textContent, 'C');
  assert.ok(document.activeElement === control, 'the focused control was detached');
  control.click();
  assert.equal(fired, false);
});
