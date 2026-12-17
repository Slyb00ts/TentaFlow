// =============================================================================
// File: lib/palette-registry.test.js
// Description: The command palette's providers: matching on text folded with
// the real protocol-wasm table ("lodz" finds "Łódź"), ranking and the top-k
// cut, the registry's scope semantics, async sections (debounce, abort,
// latest wins, loading and error states), the S8 panel adapter
// (PanelShell.palette) and the local budget of < 30 ms p95 for 10k items.
// =============================================================================

import { I18n } from './actions/_test-setup.js';
import { test, beforeEach } from 'node:test';
import assert from 'node:assert/strict';

const { codecReady } = await import('/js/protocol/codec.js');
const { installFoldTable, foldTableInstalled } = await import('/js/sdk-runtime/collection-query.js');
const wasm = await codecReady;
if (!foldTableInstalled()) installFoldTable(wasm.foldTable());

const {
  registerPaletteProvider,
  unregisterPaletteProvider,
  clearPaletteScope,
  paletteProviders,
  prepareQuery,
  rankLocal,
  PaletteSearch,
  panelPaletteProviders,
  registerPanelPalette,
  MAX_BACKEND_QUERY_CHARS,
  MAX_RESULTS,
} = await import('./palette-registry.js');

function resetRegistry() {
  for (const entry of paletteProviders()) clearPaletteScope(entry.scope);
}

beforeEach(resetRegistry);

function localEntry(items, extra = {}) {
  const off = registerPaletteProvider('t', { id: 'p', label: 'P', items: () => items, run: () => {}, ...extra });
  const entry = paletteProviders().find((e) => e.id === 'p');
  off();
  return entry;
}

const titles = (results) => results.map((r) => r.title);

// Manual timers: the debounce runs only when the test says so.
function manualTimers() {
  const pending = new Map();
  let seq = 0;
  return {
    setTimer: (fn) => {
      seq += 1;
      pending.set(seq, fn);
      return seq;
    },
    clearTimer: (id) => pending.delete(id),
    flush() {
      const fns = [...pending.values()];
      pending.clear();
      for (const fn of fns) fn();
    },
    get size() {
      return pending.size;
    },
  };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

// ----- folding and ranking -----

test('diacritics fold with the protocol-wasm table, including ł', () => {
  const entry = localEntry([
    { id: '1', title: 'Łódź - oddział' },
    { id: '2', title: 'Żółw w ogrodzie' },
    { id: '3', title: 'Kraków' },
  ]);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('lodz'))), ['Łódź - oddział']);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('LODZ'))), ['Łódź - oddział']);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('zolw'))), ['Żółw w ogrodzie']);
  // Folding goes both ways: a typed diacritic still finds the plain spelling.
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('krakow'))), ['Kraków']);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('Kraków'))), ['Kraków']);
});

test('every typed word must match, in the title or the subtitle', () => {
  const entry = localEntry([
    { id: '1', title: 'Usługi', subtitle: 'Zarządzanie' },
    { id: '2', title: 'Użytkownicy', subtitle: 'Zarządzanie' },
    { id: '3', title: 'Usługi chmurowe', subtitle: 'Aplikacje' },
  ]);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('uslugi zarzadz'))), ['Usługi']);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('  uslugi   aplik '))), ['Usługi chmurowe']);
  assert.deepEqual(titles(rankLocal(entry, prepareQuery('uslugi brak'))), []);
});

test('ranking: exact, prefix, word start, inside a word, subtitle only', () => {
  const entry = localEntry([
    { id: 'sub', title: 'Zupełnie inne', subtitle: 'mesh' },
    { id: 'inside', title: 'Homeshop' },
    { id: 'word', title: 'Węzły mesh' },
    { id: 'prefix', title: 'Mesh sieć' },
    { id: 'exact', title: 'Mesh' },
  ]);
  assert.deepEqual(
    rankLocal(entry, prepareQuery('mesh')).map((r) => r.key.split('\u0000').pop()),
    ['exact', 'prefix', 'word', 'inside', 'sub'],
  );
});

