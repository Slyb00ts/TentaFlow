// ===== File: n09.js - N09 Stany: first run, import wizard, offline, indexing after a paste, no model bound, trash =====
//
// Classic script, no dependencies. Load after shared/notatki.js.
// Scenes: ?scene=pusty (default) | import | offline | indeksowanie | brak-modelu | kosz. A scene is a fresh page load, so each
// one starts from untouched sample data. Two things run on a clock, both as fixed scenarios that jump to their end under
// prefers-reduced-motion: the import progress and the indexing fill. Everything else answers in the same frame.
(function () {
  'use strict';

  var NT = window.NT, D = window.NT_DATA;
  if (!NT || !D || !NT.shells.length) return;
  var S = NT.shells[0], doc = document, esc = NT.esc, icon = NT.icon, plural = NT.plural, fmt = D.fmtInt;
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  function $(sel, root) { return (root || doc).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }
  function hook(name) { return $('[data-n9="' + name + '"]', S.app); }
  var editor = $('.nt-editor', S.root);

  // ----- Scene switch (mockup only) -----
  var SCENES = ['pusty', 'import', 'offline', 'indeksowanie', 'brak-modelu', 'kosz'];
  var asked = new URLSearchParams(location.search).get('scene'), scene = SCENES.indexOf(asked) >= 0 ? asked : 'pusty';
  S.root.setAttribute('data-n9-scene', scene);
  $$('[data-scene-set]').forEach(function (b) {
    var on = b.getAttribute('data-scene-set') === scene;
    b.classList.toggle('active', on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
  });
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-scene-set], [data-scene-replay]');
    if (!b) return;
    var url = new URL(location.href), name = b.getAttribute('data-scene-set') || scene;
    if (name === 'pusty') url.searchParams.delete('scene'); else url.searchParams.set('scene', name);
    location.href = url.pathname.split('/').pop() + url.search;
  });

  // Tabs are stored per screen; a scene sets its own so that it looks the same on every visit.
  function openOnly(ids) {
    S.tabs.slice().forEach(function (id) { S.closeTab(id); });
    if (!ids.length) return;
    [ids[0]].concat(ids.slice(1).reverse()).forEach(function (id, i) { S.openNote(id, { newTab: true, keepMode: true, background: i > 0 }); });
  }
  function showSide() { if (S.bp !== 'phone' && S.bp !== 'narrow' && S.root.getAttribute('data-side') !== 'open') S.toggleSide(true); }

  // =============================================================================
  // Pusty start
  // =============================================================================
  var welcome = hook('welcome');
  function syncWelcome() { if (welcome) welcome.hidden = !(D.notes.length === 0 && !S.active); }
  // The inline script in the page has already emptied the data, so the shell started on a first-run state.
  function scenePusty() {
    openOnly([]);
    showSide();
    syncWelcome();
  }
  // One key per way to begin, only while the welcome is on screen and nothing else has the keyboard.
  doc.addEventListener('keydown', function (e) {
    if (!welcome || welcome.hidden || e.ctrlKey || e.metaKey || e.altKey || e.key.length !== 1) return;
    var t = e.target;
    if (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName) || S.isPaletteOpen() || $('.window-backdrop:not([hidden])', S.app)) return;
    var way = $('[data-n9-key="' + e.key.toLowerCase() + '"]', welcome);
    if (way) { e.preventDefault(); way.click(); }
  });

  // =============================================================================
  // Import: fixed scenario in three phases, can be paused, continues with the window hidden
  // =============================================================================
  var win = hook('import'), TOTAL = { files: 1248, links: 3410, atts: 96 }, STEP = { files: 52, links: 155, atts: 8 }, PHASES = ['files', 'links', 'atts'];
  var IMP = { state: 'idle', files: 0, links: 0, atts: 0, timer: 0, create: false };
  function importOpen() { return !!win && !win.parentNode.hidden; }
  function focusImport() { var b = hook(IMP.state === 'done' ? 'imp-open' : 'imp-pause'); if (b && importOpen()) b.focus({ preventScroll: true }); }
  function importRender() {
    if (!win) return;
    var done = IMP.state === 'done', sum = 0;
    PHASES.forEach(function (k, i) {
      var el = $('[data-phase="' + k + '"]', win), full = IMP[k] >= TOTAL[k], before = i === 0 || IMP[PHASES[i - 1]] >= TOTAL[PHASES[i - 1]];
      el.setAttribute('data-state', full ? 'done' : before && IMP.state !== 'idle' ? 'run' : 'wait');
      $('.n9-bar > i', el).style.setProperty('--p', (IMP[k] / TOTAL[k]).toFixed(4));
      $('.n9-bar', el).setAttribute('aria-valuenow', IMP[k]);
      $('.n9-phase-count', el).textContent = fmt(IMP[k]) + ' z ' + fmt(TOTAL[k]);
      sum += IMP[k] / TOTAL[k];
    });
    win.setAttribute('data-state', IMP.state);
    hook('imp-title').textContent = done ? 'Gotowe' : IMP.state === 'paused' ? 'Import wstrzymany' : 'Importowanie';
    hook('imp-percent').textContent = Math.round(sum / PHASES.length * 100) + '%';
    var pause = hook('imp-pause'), paused = IMP.state === 'paused';
    pause.hidden = done;
    pause.setAttribute('aria-pressed', paused ? 'true' : 'false');
    pause.innerHTML = icon(paused ? 'play' : 'pause') + '<span>' + (paused ? 'Wznów' : 'Wstrzymaj') + '</span>';
    hook('imp-done').hidden = !done;
    var shown = 0;
    [['links', IMP.links >= TOTAL.links], ['files', IMP.atts >= TOTAL.atts / 2]].forEach(function (p) {
      var el = $('[data-issue="' + p[0] + '"]', win);
      el.hidden = !p[1];
      if (p[1]) shown++;
    });
    hook('imp-issue-count').textContent = shown;
    hook('imp-none').hidden = shown > 0;
    hook('links-state').textContent = IMP.create ? 'Powstanie 12 pustych notatek o tych tytułach, więc linki zadziałają od razu.' : 'Zachowane po tytule: zaczną działać, gdy powstanie notatka o tej nazwie.';
    var create = $('[data-n9="issue-create"]', win);
    create.setAttribute('aria-pressed', IMP.create ? 'true' : 'false');
    create.textContent = IMP.create ? 'Nie twórz notatek' : 'Utwórz puste notatki';
    hook('imp-note').textContent = done ? 'Import można cofnąć w całości. Pliki w sejfie nie zostały zmienione.' : 'Okno można schować - import trwa w tle. Pliki w sejfie nie są zmieniane.';
    hook('imp-cancel').hidden = done; hook('imp-hide').hidden = done;
    hook('imp-undo').hidden = !done; hook('imp-open').hidden = !done;
  }
  function importStart(from) {
    clearInterval(IMP.timer);
    IMP.state = 'running'; IMP.files = from || 0; IMP.links = 0; IMP.atts = 0; IMP.create = false;
    $$('.n9-issue', win).forEach(function (el) { el.setAttribute('data-open', 'false'); var b = $('[data-n9="issue-toggle"]', el); b.setAttribute('aria-expanded', 'false'); b.textContent = 'Pokaż'; });
    if (reduce) { importFinish(); return; }
    IMP.timer = setInterval(importTick, 120);
    importRender();
  }
  function importTick() {
    if (IMP.state !== 'running') return;
    var k = IMP.files < TOTAL.files ? 'files' : IMP.links < TOTAL.links ? 'links' : 'atts';
    IMP[k] = Math.min(TOTAL[k], IMP[k] + STEP[k]);
    if (IMP.atts >= TOTAL.atts) importFinish(); else importRender();
  }
  function importFinish() {
    clearInterval(IMP.timer);
    PHASES.forEach(function (k) { IMP[k] = TOTAL[k]; });
    IMP.state = 'done';
    addImported();
    importRender();
    if (!importOpen()) S.toast('Zaimportowano ' + fmt(TOTAL.files) + ' notatek z sejfu „Sejf-Platforma”.', { icon: 'upload', undo: importUndo });
  }
  function importUndo() {
    removeImported();
    IMP.state = 'idle';
    PHASES.forEach(function (k) { IMP[k] = 0; });
    importRender();
    S.toast('Cofnięto import: zniknęło ' + fmt(TOTAL.files) + ' notatek i 94 załączniki. Pliki w sejfie są nietknięte.', { icon: 'undo', tone: 'info' });
  }
  // The imported notes are real list entries in their own folder, so "Otwórz zaimportowane" has something to show.
  var VAULT = [{ id: 'sejf', name: 'Sejf-Platforma', parent: null }, { id: 'sejf/dziennik', name: 'Dziennik', parent: 'sejf' }, { id: 'sejf/projekty', name: 'Projekty', parent: 'sejf' }, { id: 'sejf/wiedza', name: 'Wiedza', parent: 'sejf' }];
  var TOPIC = ['Plan migracji', 'Przegląd architektury', 'Notatki z warsztatu', 'Analiza ryzyka', 'Pytania do klienta', 'Podsumowanie sprintu', 'Założenia pilota', 'Konfiguracja środowiska', 'Wnioski z testów', 'Słownik pojęć', 'Lista kontrolna wdrożenia', 'Decyzje i uzasadnienia'];
  var AREA = ['wyszukiwanie', 'indeksowanie', 'uprawnienia', 'graf wiedzy', 'transkrypcja', 'monitoring', 'kopie zapasowe', 'onboarding', 'przetarg', 'klaster', 'integracje', 'raportowanie'];
  var TAGS = ['spotkanie', 'decyzja', 'rag', 'do-zrobienia', 'pomysł'];
  // The shell has no public "redraw the tree", so the imported branch is appended in the shell's own row markup;
  // the next folder action of the shell redraws the whole tree from NT_DATA.folders, which holds these folders too.
  function navNode(f, lvl) {
    var kids = VAULT.filter(function (c) { return c.parent === f.id; });
    return '<div class="nt-tree-node" data-folder="' + f.id + '" data-open="true"' + (lvl ? '' : ' data-n9-nav="sejf"') + '><button class="nt-nav-item" type="button" data-scope="folder:' + f.id + '" style="--lvl:' + lvl + '">' +
      (kids.length ? '<svg class="icon nt-tree-toggle" role="button" aria-label="Zwiń lub rozwiń"><use href="#i-chevron-d"/></svg>' : '<span class="nt-tree-leaf"></span>') +
      icon(kids.length ? 'folder-open' : 'folder') + '<span class="nt-nav-label">' + esc(f.name) + '</span><span class="nt-nav-count" data-count="folder:' + f.id + '"></span>' +
      '<span class="nt-nav-more" role="button" aria-label="Akcje folderu ' + esc(f.name) + '" data-tip="Akcje folderu" data-folder-menu="' + f.id + '">' + icon('more') + '</span></button>' +
      (kids.length ? '<div class="nt-tree-children">' + kids.map(function (k) { return navNode(k, lvl + 1); }).join('') + '</div>' : '') + '</div>';
  }
  function addImported() {
    VAULT.forEach(function (f) { D.folders.push(f); });
    var seen = {};
    for (var i = TOTAL.files - 1; i >= 0; i--) {
      var kind = i % 3, day = new Date(Date.UTC(2025, 0, 2) + (kind === 0 ? i / 3 : 30 + (i * 37) % 640) * 86400000).toISOString().slice(0, 10);
      var topic = TOPIC[i % TOPIC.length], area = AREA[(i * 5 + Math.floor(i / TOPIC.length)) % AREA.length], title = kind === 0 ? 'Dziennik ' + day : topic + ' - ' + area;
      seen[title] = (seen[title] || 0) + 1;
      if (seen[title] > 1) title += ' ' + seen[title];
      // generated ids start with "g": the shell treats them as bulk entries (no mention scan, not on the 2D map)
      D.addNote({ id: 'gimp-' + i, title: title, folder: kind === 0 ? 'sejf/dziennik' : kind === 1 ? 'sejf/projekty' : 'sejf/wiedza', tags: i % 4 === 0 ? [TAGS[i % TAGS.length]] : [],
        created: day + ' 09:00', modified: day + ' 17:' + ('0' + (i % 60)).slice(-2), author: D.me, version: 1, words: 120 + (i * 37) % 400, links: [],
        excerpt: kind === 0 ? 'Wpis dzienny z sejfu Obsidiana: co zrobione, co zablokowane i co na jutro.' : topic + ' w obszarze „' + area + '”. Notatka zaimportowana z sejfu Obsidiana razem z linkami i tagami.' });
    }
    var host = $('[data-nt-render="folders"]', S.root);
    if (host) host.insertAdjacentHTML('beforeend', navNode(VAULT[0], 0));
    D.touch();
    S.lists.forEach(function (l) { l.compute(true); });
    S.refreshCounts();
    syncWelcome();
  }
  function removeImported() {
    var keep = D.notes.filter(function (n) { return n.folder.indexOf('sejf') !== 0; }), main = S.listByName.main, node = $('[data-n9-nav="sejf"]', S.root);
    S.tabs.slice().forEach(function (id) { if (id.indexOf('gimp-') === 0) S.closeTab(id); });
    D.notes.length = 0;
    Array.prototype.push.apply(D.notes, keep);
    for (var i = D.folders.length - 1; i >= 0; i--) if (D.folders[i].id.indexOf('sejf') === 0) D.folders.splice(i, 1);
    if (node) node.remove();
    D.touch();
    if (main && main.scope.indexOf('folder:sejf') === 0) main.setScope('view:all');
    S.lists.forEach(function (l) { l.compute(true); });
    S.refreshCounts();
    syncWelcome();
  }
  if (win) S.app.addEventListener('click', function (e) {
    var t = e.target, el;
    if (t.closest('[data-nt-window-open="import"]')) { if (IMP.state === 'idle') importStart(0); focusImport(); return; }
    if (!(el = t.closest('[data-n9]')) || !win.contains(el)) return;
    var act = el.getAttribute('data-n9'), issue = el.closest('.n9-issue');
    if (act === 'imp-pause' && IMP.state !== 'done') {
      IMP.state = IMP.state === 'paused' ? 'running' : 'paused';
      clearInterval(IMP.timer);
      if (IMP.state === 'running') IMP.timer = setInterval(importTick, 120);
      importRender();
    } else if (act === 'imp-cancel') {
      clearInterval(IMP.timer);
      IMP.state = 'idle';
      S.closeWindow();
      S.toast('Import anulowany. Nic nie zostało dodane, pliki w sejfie są nietknięte.', { icon: 'info', tone: 'info' });
    } else if (act === 'imp-undo') {
      S.confirm({ title: 'Cofnąć import?', icon: 'undo', ok: 'Cofnij import', danger: true,
        text: 'Zniknie ' + fmt(TOTAL.files) + ' zaimportowanych notatek i 94 załączniki. Notatki, które były tu wcześniej, zostają bez zmian, a pliki w sejfie nie są ruszane.', onOk: importUndo });
    } else if (act === 'imp-open') {
      S.closeWindow();
      S.setMode('notatki');
      S.setScope('folder:sejf');
    } else if (act === 'issue-toggle' && issue) {
      var open = issue.getAttribute('data-open') !== 'true';
      issue.setAttribute('data-open', open ? 'true' : 'false');
      el.setAttribute('aria-expanded', open ? 'true' : 'false');
      el.textContent = open ? 'Ukryj' : 'Pokaż';
    } else if (act === 'issue-copy' && issue) {
      var names = $$('.n9-file', issue).map(function (f) { return f.textContent; }).join('\n');
      if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(names).catch(function () { /* clipboard blocked on file:// */ });
      S.toast('Skopiowano nazwy 2 pominiętych plików.', { icon: 'copy' });
    } else if (act === 'issue-create') { IMP.create = !IMP.create; importRender(); }
  });

  // =============================================================================
  // Offline: the shell keeps the editor working; this adds the count of waiting changes
  // =============================================================================
  var batchOpen = false, sending = -1;
  NT.on('save', function (state, sh) {
    if (sh !== S) return;
    if (state === 'offline') batchOpen = false;
    else if (state === 'saved' && sending >= 0) {
      var sent = sending;
      sending = -1;
      S.toast(sent ? 'Wysłano ' + sent + ' ' + plural(sent, 'zmianę', 'zmiany', 'zmian') : 'Połączenie wróciło. Wszystko było już wysłane.', { icon: 'cloud' });
    }
  });
  // The first keystroke after a pause opens a new change, so the counter moves with the typing, not with the save timer.
  S.root.addEventListener('input', function (e) {
    if (!S.offline || batchOpen || !e.target.closest('[data-nt="body"], [data-nt="title"]')) return;
    S.setSaveState('offline', { pending: (S.pendingCount || 0) + 1 });
    S.setUnsentNotice(S.pendingCount);
    batchOpen = true;
  });
  S.app.addEventListener('click', function (e) {
    if (!e.target.closest('[data-n9="reconnect"]') || !S.offline) return;
    sending = S.pendingCount || 0;
    if (!S.active || !sending) S.pending = false;
    S.setUnsentNotice(0);
    S.setOnline(true);
  });
  function sceneOffline() {
    openOnly(['n-euvic', 'n-arch', 'n-vllm']);
    S.setOnline(false);
    S.pending = true;
    S.setSaveState('offline', { pending: 3 });
    // the content lives only in this tab: the shell's bar says what closing it would cost
    S.setUnsentNotice(3);
  }

  // =============================================================================
  // Index state: the status-bar button, its popover, the placeholder among related notes
  // =============================================================================
  var indexBtn = hook('index-btn'), pop = hook('index-pop'), notice = hook('notice'), linksPane = $('[data-ctx-pane="links"]', S.root);
  var IDX = { on: false, done: false, step: 2, total: 5, timer: 0 }, noModel = false;
  // The status bar is short on narrow work areas: the wording drops its tail there, like the shell's own [data-opt] parts.
  function paintIndex() {
    var wide = editor.clientWidth >= 590, roomy = editor.clientWidth >= 440;
    if (IDX.on) S.setIndexState('Indeksowanie · ' + IDX.step + ' z ' + IDX.total + (roomy ? ' fragmentów' : ''), 'busy');
    else if (noModel) S.setIndexState('Słowa i linki aktualne' + (wide ? ' · znaczenie czeka na model' : ''), 'off');
    else S.setIndexState(null);
  }

  var POP = {
    indexing: ['Indeksowanie wklejonej treści', 'Za chwilę', 'Słowa, linki i tagi nadążają za każdą zmianą, więc działają od razu. Znaczenie i graf wiedzy liczą się w tle po krótkiej przerwie w pisaniu.'],
    indexed: ['Zaindeksowano wklejoną treść', 'Policzone w tle', 'Wszystkie fragmenty są w indeksie. Podobne notatki i graf wiedzy uwzględniają już wklejoną treść.'],
    ok: ['Indeks jest aktualny', 'Policzone w tle', 'Po każdej zmianie słowa, linki i tagi odświeżają się od razu, a znaczenie i graf wiedzy po krótkiej przerwie w pisaniu.'],
    offline: ['Indeks czeka na połączenie', 'Po powrocie połączenia', 'Słowa, linki i tagi działają w tej karcie. Znaczenie i graf wiedzy odświeżą się po wysłaniu zmian.'],
    nomodel: ['Słowa i linki są aktualne', 'Czeka na model', 'Organizacja nie ma jeszcze modelu do rozumienia treści. Gdy administrator go doda, znaczenie i graf wiedzy policzą się same dla wszystkich notatek.']
  };
  function paintPop() {
    if (!pop) return;
    var mode = IDX.on ? 'indexing' : IDX.done ? 'indexed' : S.offline ? 'offline' : noModel ? 'nomodel' : 'ok', p = POP[mode], waits = mode === 'offline' || mode === 'nomodel';
    hook('pop-title').textContent = p[0];
    hook('pop-later').textContent = p[1];
    hook('pop-progress').hidden = !(IDX.on || IDX.done);
    hook('pop-bar').style.setProperty('--p', (IDX.step / IDX.total).toFixed(2));
    hook('pop-count').textContent = IDX.step + ' z ' + IDX.total + ' fragmentów';
    hook('tier-meaning').setAttribute('data-state', waits ? 'wait' : IDX.on && IDX.step < 4 ? 'busy' : 'done');
    hook('tier-graph').setAttribute('data-state', waits ? 'wait' : IDX.on ? 'busy' : 'done');
    hook('pop-note').innerHTML = esc(p[2]) + (mode === 'nomodel' && notice && notice.hidden ? '<br><button class="btn btn-sm" type="button" data-n9="notice-show">' + icon('info') + 'Pokaż informację ponownie</button>' : '');
  }
  function placePop() {
    if (!pop || pop.hidden) return;
    var b = indexBtn.getBoundingClientRect(), e = editor.getBoundingClientRect(), left = Math.round(Math.max(8, Math.min(b.left - e.left - 16, e.width - pop.offsetWidth - 8)));
    pop.style.left = left + 'px';
    pop.style.setProperty('--n9-caret', Math.round(Math.max(12, Math.min(pop.offsetWidth - 24, b.left - e.left - left + 3))) + 'px');
  }
  function setPop(open) {
    if (!pop) return;
    pop.hidden = !open;
    indexBtn.setAttribute('aria-expanded', open ? 'true' : 'false');
    if (open) { paintPop(); placePop(); }
  }
  if (pop) {
    S.app.addEventListener('click', function (e) {
      var t = e.target;
      if (t.closest('[data-n9="index-btn"]')) { setPop(pop.hidden); return; }
      if (t.closest('[data-n9="pop-close"]')) { setPop(false); indexBtn.focus(); return; }
      if (t.closest('[data-n9="notice-show"]')) { notice.hidden = false; setPop(false); return; }
    });
    doc.addEventListener('pointerdown', function (e) { if (!pop.hidden && !e.target.closest('[data-n9="index-pop"], [data-n9="index-btn"]')) setPop(false); });
    doc.addEventListener('keydown', function (e) { if (e.key === 'Escape' && !pop.hidden) { setPop(false); indexBtn.focus(); } });
    NT.on('layout', function (d, sh) { if (sh === S) { if (IDX.on || noModel) paintIndex(); placePop(); } });
    if (window.ResizeObserver) new ResizeObserver(placePop).observe(editor);
  }

  // ----- Indeksowanie: explicit links are there at once, "Podobne" waits for the second tier -----
  function similarSection() {
    return $$('section', linksPane).filter(function (s) { var t = $('.nt-ctx-sec-title', s); return t && t.textContent.trim().indexOf('Podobne') === 0; })[0] || null;
  }
  function waitText() { return IDX.step + ' z ' + IDX.total + ' fragmentów w indeksie'; }
  function patchSimilar() {
    if (!IDX.on || !linksPane) return;
    var sec = similarSection();
    if (!sec) return;
    var row = $('.n9-wait-row', sec);
    if (row) { $('[data-n9="wait-count"]', row).textContent = waitText(); return; }
    var title = $('.nt-ctx-sec-title', sec), count = $('.n', title);
    if (count) count.textContent = '…';
    while (title.nextSibling) title.nextSibling.remove();
    sec.insertAdjacentHTML('beforeend', '<div class="n9-wait-row"><span class="nt-dot" data-state="busy"></span><div><b>podobne notatki pojawią się po indeksowaniu</b><span data-n9="wait-count">' + waitText() + '</span></div></div>');
  }
  if (linksPane && window.MutationObserver) new MutationObserver(patchSimilar).observe(linksPane, { childList: true });
  function indexAdvance() {
    IDX.step = Math.min(IDX.total, IDX.step + 1);
    if (IDX.step >= IDX.total) {
      clearInterval(IDX.timer);
      IDX.on = false; IDX.done = true;
      paintIndex();
      S.renderCtx();
      var sec = linksPane && similarSection();
      if (sec) sec.classList.add('n9-filled');
    } else { paintIndex(); patchSimilar(); }
    paintPop();
  }
  function sceneIndex() {
    openOnly(['n-onboarding', 'n-euvic']);
    S.setCtxTab('links');
    IDX.on = true;
    paintIndex();
    patchSimilar();
    setPop(true);
    if (reduce) { IDX.step = IDX.total - 1; indexAdvance(); return; }
    IDX.timer = setInterval(indexAdvance, 1500);
  }

  // =============================================================================
  // Brak modelu: one calm notice, the status bar keeps the fact afterwards
  // =============================================================================
  function sceneNoModel() {
    openOnly(['n-euvic', 'n-arch', 'n-vllm']);
    noModel = true;
    if (notice) notice.hidden = false;
    paintIndex();
  }
  if (notice) S.app.addEventListener('click', function (e) {
    var b = e.target.closest('[data-n9="notice-ok"], [data-n9="notify-admin"]');
    if (!b) return;
    if (b.getAttribute('data-n9') === 'notice-ok') { notice.hidden = true; if (indexBtn) indexBtn.focus(); return; }
    b.disabled = true;
    b.innerHTML = icon('check') + 'Prośba wysłana';
    S.toast('Wysłano prośbę do administratora organizacji. Do tego czasu wszystko poza wyszukiwaniem po znaczeniu działa jak zwykle.', { icon: 'send' });
  });

  // =============================================================================
  // Kosz: who deleted, when, how long it stays; permanent removal names what goes
  // =============================================================================
  var DELETED_BY = { 't-szkic': 'ak', 't-test': 'ak', 't-odwolane': 'pj' }, ATTACHMENTS = { 't-szkic': 2, 't-test': 0, 't-odwolane': 0 };
  function daysLeft(n) { return Math.max(0, 30 - Math.round((Date.parse(D.today) - Date.parse(n.trashed)) / 86400000)); }
  function leftText(n) { var d = daysLeft(n); return 'zostanie usunięta za ' + d + ' ' + plural(d, 'dzień', 'dni', 'dni'); }
  function deleter(n) { return D.person(DELETED_BY[n.id] || D.me); }
  function deletedBy(n) { var p = deleter(n); return (/a$/.test(p.first) ? 'usunęła ' : 'usunął ') + p.name; }
  function attText(c) { return c ? c + ' ' + plural(c, 'załącznik', 'załączniki', 'załączników') : 'bez załączników'; }
  function verText(c) { return c + ' ' + plural(c, 'wersja', 'wersje', 'wersji') + ' z historii'; }
  NT.registerRow('trash9', { render: function (n) {
    var p = deleter(n);
    return '<div class="nt-row-top"><span class="nt-row-title">' + esc(n.title || 'Bez tytułu') + '</span><span class="nt-row-date">' + n.trashed + '</span></div>' +
      '<div class="nt-row-by"><span class="nt-av" data-tone="' + p.tone + '">' + p.initials + '</span><span>' + esc(deletedBy(n)) + '</span></div>' +
      '<div class="n9-row-left"' + (daysLeft(n) <= 7 ? ' data-soon="true"' : '') + '>' + icon('clock') + leftText(n) + '</div>' +
      '<div class="nt-row-acts"><button class="nt-icon-btn" type="button" data-row-act="restore" data-tip="Przywróć" aria-label="Przywróć">' + icon('restore') + '</button>' +
      '<button class="nt-icon-btn" type="button" data-n9-act="purge" data-tip="Usuń trwale" aria-label="Usuń trwale">' + icon('trash') + '</button></div>';
  } });
  function purge(n) {
    var title = n.title || 'Bez tytułu';
    S.confirm({ title: 'Usunąć trwale?', icon: 'trash', ok: 'Usuń trwale', danger: true, text: 'Tej operacji nie można cofnąć. Zniknie na stałe:',
      list: ['notatka „' + title + '”', verText(n.version), attText(ATTACHMENTS[n.id] || 0)], onOk: function () {
        S.purgeNotes([n]);
        S.toast('Usunięto trwale: ' + title, { icon: 'trash', tone: 'warn' });
      } });
  }
  NT.registerCommand('trash.empty', { title: 'Opróżnij kosz', icon: 'trash', run: function (sh) {
    var list = D.notes.filter(function (n) { return n.trashed; }), versions = 0, atts = 0;
    if (!list.length) { sh.toast('Kosz jest już pusty.', { tone: 'info', icon: 'info' }); return; }
    list.forEach(function (n) { versions += n.version; atts += ATTACHMENTS[n.id] || 0; });
    sh.confirm({ title: 'Opróżnić kosz?', icon: 'trash', ok: 'Opróżnij kosz', danger: true, text: 'Tej operacji nie można cofnąć. Zniknie na stałe:',
      list: [list.length + ' ' + plural(list.length, 'notatka', 'notatki', 'notatek') + ': ' + list.map(function (n) { return n.title; }).join(', '), verText(versions), attText(atts)], onOk: function () {
        sh.purgeNotes(list);
        sh.toast('Kosz opróżniony: ' + list.length + ' ' + plural(list.length, 'notatka', 'notatki', 'notatek') + '.', { icon: 'trash', tone: 'warn' });
      } });
  } });
  S.root.addEventListener('click', function (e) {
    var b = e.target.closest('[data-n9-act="purge"]');
    if (!b) return;
    e.stopPropagation();
    var row = b.closest('.nt-row'), n = D.note(row ? row.getAttribute('data-note') : S.active);
    if (n && n.trashed) purge(n);
  }, true);
  function trashBanner(n) {
    $$('[data-nt="banner"]', S.root).forEach(function (b) {
      b.setAttribute('data-n9-trash', '');
      b.innerHTML = icon('lock') + '<span><b>Tylko do odczytu.</b> Notatka jest w koszu od ' + n.trashed + ' (' + esc(deletedBy(n)) + ') i ' + leftText(n) + '.</span>' +
        '<span class="n9-banner-acts"><button class="btn btn-sm" type="button" data-cmd="note.restore">' + icon('restore') + 'Przywróć</button>' +
        '<button class="btn btn-danger btn-sm" type="button" data-n9-act="purge">' + icon('trash') + 'Usuń trwale</button></span>';
    });
  }
  function sceneKosz() {
    openOnly(['t-szkic']);
    S.setMode('kosz');
    showSide();
  }

  NT.on('note:open', function (n, sh) {
    if (sh !== S) return;
    $$('[data-nt="banner"]', S.root).forEach(function (b) { b.removeAttribute('data-n9-trash'); });
    if (n && n.trashed) trashBanner(n);
    syncWelcome();
  });

  // ----- Boot -----
  var trashList = S.listByName.trash;
  if (trashList) trashList.compute(true);
  importRender();
  paintPop();
  if (scene === 'pusty') scenePusty();
  else if (scene === 'import') { openOnly(['n-euvic', 'n-arch', 'n-vllm']); S.openWindow('import'); importStart(416); focusImport(); }
  else if (scene === 'offline') sceneOffline();
  else if (scene === 'indeksowanie') sceneIndex();
  else if (scene === 'brak-modelu') sceneNoModel();
  else if (scene === 'kosz') sceneKosz();
  syncWelcome();
})();
