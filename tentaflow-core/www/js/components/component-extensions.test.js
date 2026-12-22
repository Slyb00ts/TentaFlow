// =============================================================================
// File: components/component-extensions.test.js
// Description: Tests for the additive extensions the feature modules needed
// from shared components - tf-tree node badges, the tf-tab dirty dot, the
// tf-chip mono variant, the tf-badge "hot" tone, tf-column hide-below, the
// three tf-agent-activity gaps (level attribute, child_spawned parenting,
// cards=off) and tf-select.setOptions replacing BOTH option lists.
//
// Every block also asserts the PRE-EXISTING behaviour of the same code path, so
// a regression in one of the several dozen modules using these components shows
// up here rather than in a browser.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const WWW_ROOT = join(here, '..', '..');

// tf-agent-activity imports its siblings by absolute `/js/...` browser paths.
const { register } = await import('node:module');
const { pathToFileURL } = await import('node:url');
register(
  `data:text/javascript,${encodeURIComponent(`
    const ROOT = ${JSON.stringify(pathToFileURL(`${WWW_ROOT}/`).href)};
    export async function resolve(spec, ctx, next) {
      if (spec.startsWith('/js/')) return { url: new URL('.' + spec, ROOT).href, shortCircuit: true };
      return next(spec, ctx);
    }
  `)}`,
  import.meta.url,
);
// Environment gaps the shared happy-dom harness does not export. tf-tabs feature
// -detects via `'ResizeObserver' in window` and then constructs it off the global
// scope, and shared-styles.js probes `Document.prototype`.
const { window, topLayer } = await import('../sdk-runtime/_dom-test-harness.js');
if (typeof globalThis.ResizeObserver !== 'function') {
  globalThis.ResizeObserver = window.ResizeObserver
    || class { observe() {} unobserve() {} disconnect() {} };
}
if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;
// tf-table adopts /css/controls.css on build; there is no server under Node, so
// the fetch is answered with an empty sheet - the adopt path then completes
// instead of leaving a rejected promise behind every table test.
globalThis.fetch = () => Promise.resolve({ ok: true, text: () => Promise.resolve('') });
process.on('unhandledRejection', () => {});

const { TfTabs, TfTab } = await import('./tf-tabs.js');
const { TfChip } = await import('./tf-chip.js');
const { TfSearchbox } = await import('./tf-searchbox.js');
const { TfTable, TfColumn } = await import('./tf-table.js');
const { TfAgentActivity } = await import('./tf-agent-activity.js');

// An activity widget left connected with a run in flight keeps its clock
// ticking, and that interval would keep the test process alive forever.
afterEach(() => {
  for (const el of [...document.body.children]) {
    if (el instanceof TfAgentActivity) el.remove();
  }
});
// The light-DOM adoption in tf-select/tf-button runs off MutationObserver, which
// happy-dom implements on the window but does not export as a bare global.
if (typeof globalThis.MutationObserver !== 'function' && window.MutationObserver) {
  globalThis.MutationObserver = window.MutationObserver;
}

function mount(el, attrs = {}) {
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  document.body.appendChild(el);
  return el;
}

// ---------------------------------------------------------------------------
// 1. tf-tree - node.badge
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 2. tf-tab - dirty dot
// ---------------------------------------------------------------------------

function tabs(spec) {
  const host = new TfTabs();
  for (const s of spec) {
    const tab = new TfTab();
    tab.id = s.id;
    tab.textContent = s.label;
    if (s.dirty) tab.setAttribute('dirty', '');
    if (s.count) tab.setAttribute('count', s.count);
    host.appendChild(tab);
  }
  return mount(host);
}

// ---------------------------------------------------------------------------
// 3. tf-chip - mono + leading icon
// ---------------------------------------------------------------------------

test('tf-chip: an unsafe icon name is rejected (no markup injection)', () => {
  const chip = new TfChip();
  chip.textContent = 'x';
  mount(chip, { icon: '"><script>x</script>' });
  assert.equal(chip.querySelector('svg'), null);
});