test('equal scores keep the shorter title first, then the provider order', () => {
  const entry = localEntry([
    { id: 'a', title: 'Notatka długa' },
    { id: 'b', title: 'Notatka' + ' x'.repeat(10) },
    { id: 'c', title: 'Notatka krót' },
    { id: 'd', title: 'Notatka krót' },
  ]);
  assert.deepEqual(
    rankLocal(entry, prepareQuery('notatka k')).map((r) => r.key.split('\u0000').pop()),
    ['c', 'd', 'a', 'b'],
  );
  assert.deepEqual(
    rankLocal(entry, prepareQuery('notatka')).map((r) => r.key.split('\u0000').pop()),
    ['c', 'd', 'a', 'b'],
  );
});

test('the top-k cut returns the same items as a full sort', () => {
  const words = ['alfa', 'beta', 'gamma', 'łódź', 'żółw', 'notatka', 'raport', 'zadanie'];
  let s = 7;
  const rnd = () => {
    s = (s * 1103515245 + 12345) % 2147483648;
    return s / 2147483648;
  };
  const items = Array.from({ length: 2000 }, (_, i) => ({
    id: String(i),
    title: Array.from({ length: 1 + Math.floor(rnd() * 3) }, () => words[Math.floor(rnd() * words.length)]).join(' '),
  }));
  const entry = localEntry(items, { maxResults: 12 });
  for (const q of ['a', 'lodz', 'zolw no', 'beta', 'rap']) {
    const query = prepareQuery(q);
    const all = localEntry(items, { maxResults: MAX_RESULTS });
    // Full ranking with a cap above the match count is the reference.
    const reference = rankLocal({ ...all, maxResults: items.length }, query).slice(0, 12);
    assert.deepEqual(rankLocal(entry, query).map((r) => r.key), reference.map((r) => r.key), q);
  }
});

test('a mutated item is folded again, not served from the cache', () => {
  const row = { id: '1', title: 'Gdańsk' };
  const entry = localEntry([row]);
  assert.equal(rankLocal(entry, prepareQuery('gdansk')).length, 1);
  row.title = 'Szczecin';
  assert.equal(rankLocal(entry, prepareQuery('gdansk')).length, 0);
  assert.equal(rankLocal(entry, prepareQuery('szczecin')).length, 1);
});

// ----- registry -----

test('scopes: replace by id, the disposer removes only its own registration', () => {
  const offA = registerPaletteProvider('platform', { id: 'nav', label: 'A', items: () => [], run() {} });
  const offB = registerPaletteProvider('platform', { id: 'nav', label: 'B', items: () => [], run() {} });
  assert.equal(paletteProviders().length, 1);
  offA();
  assert.equal(paletteProviders()[0].source.label, 'B', 'the replacement survives the old disposer');
  offB();
  assert.equal(paletteProviders().length, 0);

  registerPaletteProvider('panel:x', { id: 'a', label: 'a', items: () => [], run() {} });
  registerPaletteProvider('panel:x', { id: 'b', label: 'b', items: () => [], run() {} });
  registerPaletteProvider('platform', { id: 'c', label: 'c', items: () => [], run() {} });
  clearPaletteScope('panel:x');
  assert.deepEqual(paletteProviders().map((e) => e.id), ['c']);
  unregisterPaletteProvider('platform', 'c');
  assert.equal(paletteProviders().length, 0);
});

// ----- PaletteSearch -----

test('async: loading at once, debounced, latest wins, the older search is aborted', async () => {
  const timers = manualTimers();
  const calls = [];
  registerPaletteProvider('s', { id: 'local', label: 'Lokalne', items: () => [{ id: 'l', title: 'Łódź lokalnie' }], run() {} });
  registerPaletteProvider('s', {
    id: 'fts',
    label: 'Pełny tekst',
    search: (text, { signal }) => new Promise((resolve) => {
      calls.push({ text, signal, resolve });
    }),
    run() {},
  });
  const updates = [];
  const search = new PaletteSearch({ onUpdate: (s) => updates.push(s), ...timers });

  let sections = search.setQuery('lo');
  assert.deepEqual(sections.map((s) => [s.label, s.status]), [['Lokalne', 'ready'], ['Pełny tekst', 'loading']]);
  assert.equal(calls.length, 0, 'debounced');

  timers.flush();
  await settle();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].text, 'lo');

  sections = search.setQuery('lodz');
  assert.equal(calls[0].signal.aborted, true, 'the older request is aborted');
  assert.equal(sections.find((s) => s.label === 'Pełny tekst').status, 'loading');
  timers.flush();
  await settle();
  assert.equal(calls[1].text, 'lodz');

  // The older answer arrives late: it must not show up.
  calls[0].resolve([{ id: 'old', title: 'stary wynik' }]);
  await settle();
  assert.equal(updates.length, 0);

  calls[1].resolve([{ id: 'n1', title: 'Notatka o Łodzi', subtitle: 'FTS' }]);
  await settle();
  assert.equal(updates.length, 1);
  const fts = updates[0].find((s) => s.label === 'Pełny tekst');
  assert.equal(fts.status, 'ready');
  assert.deepEqual(titles(fts.items), ['Notatka o Łodzi']);
  assert.equal(updates[0][0].label, 'Lokalne', 'local hits stay above the backend section');
  search.dispose();
});