// ---------------------------------------------------------------------------
// 4. tf-badge - hot tone
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 5. tf-column - hide-below
// ---------------------------------------------------------------------------

function table(columns, rows, attrs = {}) {
  const t = new TfTable();
  for (const c of columns) {
    const col = new TfColumn();
    for (const [k, v] of Object.entries(c)) col.setAttribute(k, v);
    t.appendChild(col);
  }
  mount(t, attrs);
  t.rows = rows;
  return t;
}

// ---------------------------------------------------------------------------
// tf-table - the actions cell is not rebuilt on every render
// ---------------------------------------------------------------------------
//
// `_updateRowCells` recycles the <tr> but called `_writeActionsCell`
// unconditionally, and that did `td.replaceChildren(el)` with a freshly built
// element every time. On a polled screen every action button in every row was
// therefore destroyed and recreated on a poll that moved nothing - a click
// target vanishing out from under the cursor mid-gesture.
//
// A guard on object identity cannot fix it: each poll builds brand-new row
// objects from fresh API data, so `row === lastRow` is never true.
// `rowActionsKey` let the host declare a signature instead - but that is an
// opt-in PROMISE: the caller lists the fields its markup and handlers read, and
// one left off the list silently leaves a kept element working on stale data.
// Measured: 42 rowActions call sites, exactly one of which supplied a key.
//
// So the staleness is made impossible rather than guarded. The builder receives
// a third argument, `currentRow()`, resolving the row in THIS slot at CALL
// time; handlers read through it instead of closing over the row they were
// built from. A rebuild producing identical markup can then be discarded - an
// element whose handlers resolve the current row is already correct for
// whatever row now sits there. `rowActionsKey` survives as an optional fast
// path that skips the build itself.
//
// Elements are compared by `===` and the result asserted as a BOOLEAN - see the
// note on `absent` in modules/tentanas.test.js for why a failing element
// comparison must never reach assert's differ.

// ---------------------------------------------------------------------------
// 6. tf-agent-activity
// ---------------------------------------------------------------------------

function activity(attrs = {}) {
  return mount(new TfAgentActivity(), attrs);
}

// ---------------------------------------------------------------------------
// 7. tf-select / tf-button - light DOM written AFTER the upgrade
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 8. Icon sprite
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 8. tf-filter-chips - the scroll signal
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 9. tf-menu - the compact panel for a row-anchored menu
// ---------------------------------------------------------------------------

// Regression: an inline (trigger-less) menu was closed by any pointerdown
// outside it, which left its panel inert and hidden with nothing to reopen it.
test('tf-menu: an inline menu stays open on an outside click and after a pick', async () => {
  await import('./tf-menu.js');
  const menu = document.createElement('tf-menu');
  menu.setAttribute('open', '');
  menu.classList.add('tf-menu--inline');
  mount(menu);
  const actions = [];
  menu.addEventListener('action', (e) => actions.push(e.detail.action));
  const box = menu.shadowRoot.querySelector('.tf-menu');
  assert.equal(box.hasAttribute('data-inline'), true);
  document.body.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, composed: true }));
  menu.dispatchEvent(new CustomEvent('tf-menu-select', { detail: { action: 'a' } }));
  assert.deepEqual(actions, ['a']);
  assert.equal(menu.hasAttribute('open'), true);
  assert.equal(box.inert, false);
  assert.equal(box.hidden, false);
  // A floating menu still closes on an outside click.
  const floating = mount(document.createElement('tf-menu'), { open: '' });
  document.body.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, composed: true }));
  assert.equal(floating.hasAttribute('open'), false);
  menu.remove();
  floating.remove();
});

// Regression: setting the heading of a closed menu before opening it fired
// `close`, whose listener in the table handles dropped the cell the menu was
// being opened for, so every item of that menu did nothing.
test('tf-menu: only an open menu reports close, and a pick reaches its listener before it', async () => {
  await import('./tf-menu.js');
  const menu = mount(document.createElement('tf-menu'));
  const seen = [];
  menu.addEventListener('close', () => seen.push('close'));
  menu.addEventListener('action', () => seen.push('action'));
  menu.setAttribute('heading', 'Column');
  menu.setAttribute('open', '');
  menu.dispatchEvent(new CustomEvent('tf-menu-select', { detail: { action: 'col-delete' } }));
  assert.deepEqual(seen, ['action', 'close']);
  assert.equal(menu.hasAttribute('open'), false);
  menu.remove();
});

// Regression: a folder row's menu in the Notes tree opened under the editor pane
// beside the tree, and its items' clicks landed in the editor. An anchored panel
// is drawn in the top layer while it shows and leaves it once the fade ends.
test('tf-menu: an anchored panel is in the top layer while it shows', async () => {
  await import('./tf-menu.js');
  const anchor = mount(document.createElement('div'));
  const menu = mount(document.createElement('tf-menu'));
  menu.anchor = anchor;
  const box = menu.shadowRoot.querySelector('.tf-menu');
  menu.open();
  assert.equal(topLayer.has(box), true);
  menu.close();
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(topLayer.has(box), false);
  assert.equal(box.hasAttribute('popover'), false);
  // A browser hides a removed popover; an open menu moved elsewhere must show
  // in the top layer again where it lands.
  menu.open();
  menu.remove();
  topLayer.delete(box);
  document.body.appendChild(menu);
  assert.equal(topLayer.has(box), true);
  menu.remove();
  anchor.remove();
});

// ---------------------------------------------------------------------------
// 10. tf-window - the close control sits top-right
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 11. tf-slider - aria-label reaches the input a screen reader focuses
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 12. tf-window - the opt-in bottom sheet on phones
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 13. tf-select - setOptions replaces the light-DOM options too
// ---------------------------------------------------------------------------

test('tf-searchbox cancels an obsolete query and waits for IME commit', async () => {
  const box = new TfSearchbox();
  box.setAttribute('debounce', '0');
  document.body.appendChild(box);
  const input = box.querySelector('input');
  const sent = [];
  box.addEventListener('search', (event) => sent.push(event.detail.value));
  const tick = () => new Promise(resolve => setTimeout(resolve, 0));
  input.value = 'old';
  input.dispatchEvent(new Event('input'));
  box.value = 'new';
  await tick();
  assert.equal(input.value, 'new');
  input.dispatchEvent(new Event('compositionstart'));
  input.value = 'とう';
  input.dispatchEvent(new Event('input'));
  input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter' }));
  await tick();
  assert.deepEqual(sent, []);
  input.value = '東京';
  input.dispatchEvent(new Event('compositionend'));
  await tick();
  assert.deepEqual(sent, ['東京']);
});

test('tf-searchbox submit: only Enter sends, once and the whole text, never a pause, an IME commit, a blur or a cleared box', async () => {
  const box = new TfSearchbox();
  box.setAttribute('submit', '');
  box.setAttribute('debounce', '0');
  document.body.appendChild(box);
  const input = box.querySelector('input');
  const sent = [];
  box.addEventListener('search', (event) => sent.push(event.detail.value));
  const tick = () => new Promise(resolve => setTimeout(resolve, 0));
  const type = (text) => { input.value = text; input.dispatchEvent(new Event('input', { bubbles: true })); };
  const press = (key, more = {}) => input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, ...more }));
  type('Tereza');
  input.dispatchEvent(new Event('compositionstart'));
  type('Tereza Nová');
  press('Enter');
  input.dispatchEvent(new Event('compositionend'));
  press('Enter', { keyCode: 229 });
  input.dispatchEvent(new Event('change', { bubbles: true }));
  input.dispatchEvent(new Event('blur'));
  await tick();
  assert.deepEqual(sent, []);
  type('Tereza Nováková');
  press('Enter');
  press('Enter', { repeat: true });
  await tick();
  assert.deepEqual(sent, ['Tereza Nováková']);
  press('Escape');
  await tick();
  assert.deepEqual([sent.length, input.value, box.value], [1, '', '']);
  type('again');
  box.querySelector('.tf-searchbox-clear').click();
  await tick();
  assert.deepEqual([sent.length, input.value], [1, '']);
});