// Regression: the timers were called as methods of the search, and a browser's
// setTimeout/clearTimeout throw "Illegal invocation" for any receiver but the
// window, so every keystroke failed.
test('timers are called without the search as their receiver', () => {
  const receiverCheck = (fn) => function timer(...args) {
    if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation');
    return fn(...args);
  };
  registerPaletteProvider('s', { id: 'fts', label: 'FTS', search: () => [], run() {} });
  const search = new PaletteSearch({
    setTimer: receiverCheck(() => 1),
    clearTimer: receiverCheck(() => {}),
  });
  search.setQuery('lo');
  search.setQuery('lodz');
  search.dispose();
});

test('dispose aborts what is pending and silences late answers', async () => {
  const timers = manualTimers();
  let captured = null;
  registerPaletteProvider('s', {
    id: 'fts', label: 'F', search: (text, { signal }) => new Promise((resolve) => { captured = { signal, resolve }; }), run() {},
  });
  const updates = [];
  const search = new PaletteSearch({ onUpdate: (s) => updates.push(s), ...timers });
  search.setQuery('abc');
  timers.flush();
  await settle();
  search.dispose();
  assert.equal(captured.signal.aborted, true);
  captured.resolve([{ id: '1', title: 'x' }]);
  await settle();
  assert.equal(updates.length, 0);
});

// ----- S8: PanelShell.palette -----

function panelHost() {
  const state = new Map();
  const subs = new Map();
  const host = {
    runs: [],
    sent: [],
    label: (ref) => `L(${ref.key})`,
    sourceItems: (source) => host.collections[source.collectionId] ?? [],
    run: (handler, item) => host.runs.push({ handler, item }),
    sendQuery: (backend, text, onOutcome) => {
      host.outcomes.push(onOutcome);
      if (host.offline) return null;
      return host.sent.push({ actionId: backend.actionId, params: { query: text } });
    },
    outcomes: [],
    offline: false,
    readResults: (backend) => state.get(backend.resultsPath),
    subscribeResults: (backend, fn) => {
      const set = subs.get(backend.resultsPath) ?? new Set();
      subs.set(backend.resultsPath, set);
      set.add(fn);
      return () => set.delete(fn);
    },
    write(path, value) {
      state.set(path, value);
      for (const fn of [...(subs.get(path) ?? [])]) fn(value);
    },
    listeners: (path) => subs.get(path)?.size ?? 0,
    collections: {
      notes: [
        { id: 'n1', title: 'Spotkanie w Łodzi', folder: 'Praca' },
        { id: 'n2', title: 'Lista zakupów', folder: 'Dom' },
      ],
    },
  };
  return host;
}

const DECL = {
  sources: [{ id: 'notes', label: { key: 'notes.palette.notes' }, collectionId: 'notes', titleField: 'title', subtitleField: 'folder', conditions: [], handler: { h: 'open' } }],
  commands: [{ id: 'new', label: { key: 'notes.palette.new' }, handler: { h: 'new' } }],
  backend: { label: { key: 'notes.palette.fts' }, actionId: 'palette_fts', resultsPath: 'palette.fts', minQueryChars: 2, handler: { h: 'open_hit' } },
};

test('panel sources match folded fields and run the handler with __item', () => {
  const host = panelHost();
  const providers = panelPaletteProviders(DECL, host);
  assert.deepEqual(providers.map((p) => p.id), ['source:notes', 'commands', 'backend']);
  const off = registerPanelPalette('panel:notes', DECL, host);
  const search = new PaletteSearch({ setTimer: () => 0, clearTimer: () => {} });
  const sections = search.setQuery('lodz');
  assert.equal(sections[0].label, 'L(notes.palette.notes)');
  assert.deepEqual(titles(sections[0].items), ['Spotkanie w Łodzi']);
  assert.equal(sections[0].items[0].subtitle, 'Praca');
  sections[0].items[0].run();
  assert.deepEqual(host.runs[0], { handler: { h: 'open' }, item: host.collections.notes[0] });

  const commands = search.setQuery('').find((s) => s.label === I18n.t('palette.section_panel_commands'));
  assert.deepEqual(titles(commands.items), ['L(notes.palette.new)']);
  commands.items[0].run();
  assert.deepEqual(host.runs[1], { handler: { h: 'new' }, item: null });
  search.dispose();

  off();
  assert.equal(paletteProviders().length, 0);
});