// Regression: with text in the box the field was read as "Clear", the name of the button beside it.
test('tf-searchbox names its field after its owner or the placeholder, also when they change', () => {
  const box = new TfSearchbox();
  box.setAttribute('placeholder', 'Describe what you need');
  document.body.appendChild(box);
  box.value = 'Tereza';
  const name = () => box.querySelector('input').getAttribute('aria-label');
  assert.equal(name(), 'Describe what you need');
  box.setAttribute('placeholder', 'Opisz, czego szukasz');
  assert.equal(name(), 'Opisz, czego szukasz');
  box.setAttribute('aria-label', 'Wiedza');
  assert.equal(name(), 'Wiedza');
  assert.equal(box.value, 'Tereza');
});

test('tf-combobox keep-typed: Enter commits the typed text, not the first suggestion, until an arrow picks one', async () => {
  await import('./tf-combobox.js');
  const enter = (attributes, keys, text) => {
    document.body.innerHTML = `<tf-combobox ${attributes} value="orders"></tf-combobox>`;
    const box = document.querySelector('tf-combobox');
    box.options = [{ value: 'orders', label: 'orders' }, { value: 'orders-eu', label: 'orders-eu' }];
    const input = box.querySelector('input');
    const sent = [];
    box.addEventListener('change', (event) => { if (event.detail) sent.push(event.detail.value); });
    input.focus();
    input.value = text;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    for (const key of [...keys, 'Enter']) input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true }));
    return sent;
  };
  assert.deepEqual(enter('free-input keep-typed', [], 'orders-e'), ['orders-e']);
  assert.deepEqual(enter('free-input keep-typed', ['ArrowDown'], 'orders-e'), ['orders-eu']);
  assert.deepEqual(enter('free-input', [], 'orders-e'), ['orders-eu']);
});

test('tf-combobox choice: opening a held choice offers every option and only a pick or typing changes it', async () => {
  await import('./tf-combobox.js');
  document.body.innerHTML = '<tf-combobox choice value="Administrator"></tf-combobox>';
  const box = document.querySelector('tf-combobox');
  const input = box.querySelector('input');
  box.options = [{ value: '1', label: 'Administrator' }, { value: '2', label: 'Anna' }, { value: '3', label: 'Jan', disabled: true }, { value: '4', label: 'Joanna' }];
  const sent = [];
  for (const type of ['input', 'change']) box.addEventListener(type, (event) => sent.push([type, event.detail.query ?? event.detail.value]));
  const offered = () => [...box.querySelectorAll('.tf-combobox-option:not([hidden]) .tf-combobox-option-label')].map((el) => el.textContent);
  const press = (key) => input.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true }));
  const type = (text) => { input.value = text; input.dispatchEvent(new Event('input', { bubbles: true })); };

  input.focus();
  assert.deepEqual(offered(), ['Administrator', 'Anna', 'Jan', 'Joanna']);
  assert.equal(box.querySelector('[aria-selected="true"]').textContent, 'Administrator');
  press('Enter');
  assert.equal(box.querySelector('.tf-combobox-popover').hidden, true);
  press('ArrowDown');
  press('Escape');
  assert.deepEqual([box.value, sent], ['Administrator', []]);

  press('ArrowDown');
  press('ArrowDown');
  press('Enter');
  assert.deepEqual(sent.splice(0), [['change', '2']]);

  // A name typed by hand stands for nobody yet, even the one held a moment ago.
  type('ann');
  assert.deepEqual(offered(), ['Anna', 'Joanna']);
  type('Anna');
  box.options = [...box.options];
  assert.deepEqual(offered(), ['Anna', 'Joanna']);
  press('Enter');
  assert.deepEqual(sent.at(-1), ['change', '2']);
});

test('tf-combobox: the open list ends within sight, on the side with more room, and is left alone where a page lays it out itself', async () => {
  await import('./tf-combobox.js');
  const screenHeight = window.innerHeight;
  // The screen, the scroller under a fixed bar, and the field in it: [top, bottom].
  const open = (screen, scroller, field, position = 'absolute') => {
    document.body.innerHTML = `<style>.tf-combobox-popover { max-height: 260px; position: ${position}; }</style>
      <div data-scroller style="overflow-y: auto"><tf-combobox choice></tf-combobox></div>`;
    window.innerHeight = screen;
    const stand = (el, [top, bottom]) => {
      el.getBoundingClientRect = () => ({ top, bottom });
      Object.defineProperty(el, 'clientHeight', { value: bottom - top });
    };
    const [box, input, list] = ['tf-combobox', 'input', '.tf-combobox-popover'].map((name) => document.querySelector(name));
    stand(document.querySelector('[data-scroller]'), scroller);
    stand(input, field);
    Object.defineProperty(list, 'scrollHeight', { value: 600 });
    box.options = [{ value: '1', label: 'Anna' }];
    input.focus();
    return [list.style.top === 'auto' ? 'above' : 'below', list.style.maxHeight];
  };
  try {
    assert.deepEqual(open(320, [52, 320], [180, 216]), ['above', '116px']);
    assert.deepEqual(open(556, [52, 556], [243, 297]), ['below', '247px']);
    assert.deepEqual(open(900, [0, 900], [300, 336]), ['below', '260px']);
    assert.deepEqual(open(320, [52, 320], [180, 216], 'static'), ['below', '']);
  } finally {
    window.innerHeight = screenHeight;
  }
});

test('tf-table: an arrow brings a whole column beside the pinned one, wherever the table stands, and keeps the focus until it is left', async () => {
  // Sizes as a browser gives them on a 320 px phone, with the fractions it rounds away in offsetLeft.
  const widths = [132.2, 87.6, 88.4, 108.7, 88.1];
  const inset = 31;
  const table = document.createElement('tf-table');
  table.setAttribute('scroll-arrows', '');
  table.innerHTML = widths.map((width, i) => `<tf-column key="c${i}" label="${width}"${i ? '' : ' sticky'}></tf-column>`).join('');
  mount(table);
  const wrap = table.shadowRoot.querySelector('.tf-table-wrap');
  wrap.getBoundingClientRect = () => ({ left: inset });
  Object.defineProperties(wrap, { clientWidth: { value: 258 }, scrollWidth: { value: 505 } });
  wrap.scrollTo = ({ left }) => {
    wrap.scrollLeft = left;
    for (const type of ['scroll', 'scrollend']) wrap.dispatchEvent(new Event(type));
  };
  [...table.shadowRoot.querySelectorAll('thead th')].forEach((th, i) => {
    const before = widths.slice(0, i).reduce((sum, width) => sum + width, 0);
    Object.defineProperties(th, { offsetWidth: { value: Math.round(widths[i]) }, offsetLeft: { value: Math.round(inset + before) } });
    th.getBoundingClientRect = () => {
      const left = inset + before - (i ? wrap.scrollLeft : 0);
      return { left, right: left + widths[i] };
    };
  });
  wrap.dispatchEvent(new Event('scroll'));
  const [back, on] = table.shadowRoot.querySelectorAll('.tf-table__arrows tf-button');
  const press = (arrow) => {
    arrow.querySelector('button').click();
    return wrap.scrollLeft;
  };
  assert.deepEqual([back.hasAttribute('disabled'), on.hasAttribute('disabled')], [true, false]);
  on.querySelector('button').focus();
  assert.deepEqual([press(on), press(on), press(on), press(on)], [87, 176, 247, 247]);
  const spent = on.querySelector('button');
  assert.deepEqual([on.hasAttribute('disabled'), spent.getAttribute('aria-disabled'), table.shadowRoot.activeElement === spent], [false, 'true', true]);
  back.querySelector('button').focus();
  assert.deepEqual([on.hasAttribute('disabled'), spent.hasAttribute('aria-disabled')], [true, false]);
  assert.deepEqual([press(back), press(back), press(back)], [176, 87, 0]);
  table.remove();
});