test('panel backend: sends the query, shows only the answer to the current text', async () => {
  const host = panelHost();
  const backend = panelPaletteProviders(DECL, host).find((p) => p.id === 'backend');
  const controller = new AbortController();
  const pending = backend.search('lodz', { signal: controller.signal });
  await settle();
  assert.deepEqual(host.sent, [{ actionId: 'palette_fts', params: { query: 'lodz' } }]);

  let result = null;
  pending.then((items) => { result = items; });
  host.write('palette.fts', { query: 'lod', items: [{ id: 'x', title: 'stare' }] });
  await settle();
  assert.equal(result, null, 'an answer to an older text is not shown');

  host.write('palette.fts', { query: 'lodz', items: [{ id: 'n1', title: 'Spotkanie w Łodzi' }, { bad: true }] });
  await settle();
  assert.deepEqual(result, [{ id: 'n1', title: 'Spotkanie w Łodzi' }]);
  assert.equal(host.listeners('palette.fts'), 0, 'the subscription ends with the answer');

  backend.run({ id: 'n1', title: 'Spotkanie w Łodzi' });
  assert.deepEqual(host.runs[0], { handler: { h: 'open_hit' }, item: { id: 'n1', title: 'Spotkanie w Łodzi' } });
});

test('panel backend: a long text is sent and matched cut to the addon\'s 256 characters', async () => {
  const host = panelHost();
  const backend = panelPaletteProviders(DECL, host).find((p) => p.id === 'backend');
  const typed = `${'ż'.repeat(255)}łódź`;
  const cut = `${'ż'.repeat(255)}ł`;
  const pending = backend.search(typed, { signal: new AbortController().signal });
  await settle();
  assert.equal(MAX_BACKEND_QUERY_CHARS, 256);
  assert.deepEqual(host.sent, [{ actionId: 'palette_fts', params: { query: cut } }]);
  host.write('palette.fts', { query: cut, items: [{ id: 'n1', title: 'długa' }] });
  assert.deepEqual(await pending, [{ id: 'n1', title: 'długa' }]);
});

test('panel backend: a failed action, an ack without an answer or an unsent query never waits for the timeout', async () => {
  const host = panelHost();
  const backend = panelPaletteProviders(DECL, host).find((p) => p.id === 'backend');
  const start = Date.now();
  // The addon answered with an error: the action failed.
  const failed = backend.search('lodz', { signal: new AbortController().signal });
  await settle();
  host.outcomes.at(-1)({ status: 'error', failed: true, superseded: false });
  await assert.rejects(failed, /failed/);
  assert.equal(host.listeners('palette.fts'), 0);
  // The ack came and the results path holds no answer to this text.
  const silent = backend.search('kot', { signal: new AbortController().signal });
  await settle();
  host.outcomes.at(-1)({ status: 'ok', failed: false, superseded: false });
  assert.deepEqual(await silent, []);
  // The addon wrote `{query, items: []}` (its error answer): empty, at once.
  const empty = backend.search('pies', { signal: new AbortController().signal });
  await settle();
  host.write('palette.fts', { query: 'pies', items: [] });
  assert.deepEqual(await empty, []);
  // A superseded call waits for its own answer; a later write settles it.
  const superseded = backend.search('mysz', { signal: new AbortController().signal });
  await settle();
  host.outcomes.at(-1)({ status: 'ok', failed: false, superseded: true });
  host.write('palette.fts', { query: 'mysz', items: [{ id: 'm', title: 'Mysz' }] });
  assert.deepEqual(await superseded, [{ id: 'm', title: 'Mysz' }]);
  // Not connected: nothing was sent.
  host.offline = true;
  await assert.rejects(backend.search('zebra', { signal: new AbortController().signal }), /not sent/);
  assert.ok(Date.now() - start < 1000, 'no 10 s spinner');
});

// ----- budget -----
