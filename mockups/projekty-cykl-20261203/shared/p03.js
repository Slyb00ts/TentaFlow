// ===== File: p03.js - P03 Dane: the data of a project in three views (Elementy, Przeszukaj, Graf), the reference for every table screen =====
// Elementy: PJ.table (columns from założenia section 4), PJ.filterChips, drop zone with in-row progress, bulk actions, row menus.
// Przeszukaj: a question over the fragments of the elements in scope (chips), hits with score, fragment and place, preview.
// Graf: TentaGraf status (documents, passages, entities, facts, synonyms, readiness, embedding model), build actions with a cost
// estimate, relation and entity tables (first 2000 rows). The shared element view (PJ.showEntity('item:...')) gets screen tabs:
// Endpointy (OpenAPI), Repozytorium and Pliki (git), Historia with the phase log of a running job, Anuluj, versions of a file.
// Scenes: domyslna | podglad | dodawanie | przetwarzanie | bledy | repo | openapi | szukaj | graf | edytuj | usun | wiedza.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  if (sc.scene === 'wiedza' && PJ.project().id !== 'przetargi') PJ.setProject('przetargi');
  var explicitScene = new URLSearchParams(location.search).has('scene');
  var body = doc.querySelector('[data-p03="body"]');
  var hosts = { elementy: q('[data-p03-view="elementy"]'), szukaj: q('[data-p03-view="szukaj"]'), graf: q('[data-p03-view="graf"]') };
  var STATE_ORDER = { blad: 0, przetwarzanie: 1, czeka: 2, nieaktualne: 3, 'bez-grafu': 4, gotowe: 5, pominiete: 6 };
  var STAGES = ['odczyt', 'fragmenty', 'wektory', 'graf'];
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var EMBED = D.rag.embeddings;
  function q(sel, root) { return (root || doc).querySelector(sel); }
  function qa(sel, root) { return Array.prototype.slice.call((root || doc).querySelectorAll(sel)); }
  function toast(text, o) { return PJ.toast(text, o); }
  function pl(n, a, b, c) { return PJ.plural(n, a, b, c); }
  function busy(r) { return r.state === 'przetwarzanie' || r.state === 'czeka'; }
  function trashUntil() { var d = new Date(Date.UTC(2026, 11, 3) + D.retention.trash * 86400000); return ('0' + d.getUTCDate()).slice(-2) + '.' + ('0' + (d.getUTCMonth() + 1)).slice(-2) + '.' + d.getUTCFullYear(); }

  // =============================================================================
  // Elementy: cells, columns, footer, table
  // =============================================================================
  function typeOf(r) { return D.itemTypes[r.type] || D.itemTypes.file; }
  function nameCell(r) {
    var sub = r.state === 'blad' && r.error ? '<span class="p03-reason">' + esc(r.error.text) + '</span>'
      : r.state === 'pominiete' ? esc(r.skipReason || r.from)
      : r.archive ? '<button class="pj-link" type="button" data-entity="item:' + r.archive + '">' + esc(r.from) + '</button>' : esc(r.from);
    return '<span class="cell-ico" data-it="' + r.type + '">' + icon(typeOf(r).icon) + '</span><span class="cell-2"><span class="cell-title" data-peek="item:' + r.id + '">' + esc(r.name) +
      (r.inChat === false ? ' <span class="pj-muted" data-tip="Wykluczony z Chatu">' + icon('eye-off', 'icon-sm') + '</span>' : '') + '</span><span class="cell-sub">' + sub + '</span></span>';
  }
  function stateCell(r) {
    var s = PJ.itemState(r.state) || ['muted', r.state];
    if (busy(r)) {
      var p = Math.floor(r.progress || 0);
      return '<span class="pj-cell-state">' + PJ.st(s[0] + (r.state === 'przetwarzanie' ? ' busy' : ''), s[1]) + '<span class="p03-stage"><span class="pj-progress"><i data-p03-prog="' + r.id + '" style="--p:' + (p / 100) + '"></i></span><span data-p03-rowpct="' + r.id + '">' + (r.state === 'czeka' ? 'w kolejce' : esc(r.stage) + ' ' + p + '%') + '</span></span></span>';
    }
    if (r.state === 'blad' && r.error) return '<span class="pj-cell-state">' + PJ.st('bad', 'Błąd') + '<button class="pj-link p03-fix" type="button" data-item-fix="' + r.id + '">' + icon(r.error.icon, 'icon-sm') + esc(r.error.action) + '</button></span>';
    return PJ.st(s[0], s[1]);
  }
  function addedCell(r) { return r.added.by === 'auto' ? '<span class="pj-who"><span class="pj-av is-none is-sm">' + icon('refresh') + '</span><span>' + F.date(r.added.at) + '</span></span>' : '<span class="pj-who">' + PJ.avatar(r.added.by, { size: 'sm' }) + '<span>' + F.date(r.added.at) + '</span></span>'; }
  function changedCell(r) { return r.changed ? '<span class="cell-2"><span class="cell-title p03-small">' + esc(r.changed.text) + '</span><span class="cell-sub">' + esc(r.changed.schedule) + '</span></span>' : '<span class="pj-muted">-</span>'; }
  function sizeMain(r) { return r.files ? F.int(r.files) + ' plików' : r.pages ? r.pages + ' str.' : r.sitePages ? r.sitePages + ' stron' : r.minutes ? r.minutes + ' min' : r.endpoints ? r.endpoints + ' endp.' : ''; }
  function sizeCell(r) { var m = sizeMain(r); return m ? '<span class="cell-2 is-end"><span class="cell-title p03-small">' + m + '</span><span class="cell-sub">' + (r.bytes ? F.bytes(r.bytes) : '') + '</span></span>' : (r.bytes ? F.bytes(r.bytes) : '<span class="pj-muted">-</span>'); }
  function labelsCell(r) { var l = r.labels || []; return l.slice(0, 2).map(function (x) { return '<span class="pj-label">' + esc(x) + '</span>'; }).join('') + (l.length > 2 ? '<span class="pj-muted" data-tip="' + esc(l.slice(2).join(', ')) + '">+' + (l.length - 2) + '</span>' : ''); }

  // priority 1 = always visible (Nazwa, Typ, Stan, Dodano); when room runs out Etykiety go first, then Rozmiar, Fragmenty, Zmieniono
  var columns = [
    { key: 'name', label: 'Nazwa', flex: 170, ideal: 280, grow: 3, priority: 1, sort: function (r) { return r.name; }, render: nameCell },
    { key: 'type', label: 'Typ', width: 80, priority: 1, sort: function (r) { return typeOf(r).label; }, render: function (r) { return '<span class="p03-type" data-tip="' + esc(typeOf(r).label + (r.ext ? ' ' + r.ext : '')) + '">' + esc(typeOf(r).label + (r.ext ? ' ' + r.ext : '')) + '</span>'; } },
    { key: 'state', label: 'Stan', width: 124, priority: 1, sort: function (r) { return STATE_ORDER[r.state]; }, render: stateCell },
    { key: 'added', label: 'Dodano', width: 88, priority: 1, sort: function (r) { return r.added.at; }, render: addedCell },
    { key: 'changed', label: 'Zmieniono', width: 168, priority: 3, sort: function (r) { return r.changed ? r.changed.at : ''; }, render: changedCell },
    { key: 'size', label: 'Rozmiar', width: 96, priority: 5, align: 'end', sort: function (r) { return r.bytes; }, render: sizeCell },
    { key: 'chunks', label: 'Fragmenty', width: 100, priority: 4, align: 'end', sort: function (r) { return r.chunks; }, render: function (r) { return r.chunks ? F.int(r.chunks) : '<span class="pj-muted">-</span>'; } },
    { key: 'labels', label: 'Etykiety', width: 150, priority: 5, sort: false, render: labelsCell },
    { key: 'conf', label: '', title: 'Poufne', width: 32, priority: 2, align: 'center', sort: function (r) { return r.conf ? 0 : 1; }, render: function (r) { return r.conf ? '<span class="p03-lock" data-tip="Poufne: tylko funkcje z dostępem poufnym, wyłącznie model lokalny">' + icon('lock') + '</span>' : ''; } },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="dane-row" data-ref="item:' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];

  function foot(view, all) {
    var c = { ready: 0, busy: 0, error: 0, skipped: 0 }, bytes = 0;
    all.forEach(function (r) { c[D.stateGroup[r.state]]++; bytes += r.bytes || 0; });
    return (view.length !== all.length ? '<span>Pokazano <b>' + F.int(view.length) + '</b> z ' + F.int(all.length) + '</span><span class="pj-sep-dot"></span>' : '') +
      '<span><b>' + F.int(all.length) + '</b> ' + pl(all.length, 'element', 'elementy', 'elementów') + '</span><span class="pj-sep-dot"></span><span>' + F.int(c.ready) + ' ' + pl(c.ready, 'gotowy', 'gotowe', 'gotowych') + '</span>' +
      '<span class="pj-sep-dot"></span><span>' + c.busy + ' w toku</span><span class="pj-sep-dot"></span><span' + (c.error ? ' class="p03-err"' : '') + '>' + c.error + ' ' + pl(c.error, 'błąd', 'błędy', 'błędów') + '</span>' +
      '<span class="pj-sep-dot"></span><span>' + c.skipped + ' ' + pl(c.skipped, 'pominięty', 'pominięte', 'pominiętych') + '</span><span class="pj-sep-dot"></span><span>' + F.bytes(bytes) + '</span>' +
      '<span class="pj-spacer"></span><span class="p03-hint">' + icon('upload', 'icon-sm') + ' upuść pliki na tabelę, aby dodać</span>';
  }

  var t = PJ.table(hosts.elementy, {
    name: 'dane', label: 'Elementy danych', rows: D.itemsOf(PJ.project().id), columns: columns, selectable: true, foot: foot,
    search: function (r) { return r.name + ' ' + r.from + ' ' + (r.labels || []).join(' '); },
    rowClass: function (r) { return r.state === 'pominiete' ? 'is-muted' : ''; },
    onOpen: function (r) { showItem(r.id); },
    onEnter: function (r) { PJ.openTab({ ref: 'item:' + r.id }); },
    empty: function () { var none = !D.itemsOf(PJ.project().id).length; return '<div class="pj-empty">' + icon('database') + '<b>' + (none ? 'Projekt nie ma jeszcze danych' : 'Nic nie pasuje do filtrów') + '</b><span>' + (none ? 'Dodaj pierwsze dane: pliki, repozytorium, stronę WWW albo notatki. Z nich korzystają Chat, Przeszukaj i Graf.' : 'Zmień filtry albo dodaj pierwsze dane: przeciągnij pliki na tabelę.') + '</span><div class="pj-actions">' + (none ? '' : '<button class="btn btn-sm" type="button" data-p03="clear">Wyczyść filtry</button>') + '<button class="btn btn-primary btn-sm" type="button" data-menu="dane-add">' + icon('upload') + 'Dodaj</button></div></div>'; },
    bulk: [
      { id: 'retry', label: 'Przetwórz ponownie', icon: 'refresh', run: function (rows) { rows.forEach(function (r, i) { process(r, i * 300); }); toast(rows.length + ' ' + pl(rows.length, 'element czeka', 'elementy czekają', 'elementów czeka') + ' na ponowne przetworzenie'); t.clearSelection(); } },
      { id: 'search', label: 'Przeszukaj zaznaczone', icon: 'search-text', run: function (rows) { var ids = rows.filter(searchable).map(function (r) { return r.id; }); t.clearSelection(); if (!ids.length) { toast('Zaznaczone elementy nie mają jeszcze fragmentów', { tone: 'info' }); return; } setScope(ids); setView('szukaj'); focusQuery(); } },
      { id: 'plan', label: 'Przygotuj plan projektu', icon: 'clipboard', run: function (rows) {
        // the plan is read from documents only, and only where the project has the module switched on
        if (PJ.project().modules.indexOf('wymagania') < 0) { toast('Ten projekt nie ma modułu „Wymagania”. Włączysz go w Ustawieniach projektu.', { tone: 'warn', icon: 'clipboard' }); return; }
        var docs = rows.filter(searchable);
        if (!docs.length) { toast('Zaznacz przetworzone dokumenty: PDF, Word albo Excel', { tone: 'warn', icon: 'file-text' }); return; }
        location.href = 'p39-wymagania.html?scene=start&projekt=' + PJ.project().id;
      } },
      { id: 'labels', label: 'Etykiety', icon: 'tag', menu: function (rows) { return labelMenu(rows); } },
      { id: 'conf', label: 'Poufne', icon: 'lock', run: function (rows) { setMany(rows, 'conf', !rows.every(function (r) { return r.conf; }), 'Oznaczono jako poufne', 'Usunięto oznaczenie poufne'); } },
      { id: 'chat', label: 'Wyklucz z Chatu', icon: 'eye-off', run: function (rows) { setMany(rows, 'inChat', false, 'Wykluczono z Chatu'); } },
      { id: 'delete', label: 'Usuń', icon: 'trash', danger: true, run: function (rows) { deleteMany(rows); } }
    ]
  });
  function refreshActive(id) { if (t.active() === id && q('.pj-ctx[data-state="full"]')) showItem(id, { open: false, tab: curTab() }); }
  function setMany(rows, key, value, okText, offText) {
    var before = rows.map(function (r) { return r[key]; });
    rows.forEach(function (r) { r[key] = value; t.update(r.id); refreshActive(r.id); });
    toast((value === false && offText ? offText : okText) + ': ' + rows.length + ' ' + pl(rows.length, 'element', 'elementy', 'elementów'), { undo: function () { rows.forEach(function (r, i) { r[key] = before[i]; t.update(r.id); refreshActive(r.id); }); } });
  }
  function labelMenu(rows) {
    var all = {};
    t.all().forEach(function (r) { (r.labels || []).forEach(function (l) { all[l] = 1; }); });
    return [{ header: 'Dodaj etykietę' }].concat(Object.keys(all).sort().map(function (l) {
      return { label: l, icon: 'tag', checked: rows.every(function (r) { return (r.labels || []).indexOf(l) >= 0; }), run: function () {
        var had = rows.map(function (r) { return r.labels.slice(); });
        var on = !rows.every(function (r) { return r.labels.indexOf(l) >= 0; });
        rows.forEach(function (r) { var at = r.labels.indexOf(l); if (on && at < 0) r.labels.push(l); if (!on && at >= 0) r.labels.splice(at, 1); t.update(r.id); });
        toast((on ? 'Dodano etykietę ' : 'Usunięto etykietę ') + l, { undo: function () { rows.forEach(function (r, i) { r.labels = had[i]; t.update(r.id); }); } });
      } };
    }));
  }

  // ----- deletion: the shared window of effects, then a toast with "Cofnij" and the way to the trash -----
  var stash = {};
  function openTrash() { window.open('p28-kosz.html?projekt=' + PJ.project().id, '_blank'); }
  function dropRows(ids) {
    var keep = t.all().slice();
    ids.forEach(function (id) { delete running[id]; });
    t.setRows(keep.filter(function (r) { return ids.indexOf(r.id) < 0; }));
    if (ids.indexOf(t.active()) >= 0) PJ.ctx(null);
    graphCache = null;
    return function () { t.setRows(keep); graphCache = null; };
  }
  function deleteItem(r) {
    PJ.deleteItemWindow(r, { onConfirm: function () {
      var back = dropRows([r.id]);
      toast('Przeniesiono do kosza: ' + r.name + ' · do ' + trashUntil(), { icon: 'trash', undo: back, action: { label: 'Kosz', run: openTrash } });
    } });
  }
  function deleteMany(rows) {
    if (rows.length === 1) { deleteItem(rows[0]); return; }
    var chunks = 0, facts = 0, cited = 0;
    rows.forEach(function (r) { chunks += r.chunks || 0; facts += r.graphFacts || 0; cited += r.cited || 0; });
    PJ.impactWindow({
      title: 'Przenieść ' + rows.length + ' ' + pl(rows.length, 'element', 'elementy', 'elementów') + ' do kosza?', icon: 'database', name: rows.length + ' ' + pl(rows.length, 'element', 'elementy', 'elementów') + ' danych',
      kicker: esc(rows.slice(0, 3).map(function (r) { return r.name; }).join(', ') + (rows.length > 3 ? ' i ' + (rows.length - 3) + ' innych' : '')),
      gone: [['file', 'Elementy i streszczenia znikają z Danych', 'nie będzie ich w tabeli ani w wynikach Przeszukaj'], ['layers', '<b>' + F.int(chunks) + '</b> ' + pl(chunks, 'fragment', 'fragmenty', 'fragmentów') + ' i ich wektory', 'Chat przestaje z nich korzystać od razu'], ['graph', '<b>' + F.int(facts) + '</b> ' + pl(facts, 'fakt', 'fakty', 'faktów') + ' w grafie', 'encje bez innych źródeł też znikają']],
      stays: [['message', 'Cytowane w <b>' + cited + '</b> ' + pl(cited, 'odpowiedzi', 'odpowiedziach', 'odpowiedziach'), 'przypisy w starych odpowiedziach zostają z dopiskiem „źródło usunięte”'], ['audit', 'Wpis w dzienniku audytu', 'kto i kiedy przeniósł elementy do kosza']],
      undo: 'Elementy czekają ' + D.retention.trash + ' dni w koszu projektu (do ' + trashUntil() + '). Przywrócenie oddaje fragmenty, wektory i graf bez ponownego przetwarzania.',
      confirm: 'Przenieś do kosza',
      onConfirm: function () { var back = dropRows(rows.map(function (r) { return r.id; })); t.clearSelection(); toast('Przeniesiono do kosza: ' + rows.length + ' ' + pl(rows.length, 'element', 'elementy', 'elementów') + ' · do ' + trashUntil(), { icon: 'trash', undo: back, action: { label: 'Kosz', run: openTrash } }); }
    });
  }

  // =============================================================================
  // Processing: Czeka -> odczyt -> fragmenty -> wektory -> graf -> Gotowe, with a phase log per element (200 lines)
  // A job that runs on the server keeps running when the person leaves the screen; its progress is remembered, so tracking
  // resumes where it would be now (PJ.ui 'jobs').
  // =============================================================================
  var running = {}, logs = {}, timer = 0, t0 = Date.now(), tickN = 0;
  function boundsOf(r) { return r.type === 'audio' ? [0, 50, 65, 85] : [0, 25, 50, 75]; }
  function stageOf(r, p) { var b = boundsOf(r), s = 0; for (var i = 0; i < 4; i++) if (p >= b[i]) s = i; return STAGES[s]; }
  function stageFrac(r, p) { var b = boundsOf(r).concat([100]), i = STAGES.indexOf(stageOf(r, p)); return Math.max(0, Math.min(1, (p - b[i]) / (b[i + 1] - b[i]))); }
  function hms(sec) { sec = Math.max(0, Math.round(sec)); return ('0' + Math.floor(sec / 3600) % 24).slice(-2) + ':' + ('0' + Math.floor(sec / 60) % 60).slice(-2) + ':' + ('0' + sec % 60).slice(-2); }
  function nowSec(off) { return 10 * 3600 + 30 * 60 + (Date.now() - t0) / 1000 + (off || 0); }
  function mmss(s) { s = Math.round(s); return Math.floor(s / 60) + ':' + ('0' + s % 60).slice(-2); }
  var WEB_PAGES = ['Start', 'Widok szafy', 'Import OPC', 'Raporty', 'Procedury zmiany', 'Administracja', 'API'];
  function estChunks(r) { return r.chunks || Math.max(4, Math.round((r.pages || 3) * 3.2)); }
  function stageLine(r, stage, f) {
    var n = estChunks(r), k = Math.max(1, Math.round(f * n));
    if (stage === 'odczyt') {
      if (r.type === 'audio') return 'transkrypcja ' + mmss(f * (r.minutes || 30) * 60) + ' / ' + mmss((r.minutes || 30) * 60) + ' (model lokalny)';
      if (r.type === 'web') { var sp = r.sitePages || 7, pg = Math.max(1, Math.round(f * sp)); return 'pobrano stronę ' + pg + '/' + sp + ': ' + WEB_PAGES[pg % WEB_PAGES.length]; }
      if (r.type === 'repo') return 'odczyt plików ' + F.int(Math.max(1, Math.round(f * (r.files || 1)))) + '/' + F.int(r.files || 1) + ' (' + (r.branch || 'main') + ' @ ' + (r.commit || '') + ')';
      if (r.type === 'image' || r.type === 'scan') return 'rozpoznawanie tekstu ' + Math.round(f * 100) + '%';
      if (r.pages) return 'odczyt strony ' + Math.max(1, Math.round(f * r.pages)) + '/' + r.pages;
      return 'odczyt treści ' + Math.round(f * 100) + '%';
    }
    if (stage === 'fragmenty') return 'fragment ' + k + '/' + n + (r.chapters ? ' · # ' + r.chapters[Math.min(r.chapters.length - 1, Math.floor(f * r.chapters.length))] : '');
    if (stage === 'wektory') return 'wektory ' + k + '/' + n + ' (' + EMBED + ')';
    return 'TentaGraf: fragment ' + k + '/' + n + ' - encje i trójki';
  }
  var STAGE_START = { odczyt: 'start: odczyt źródła', fragmenty: 'start: podział według konspektu (rozdziały, punkty, artykuły)', wektory: 'start: wektory znaczenia i słów (BM25)', graf: 'start: TentaGraf (agenci TentaGraf Encje i TentaGraf Trójki, model lokalny)' };
  function pushLog(id, line) { var l = logs[id] = logs[id] || []; l.push(line); if (l.length > 200) l.splice(0, l.length - 200); appendLogDom(id, line); }
  function logLineHtml(l) { return '<span class="p03-log-t">' + l[0] + '</span> <span class="p03-log-ph">[' + esc(l[1]) + ']</span> ' + esc(l[2]); }
  function appendLogDom(id, line) {
    qa('[data-p03-log="' + id + '"]').forEach(function (pre) { var stick = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 8; pre.insertAdjacentHTML('beforeend', '<div>' + logLineHtml(line) + '</div>'); while (pre.children.length > 200) pre.firstChild.remove(); if (stick) pre.scrollTop = pre.scrollHeight; });
  }
  // a job resumed from the data already ran for a while: its log so far, back in time
  function backlog(r) {
    var p0 = r.progress || 0, start = -p0 * 8, lines = [[hms(nowSec(start)), 'kolejka', 'zadanie przetwarzania przyjęte · ' + r.name]];
    for (var p = 0; p < p0; p += Math.max(3, p0 / 14)) {
      var st = stageOf(r, p);
      if (!lines.some(function (l) { return l[1] === st; })) lines.push([hms(nowSec(start + p * 8)), st, STAGE_START[st]]);
      lines.push([hms(nowSec(start + p * 8 + 4)), st, stageLine(r, st, stageFrac(r, p))]);
    }
    logs[r.id] = lines;
  }
  function process(r, delay, o) {
    o = o || {};
    if (!o.resume) { r.state = 'czeka'; r.progress = 0; r.stage = null; r.error = null; logs[r.id] = [[hms(nowSec()), 'kolejka', o.reason || 'zadanie przetwarzania przyjęte']]; }
    running[r.id] = { wait: delay || 0, speed: o.speed || 5 + (r.id.length * 7 + r.name.length) % 6, script: o.script || null, lastP: Math.floor(r.progress || 0), slow: !!o.slow, fresh: r.state === 'czeka', done: o.done };
    t.update(r.id); refreshActive(r.id);
    if (reduce && !o.slow) { finish(r); return; }
    if (!timer) timer = setInterval(tick, 250);
  }
  function finish(r) {
    var job = running[r.id];
    delete running[r.id];
    forgetJob(r.id);
    r.state = 'gotowe'; r.progress = 100; r.stage = null;
    if (!r.chunks) r.chunks = estChunks(r);
    if (!r.graphFacts) r.graphFacts = Math.round(r.chunks * 3);
    if (!r.summary || /czeka|kolejce|trwa/.test(r.summary)) r.summary = r.name.replace(/\.\w+$/, '') + ': element przetworzony. Streszczenie powstało z całego dokumentu.';
    pushLog(r.id, [hms(nowSec()), 'gotowe', F.int(r.chunks) + ' ' + pl(r.chunks, 'fragment', 'fragmenty', 'fragmentów') + ', ' + F.int(r.graphFacts) + ' ' + pl(r.graphFacts, 'fakt', 'fakty', 'faktów') + ' w grafie, streszczenie zapisane']);
    graphCache = null;
    t.update(r.id); refreshActive(r.id);
    if (job && job.done) job.done(r);
  }
  function tick() {
    var ids = Object.keys(running);
    if (!ids.length) { clearInterval(timer); timer = 0; return; }
    tickN++;
    ids.forEach(function (id) {
      var job = running[id], r = t.row(id);
      if (!r) { delete running[id]; return; }
      if (job.wait === Infinity) return;
      if (job.wait > 0) { job.wait -= 250; return; }
      var stageBefore = r.stage;
      if (r.state === 'czeka') { r.state = 'przetwarzanie'; r.progress = r.progress || 0; }
      r.progress = Math.min(100, (r.progress || 0) + job.speed);
      r.stage = stageOf(r, r.progress);
      if (stageBefore !== r.stage) pushLog(id, [hms(nowSec()), r.stage, STAGE_START[r.stage]]);
      if (job.script) { while (job.script.length && job.script[0][0] <= r.progress) { var s = job.script.shift(); pushLog(id, [hms(nowSec()), s[1], s[2]]); } }
      else if (Math.floor(r.progress) !== job.lastP) { job.lastP = Math.floor(r.progress); pushLog(id, [hms(nowSec()), r.stage, stageLine(r, r.stage, stageFrac(r, r.progress))]); }
      if (r.progress >= 100) { finish(r); return; }
      // a slow job of the data changes only its bar and percent in place, so the row (and what is focused in it) stays put
      if (!job.slow || stageBefore !== r.stage || job.fresh) { job.fresh = false; t.update(id); }
      liveProgress(r);
      if (stageBefore !== r.stage) refreshActive(id);
    });
    if (tickN % 8 === 0) saveJobs();
  }
  function liveProgress(r) {
    qa('[data-p03-prog="' + r.id + '"]').forEach(function (i) { i.style.setProperty('--p', (r.progress || 0) / 100); });
    qa('[data-p03-pct="' + r.id + '"]').forEach(function (n) { n.textContent = r.stage + ' · ' + Math.floor(r.progress || 0) + '%'; });
    qa('[data-p03-rowpct="' + r.id + '"]').forEach(function (n) { n.textContent = r.stage + ' ' + Math.floor(r.progress || 0) + '%'; });
  }
  function saveJobs() {
    var out = {};
    Object.keys(running).forEach(function (id) { var r = t.row(id); if (r && running[id].slow) out[id] = { p: r.progress || 0, at: Date.now() }; });
    PJ.ui.set('jobs', out);
  }
  function forgetJob(id) { var j = PJ.ui.get('jobs', {}); if (j[id]) { delete j[id]; PJ.ui.set('jobs', j); } }
  function cancelJob(r) {
    var was = r.state;
    delete running[r.id];
    forgetJob(r.id);
    pushLog(r.id, [hms(nowSec()), 'anulowano', 'przetwarzanie anulowane przez ' + (PJ.me() ? PJ.me().name : 'użytkownika') + '; zapisane fragmenty poprzedniej wersji zostają']);
    if (r.chunks && r.state !== 'czeka' && r.added.at < '2026-12-03') { r.state = 'nieaktualne'; r.stage = null; r.progress = 0; }
    else { r.state = 'blad'; r.stage = null; r.progress = 0; r.error = { text: 'Przetwarzanie anulowane ' + hms(nowSec()).slice(0, 5) + '.', action: 'Przetwórz ponownie', icon: 'refresh' }; }
    t.update(r.id); refreshActive(r.id);
    toast((was === 'czeka' ? 'Usunięto z kolejki: ' : 'Anulowano przetwarzanie: ') + r.name, { tone: 'info', icon: 'stop', action: { label: 'Przetwórz ponownie', run: function () { process(r, 0); } } });
  }
  // jobs of the data: tracking (re)starts on every visit; a job remembered from an earlier visit continues where it would be now
  (function resumeJobs() {
    var saved = PJ.ui.get('jobs', {}), resumed = 0;
    t.all().filter(busy).forEach(function (r) {
      if (saved[r.id]) { r.progress = Math.min(99.9, saved[r.id].p + (Date.now() - saved[r.id].at) / 1000 * 0.4); r.stage = stageOf(r, r.progress); if (r.state === 'czeka') r.state = 'przetwarzanie'; resumed++; }
      backlog(r);
      if (r.state === 'czeka') { pushLog(r.id, [hms(nowSec()), 'kolejka', 'w kolejce: przetwarzane są najwyżej 2 elementy naraz na węźle, potem ten']); running[r.id] = { wait: Infinity, speed: 0 }; return; }
      if (reduce) return;
      process(r, 0, { resume: true, slow: true, speed: 0.1 });
    });
    if (resumed) toast('Wznowiono śledzenie przetwarzania: ' + resumed + ' ' + pl(resumed, 'element', 'elementy', 'elementów'), { tone: 'info', icon: 'hourglass' });
  })();

  // =============================================================================
  // Adding: drop zone, "Dodaj" menu, the "dodawanie" scene
  // =============================================================================
  var dropEl = null, dragDepth = 0;
  function showDrop(text) {
    if (dropEl) return;
    dropEl = doc.createElement('div');
    dropEl.className = 'pj-drop';
    dropEl.innerHTML = icon('upload') + '<b>' + esc(text || 'Upuść pliki, aby dodać do ' + PJ.project().name) + '</b><span>Każdy plik stanie się osobnym elementem; archiwa ZIP zostaną rozpakowane.</span>';
    body.appendChild(dropEl);
  }
  function hideDrop() { if (dropEl) { dropEl.remove(); dropEl = null; } dragDepth = 0; }
  var EXT_TYPE = { pdf: 'pdf', docx: 'docx', doc: 'docx', xlsx: 'xlsx', xls: 'xlsx', csv: 'xlsx', pptx: 'pptx', png: 'image', jpg: 'image', jpeg: 'image', heic: 'image', zip: 'archive', m4a: 'audio', mp3: 'audio', mp4: 'audio', wav: 'audio', yaml: 'api', yml: 'api', md: 'note' };
  var seq = 0;
  function newRow(name, bytes, extra) {
    var ext = (name.split('.').pop() || '').toLowerCase(), type = (extra && extra.type) || EXT_TYPE[ext] || 'file';
    seq++;
    var r = { id: 'n-' + Date.now().toString(36) + '-' + seq, kind: 'item', project: PJ.project().id, name: name, type: type, state: 'czeka', progress: 0, from: 'przesłany plik', added: { at: '2026-12-03', by: D.me }, changed: null,
      bytes: bytes || 0, chunks: 0, labels: [], conf: false, inChat: true, summary: 'Element czeka w kolejce na przetworzenie.', coverage: 100, cited: 0, ext: type === 'file' ? ext.toUpperCase() : undefined };
    for (var k in extra) r[k] = extra[k];
    return r;
  }
  function addRows(rows, label) {
    t.addRows(rows, { top: true, flash: true });
    rows.forEach(function (r, i) { process(r, 400 + i * 700, { reason: 'przesłano ' + (r.bytes ? F.bytes(r.bytes) : 'element') + ' w kawałkach po 512 KiB' }); });
    toast(label || ('Dodano ' + rows.length + ' ' + pl(rows.length, 'plik', 'pliki', 'plików') + ': przetwarzanie w tle'), { undo: function () { removeQuiet(rows); } });
  }
  function removeQuiet(rows) { var ids = {}; rows.forEach(function (r) { ids[r.id] = 1; delete running[r.id]; }); t.setRows(t.all().filter(function (r) { return !ids[r.id]; })); }
  body.addEventListener('dragenter', function (e) { if (!e.dataTransfer || Array.prototype.indexOf.call(e.dataTransfer.types || [], 'Files') < 0) return; e.preventDefault(); if (view !== 'elementy') setView('elementy'); dragDepth++; showDrop(); });
  body.addEventListener('dragover', function (e) { if (dropEl) { e.preventDefault(); e.dataTransfer.dropEffect = 'copy'; } });
  body.addEventListener('dragleave', function () { if (dropEl && --dragDepth <= 0) hideDrop(); });
  body.addEventListener('drop', function (e) {
    if (!dropEl) return;
    e.preventDefault();
    hideDrop();
    var files = Array.prototype.slice.call(e.dataTransfer.files || []);
    if (files.length) addRows(files.map(function (f) { return newRow(f.name, f.size); }));
  });
  PJ.registerMenu('dane-add', function () {
    return [{ header: 'Dodaj do ' + PJ.project().name }].concat([['Pliki', 'upload'], ['Folder', 'folder'], ['Repozytorium', 'repo'], ['Strona WWW', 'globe'], ['Specyfikacja API', 'api'], ['Z Notatek', 'note'], ['Nagranie', 'audio']].map(function (x) {
      return { label: x[0] + '…', icon: x[1], run: function () { PJ.newItem('item', { kind: x[0] }); } };
    })).concat([{ sep: true }, { note: 'Pliki można też upuścić w dowolnym miejscu tabeli.' }]);
  });
  var KIND_TYPE = { Pliki: null, Folder: 'archive', Repozytorium: 'repo', 'Strona WWW': 'web', 'Specyfikacja API': 'api', 'Z Notatek': 'note', Nagranie: 'audio' };
  PJ.on('created', function (d) {
    if (d.kind !== 'item') return;
    d.handled = true;
    var type = KIND_TYPE[d.sub] || undefined;
    if (view !== 'elementy') setView('elementy');
    addRows([newRow(d.title, 0, { type: type, conf: d.conf, from: type === 'web' || type === 'repo' ? d.title : 'przesłany plik' })], 'Dodano: ' + d.title);
  });

  // =============================================================================
  // Row menu and actions of the shared element view
  // =============================================================================
  function rowMenu(r) {
    var ref = 'item:' + r.id, base = PJ.itemMenu(ref).map(function (m) {
      if (m.label === 'Edytuj…') return { label: 'Edytuj…', icon: 'edit', run: function () { editWindow(r); } };
      if (m.label === 'Usuń') return { label: 'Usuń…', icon: 'trash', danger: true, run: function () { deleteItem(r); } };
      return m;
    });
    var own = [];
    if (busy(r)) own.push({ label: r.state === 'czeka' ? 'Usuń z kolejki' : 'Anuluj przetwarzanie', icon: 'stop', run: function () { cancelJob(r); } }, { label: 'Pokaż log przetwarzania', icon: 'terminal', run: function () { showItem(r.id, { tab: 'historia' }); } });
    else own.push({ label: 'Przetwórz ponownie', icon: 'refresh', run: function () { process(r, 0, { reason: 'ponowne przetworzenie na żądanie' }); toast('Ponowne przetwarzanie: ' + r.name); } });
    if (r.type === 'repo' && !busy(r)) own.push({ label: 'Odśwież przyrostowo', icon: 'git-branch', run: function () { refreshRepo(r); } }, { label: 'Pliki repozytorium', icon: 'folder', run: function () { showItem(r.id, { tab: 'pliki' }); } });
    if (r.type === 'api' && ENDPOINTS[r.id]) own.push({ label: 'Endpointy', icon: 'api', run: function () { showItem(r.id, { tab: 'endpointy' }); } });
    if (searchable(r)) own.push({ label: 'Przeszukaj ten element', icon: 'search-text', run: function () { setScope([r.id]); setView('szukaj'); focusQuery(); } });
    own.push({ label: 'Etykiety', icon: 'tag', items: labelMenu([r]) },
      { label: r.conf ? 'Usuń oznaczenie poufne' : 'Oznacz jako poufne', icon: 'lock', run: function () { setMany([r], 'conf', !r.conf, r.conf ? 'Usunięto oznaczenie poufne' : 'Oznaczono jako poufne'); } },
      { label: r.inChat === false ? 'Włącz do Chatu' : 'Wyklucz z Chatu', icon: r.inChat === false ? 'message' : 'eye-off', run: function () { setMany([r], 'inChat', r.inChat === false, 'Włączono do Chatu', 'Wykluczono z Chatu'); } },
      { label: 'Pobierz oryginał', icon: 'download', run: function () { toast('Pobieranie: ' + r.name + ' (' + (r.bytes ? F.bytes(r.bytes) : 'bez pliku') + ')', { icon: 'download' }); } });
    return base.slice(0, 2).concat(own, [{ sep: true }], base.slice(2));
  }
  PJ.registerMenu('dane-row', function (anchor, ref) { var r = t.row(ref.slice(5)); return r ? rowMenu(r) : []; });
  PJ.on('action', function (d) {
    if (!d.ref || d.ref.indexOf('item:') !== 0) return;
    var id = d.ref.slice(5), r = t.row(id);
    if (d.action === 'delete' || d.action === 'archive' || d.action === 'move') {
      if (!r) return;
      stash[id] = t.all().slice();
      t.setRows(t.all().filter(function (x) { return x.id !== id; }));
      if (t.active() === id) PJ.ctx(null);
    } else if (d.action === 'delete-undo' || d.action === 'archive-undo' || d.action === 'move-undo') {
      if (stash[id]) { t.setRows(stash[id]); delete stash[id]; }
    } else if (d.action === 'edit' && r && d.value) { r.name = d.value; t.update(id); refreshActive(id); }
    else if (d.action === 'labels' && r) { t.update(id); }
    else if (d.action === 'retry' && r) { process(r, 0, { reason: 'ponowne przetworzenie na żądanie' }); toast('Ponowne przetwarzanie: ' + r.name); }
    else if (d.action === 'fix' && r && r.error) fixWindow(r);
  });
  function fixWindow(r) {
    if (/anulowane/.test(r.error.text)) { process(r, 0); toast('Ponowne przetwarzanie: ' + r.name); return; }
    var field = r.error.icon === 'key' ? '<label>Hasło do pliku</label><input class="input" type="password" name="secret" autofocus autocomplete="off"><span class="span p03-note">Hasło trafia tylko do odczytu tego pliku i nie jest zapisywane.</span>'
      : r.error.icon === 'lock' ? '<label>Login</label><input class="input" name="user" autofocus autocomplete="off"><label>Hasło lub token</label><input class="input" type="password" name="secret" autocomplete="off"><span class="span p03-note">Poświadczenia zapisują się zaszyfrowane w ustawieniach projektu.</span>'
      : '<span class="span p03-note">Rozpoznawanie tekstu pominie uszkodzoną stronę 7. Pozostałe 8 stron zostanie przetworzonych od nowa.</span>';
    var w = PJ.window({ title: r.error.action, icon: r.error.icon, size: 'sm', body: '<div class="pj-form">' + field + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-fix-ok>' + icon('refresh') + 'Przetwórz</button>',
      onOpen: function (bd) { bd.querySelector('[data-fix-ok]').addEventListener('click', function () { w.close(); process(r, 0, { reason: 'naprawa: ' + r.error.action.toLowerCase() }); toast('Naprawa: ' + r.name + ' wraca do przetwarzania'); }); } });
  }

  // =============================================================================
  // The element view of the context panel, with the tabs of this screen
  // =============================================================================
  function curTab() { var a = q('.pj-ctx .pj-ctx-tab.active'); return a ? a.getAttribute('data-ctx-tab') : null; }
  function showItem(id, o) {
    o = o || {};
    var r = t.row(id) || D.item(id);
    if (!r) return;
    if (t.row(id)) t.activate(id, { open: false });
    var v = PJ.viewOf('item:' + id, { highlight: o.highlight });
    if (!v) return;
    PJ.ctx(augment(v, r), { tab: o.tab, open: o.open });
  }
  // every path to an element (table, links, cards, palette, "Otwórz w karcie") gets the same tabs
  PJ.registerItemTabs(function (v, it) { var r = (t && t.row(it.id)) || it; return augment(v, r); });
  function augment(v, r) {
    if (v._p03) return v;
    var nv = {}, k;
    for (k in v) nv[k] = v[k];
    nv._p03 = true;
    var tabs = [];
    v.tabs.forEach(function (tb) {
      if (tb.id === 'streszczenie' && busy(r)) tabs.push({ id: tb.id, label: tb.label, render: function (host) { var out = tb.render(host); if (typeof out === 'string') host.innerHTML = out; patchBusyBox(host, r); } });
      else if (tb.id === 'podglad' && r.type === 'repo') tabs.push({ id: 'podglad', label: 'Repozytorium', render: function (host) { renderRepo(host, r); } });
      else if (tb.id === 'historia') tabs.push({ id: 'historia', label: 'Historia', n: busy(r) ? Math.floor(r.progress || 0) + '%' : null, render: function (host) { renderHistory(host, r, tb); } });
      else tabs.push(tb);
      if (tb.id === 'podglad' && r.type === 'api') tabs.push({ id: 'endpointy', label: 'Endpointy', n: r.endpoints || null, render: function (host) { renderEndpoints(host, r); } });
      if (tb.id === 'podglad' && r.type === 'repo') tabs.push({ id: 'pliki', label: 'Pliki', n: r.files ? F.int(r.files) : null, render: function (host) { renderFiles(host, r); } });
    });
    nv.tabs = tabs;
    nv.menu = function () { return rowMenu(r); };
    return nv;
  }
  function patchBusyBox(host, r) {
    var use = q('.pj-box use[href="#i-hourglass"]', host), box = use && use.closest('.pj-box');
    if (!box) return;
    var bar = q('.pj-progress i', box);
    if (bar) bar.setAttribute('data-p03-prog', r.id);
    box.insertAdjacentHTML('beforeend', '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p03-tab="historia">' + icon('terminal') + 'Log przetwarzania</button><button class="btn btn-sm" type="button" data-p03-cancel="' + r.id + '">' + icon('stop') + (r.state === 'czeka' ? 'Usuń z kolejki' : 'Anuluj') + '</button></div>');
  }

  // ----- Historia: the running job (phases, progress, live log, Anuluj), versions of the file, events, log of the last run -----
  function lastRunLog(r) {
    if (logs[r.id] && !busy(r)) return logs[r.id];
    var day = r.changed ? r.changed.at.slice(11, 16) || '09:00' : '09:00', base = (+day.slice(0, 2)) * 3600 + (+day.slice(3, 5)) * 60, out = [[hms(base), 'kolejka', 'zadanie przetwarzania przyjęte · ' + r.name]];
    STAGES.forEach(function (st, i) {
      if (st === 'graf' && r.state === 'bez-grafu') { out.push([hms(base + 40 + i * 60), 'graf', 'pominięto: ekstrakcja grafu wyłączona przy tym przebiegu (ustawienie projektu)']); return; }
      out.push([hms(base + 5 + i * 60), st, STAGE_START[st]]);
      out.push([hms(base + 35 + i * 60), st, stageLine(r, st, 0.5)]);
      out.push([hms(base + 58 + i * 60), st, stageLine(r, st, 1)]);
    });
    out.push([hms(base + 260), 'gotowe', F.int(r.chunks || 0) + ' ' + pl(r.chunks || 0, 'fragment', 'fragmenty', 'fragmentów') + ', ' + F.int(r.graphFacts || 0) + ' ' + pl(r.graphFacts || 0, 'fakt', 'fakty', 'faktów') + ' w grafie, streszczenie zapisane']);
    return out;
  }
  function phasesHtml(r) {
    var cur = STAGES.indexOf(r.stage);
    return '<ol class="p03-phases">' + STAGES.map(function (s, i) {
      var st = r.state === 'czeka' ? 'next' : i < cur ? 'done' : i === cur ? 'now' : 'next';
      return '<li class="is-' + st + '">' + icon(st === 'done' ? 'check' : st === 'now' ? 'circle-dot' : 'circle', 'icon-sm') + '<span>' + s + '</span></li>';
    }).join('') + '</ol>';
  }
  function renderHistory(host, r, baseTab) {
    var out = '';
    if (busy(r)) {
      var lines = logs[r.id] || [];
      out += '<section class="pj-box p03-job"><div class="pj-box-title">' + icon('hourglass') + '<span data-p03-pct="' + r.id + '">' + (r.state === 'czeka' ? 'w kolejce' : esc(r.stage) + ' · ' + Math.floor(r.progress || 0) + '%') + '</span><span class="pj-spacer"></span>' +
        '<button class="btn btn-sm" type="button" data-p03-cancel="' + r.id + '">' + icon('stop') + (r.state === 'czeka' ? 'Usuń z kolejki' : 'Anuluj') + '</button></div>' + phasesHtml(r) +
        '<div class="pj-progress p03-job-bar"><i data-p03-prog="' + r.id + '" style="--p:' + ((r.progress || 0) / 100) + '"></i></div>' +
        '<div class="p03-log" data-p03-log="' + r.id + '" role="log" aria-label="Log przetwarzania">' + lines.map(function (l) { return '<div>' + logLineHtml(l) + '</div>'; }).join('') + '</div>' +
        '<div class="p03-note">Przetwarzanie trwa na serwerze także po zamknięciu panelu; po powrocie na ekran śledzenie wznawia się samo. Log: ostatnie 200 linii.</div></section>';
    }
    var vers = versionsOf(r);
    if (vers.length > 1 || fileLike(r)) out += '<section>' + secTitle('Wersje pliku', 'history', vers.length, '<button class="pj-link" type="button" data-p03-edit="' + r.id + '">' + icon('upload', 'icon-sm') + ' Wgraj nową</button>') + vers.map(function (v, i) { return versionRow(r, v, i); }).join('') + '</section>';
    out += '<section>' + secTitle('Zdarzenia', 'clock') + '<div data-p03-events></div></section>';
    if (!busy(r) && r.state !== 'pominiete' && r.state !== 'czeka') {
      var ll = lastRunLog(r);
      out += '<details class="p03-lastlog"><summary>' + icon('terminal', 'icon-sm') + 'Log ostatniego przetwarzania <span class="pj-muted">' + ll.length + ' ' + pl(ll.length, 'linia', 'linie', 'linii') + '</span></summary><div class="p03-log">' + ll.map(function (l) { return '<div>' + logLineHtml(l) + '</div>'; }).join('') + '</div></details>';
    }
    host.innerHTML = out;
    var ev = q('[data-p03-events]', host), base = baseTab.render(ev);
    if (typeof base === 'string') ev.innerHTML = base;
    var pre = q('[data-p03-log="' + r.id + '"]', host);
    if (pre) setTimeout(function () { pre.scrollTop = pre.scrollHeight; }, 0);
  }
  function secTitle(text, ic, n, extra) { return '<div class="pj-sec-title">' + icon(ic) + esc(text) + (n !== undefined && n !== null ? '<span class="n">' + n + '</span>' : '') + '<span class="pj-spacer"></span>' + (extra || '') + '</div>'; }

  // ----- versions of a file (edytuj: "Wgraj nową wersję pliku" with history) -----
  var VERSIONS = {
    'd-spec': [{ v: '1.4', at: '2026-11-20T09:12', by: 'ak', bytes: 12400000, note: 'rozdział 7: wymagania wydajnościowe' }, { v: '1.3', at: '2026-11-14T16:40', by: 'ak', bytes: 12100000, note: 'nowa rola Audytor (rozdział 4)' }, { v: '1.2', at: '2026-11-02T11:05', by: 'mn', bytes: 11800000, note: 'import OPC w paczkach' }]
  };
  function fileLike(r) { return ['pdf', 'docx', 'xlsx', 'pptx', 'image', 'scan', 'file', 'audio', 'archive'].indexOf(r.type) >= 0 && r.from.indexOf('Notatki') < 0; }
  function versionsOf(r) {
    if (!VERSIONS[r.id]) VERSIONS[r.id] = fileLike(r) ? [{ v: '1', at: r.added.at + 'T09:00', by: r.added.by === 'auto' ? null : r.added.by, bytes: r.bytes }] : [];
    return VERSIONS[r.id];
  }
  function versionRow(r, v, i) {
    var p = v.by && D.person(v.by);
    return '<div class="p03-ver' + (i === 0 ? ' is-current' : '') + '"><span class="p03-ver-v">v' + esc(v.v) + '</span><span class="cell-2"><span class="cell-title">' + (v.uploading ? 'wgrywanie…' : F.date(v.at.slice(0, 10)) + ' ' + v.at.slice(11, 16) + ' · ' + esc(p ? p.name : 'automat')) + '</span><span class="cell-sub">' + (v.bytes ? F.bytes(v.bytes) : '') + (v.note ? ' · ' + esc(v.note) : '') + '</span></span>' +
      (i === 0 ? PJ.st(v.pending ? 'info' : 'ok', v.pending ? 'po zapisie' : 'bieżąca') : '<button class="btn btn-sm btn-ghost" type="button" data-p03-restore="' + r.id + ':' + i + '">' + icon('restore') + 'Przywróć</button>') + '</div>';
  }
  function restoreVersion(r, i) {
    var vers = versionsOf(r), was = vers.slice(), v = vers[i];
    vers.splice(i, 1); vers.unshift({ v: v.v, at: '2026-12-03T10:30', by: D.me, bytes: v.bytes, note: 'przywrócona wersja ' + v.v });
    process(r, 0, { reason: 'przywrócono wersję ' + v.v });
    toast('Przywrócono wersję ' + v.v + ': ' + r.name + ' przetwarza się ponownie', { icon: 'restore', undo: function () { VERSIONS[r.id] = was; delete running[r.id]; r.state = 'gotowe'; r.progress = 100; t.update(r.id); refreshActive(r.id); } });
  }

  // ----- Endpointy of an OpenAPI element: method, path, description; filter; CSV export -----
  var EP_RAW = {
    'Urządzenia': [['GET', '/api/v3/devices', 'Lista urządzeń z filtrem po lokalizacji i protokole'], ['POST', '/api/v3/devices', 'Dodanie urządzenia (Modbus, BACnet, SNMP)'], ['GET', '/api/v3/devices/{id}', 'Szczegóły urządzenia'], ['PUT', '/api/v3/devices/{id}', 'Zmiana konfiguracji urządzenia'],
      ['DELETE', '/api/v3/devices/{id}', 'Usunięcie urządzenia'], ['GET', '/api/v3/devices/{id}/points', 'Punkty pomiarowe urządzenia'], ['POST', '/api/v3/devices/{id}/discover', 'Wykrycie punktów pomiarowych'], ['GET', '/api/v3/devices/{id}/protocols', 'Obsługiwane protokoły i ich parametry']],
    'Szafy': [['GET', '/api/v3/racks', 'Lista szaf w serwerowni'], ['POST', '/api/v3/racks', 'Dodanie szafy'], ['GET', '/api/v3/racks/{id}', 'Szczegóły szafy'], ['PUT', '/api/v3/racks/{id}', 'Zmiana szafy'], ['DELETE', '/api/v3/racks/{id}', 'Usunięcie szafy'],
      ['GET', '/api/v3/racks/{id}/power', 'Moc czynna i pozorna szafy (kafelki mocy)'], ['GET', '/api/v3/racks/{id}/layout', 'Rozmieszczenie urządzeń w szafie'], ['PUT', '/api/v3/racks/{id}/layout', 'Zmiana rozmieszczenia urządzeń'], ['GET', '/api/v3/racks/{id}/overlays/top', 'Nakładka Góra szafy']],
    'Pomiary EMI': [['GET', '/api/v3/emi/series', 'Serie pomiarowe w zakresie dat'], ['GET', '/api/v3/emi/series/{id}', 'Jedna seria pomiarowa'], ['GET', '/api/v3/emi/latest', 'Ostatnie odczyty wszystkich punktów'], ['GET', '/api/v3/emi/alarms', 'Aktywne alarmy'],
      ['POST', '/api/v3/emi/alarms/{id}/ack', 'Potwierdzenie alarmu'], ['GET', '/api/v3/emi/rooms/{id}/summary', 'Podsumowanie pomieszczenia'], ['GET', '/api/v3/emi/thresholds', 'Progi alarmowe'], ['PUT', '/api/v3/emi/thresholds/{id}', 'Zmiana progu alarmowego']],
    'Import OPC': [['POST', '/api/v3/import/opc', 'Start importu arkusza OPC (paczki po 50 000 wierszy)'], ['GET', '/api/v3/import/opc/{job}', 'Stan importu i numer ostatniej zapisanej paczki'], ['DELETE', '/api/v3/import/opc/{job}', 'Przerwanie importu'],
      ['GET', '/api/v3/import/opc/{job}/batches', 'Paczki importu z wynikiem'], ['GET', '/api/v3/import/opc/mappings', 'Mapowanie pól OPC na model danych'], ['PUT', '/api/v3/import/opc/mappings', 'Zmiana mapowania pól OPC']],
    'Procedury zmiany': [['GET', '/api/v3/changes', 'Lista procedur zmiany'], ['POST', '/api/v3/changes', 'Nowa procedura zmiany'], ['GET', '/api/v3/changes/{id}', 'Szczegóły procedury zmiany'], ['PUT', '/api/v3/changes/{id}', 'Zmiana procedury przed wysłaniem'],
      ['POST', '/api/v3/changes/{id}/submit', 'Wysłanie do zatwierdzenia'], ['POST', '/api/v3/changes/{id}/approve', 'Zatwierdzenie (dwa wymagane)'], ['POST', '/api/v3/changes/{id}/reject', 'Odrzucenie z powodem'], ['GET', '/api/v3/changes/{id}/history', 'Historia procedury zmiany'], ['GET', '/api/v3/changes/calendar', 'Kalendarz zmian']],
    'Raporty': [['GET', '/api/v3/reports', 'Lista raportów (zakres reports.read)'], ['GET', '/api/v3/reports/{id}', 'Definicja raportu'], ['POST', '/api/v3/reports/{id}/run', 'Uruchomienie raportu'], ['GET', '/api/v3/reports/{id}/runs', 'Przebiegi raportu'],
      ['GET', '/api/v3/reports/runs/{run}', 'Wynik przebiegu w JSON, CSV lub PDF'], ['POST', '/api/v3/reports/export', 'Eksport zbiorczy (zakres reports.export)'], ['GET', '/api/v3/reports/export/{job}', 'Stan eksportu zbiorczego'], ['GET', '/api/v3/reports/templates', 'Szablony raportów']]
  };
  function opId(m, p) { var w = p.replace('/api/v3/', '').split('/').filter(function (s) { return s && s.charAt(0) !== '{'; }); return m.toLowerCase() + w.map(function (s) { return s.charAt(0).toUpperCase() + s.slice(1); }).join(''); }
  var ENDPOINTS = { 'd-openapi': [] };
  Object.keys(EP_RAW).forEach(function (g) { EP_RAW[g].forEach(function (e) { ENDPOINTS['d-openapi'].push({ method: e[0], path: e[1], summary: e[2], tag: g, op: opId(e[0], e[1]) }); }); });
  var epFilter = { q: '', m: '' };
  function renderEndpoints(host, r) {
    var list = ENDPOINTS[r.id];
    if (!list || busy(r)) { host.innerHTML = '<div class="pj-empty">' + icon('api') + '<b>Endpointy pojawią się po przetworzeniu</b><span>Lista powstaje z sekcji paths specyfikacji podczas przetwarzania elementu.</span></div>'; return; }
    host.innerHTML = '<div class="p03-ep-bar"><label class="search-box pj-search p03-ep-q">' + icon('search') + '<input type="text" data-p03-epq placeholder="Ścieżka lub opis" aria-label="Szukaj endpointu" value="' + esc(epFilter.q) + '"></label>' +
      '<div class="p03-ep-m" role="group" aria-label="Metoda">' + ['', 'GET', 'POST', 'PUT', 'DELETE'].map(function (m) { return '<button type="button" class="p03-mchip' + (epFilter.m === m ? ' is-on' : '') + '" data-p03-epm="' + m + '">' + (m || 'Wszystkie') + '</button>'; }).join('') +
      '<span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-p03-csv="' + r.id + '">' + icon('download') + 'Eksport CSV</button></div></div>' +
      '<div class="p03-ep-list" data-p03-eplist></div><div class="p03-ep-foot"><span data-p03-epn></span></div>';
    drawEndpoints(host, r);
  }
  function drawEndpoints(host, r) {
    var list = ENDPOINTS[r.id], qq = PJ.fold(epFilter.q.trim()), groups = {}, shown = 0;
    list.forEach(function (e) {
      if (epFilter.m && e.method !== epFilter.m) return;
      if (qq && PJ.fold(e.path + ' ' + e.summary + ' ' + e.tag).indexOf(qq) < 0) return;
      (groups[e.tag] = groups[e.tag] || []).push(e); shown++;
    });
    q('[data-p03-eplist]', host).innerHTML = Object.keys(groups).map(function (g) {
      return '<div class="p03-ep-g">' + esc(g) + ' <span>' + groups[g].length + '</span></div>' + groups[g].map(function (e) {
        return '<div class="p03-ep"><span class="p03-meth" data-m="' + e.method + '">' + e.method + '</span><span class="cell-2"><span class="p03-ep-path">' + esc(e.path) + '</span><span class="cell-sub">' + esc(e.summary) + '</span></span>' +
          '<button class="pj-icon-btn is-sm p03-ep-copy" type="button" data-copy="' + esc(e.method + ' ' + e.path) + '" data-copy-label="Skopiowano: ' + esc(e.method + ' ' + e.path) + '" aria-label="Kopiuj ' + esc(e.method + ' ' + e.path) + '" data-tip="Kopiuj">' + icon('copy') + '</button></div>';
      }).join('');
    }).join('') || '<div class="pj-empty">' + icon('search') + '<b>Żaden endpoint nie pasuje</b></div>';
    q('[data-p03-epn]', host).textContent = (shown === list.length ? '' : shown + ' z ') + list.length + ' ' + pl(list.length, 'endpoint', 'endpointy', 'endpointów') + ' · OpenAPI 3.1 · ' + (r.from.split(' · ')[1] || 'repozytorium');
  }
  function exportCsv(r) {
    var list = ENDPOINTS[r.id], cell = function (s) { s = String(s); return /[",\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s; };
    var csv = 'method,path,summary,operation_id,tags\n' + list.map(function (e) { return [e.method, e.path, e.summary, e.op, e.tag].map(cell).join(','); }).join('\n') + '\n';
    var a = doc.createElement('a'), url = URL.createObjectURL(new Blob(['\ufeff' + csv], { type: 'text/csv;charset=utf-8' }));
    a.href = url; a.download = 'endpoints-' + r.name.replace(/\.\w+$/, '') + '.csv'; a.setAttribute('data-same-tab', ''); a.hidden = true;
    doc.body.appendChild(a); a.click(); a.remove();
    setTimeout(function () { URL.revokeObjectURL(url); }, 1000);
    toast('Pobrano ' + a.download + ' (' + list.length + ' ' + pl(list.length, 'wiersz', 'wiersze', 'wierszy') + ')', { icon: 'download' });
  }

  // ----- Repozytorium: branch, incremental refresh, the git token (set or clear, never shown) -----
  var repoState = {};
  function repoOf(r) {
    return repoState[r.id] = repoState[r.id] || { token: r.id === 'd-repo' ? { at: '2026-11-12', by: 'jw' } : null, history: r.id === 'd-repo'
      ? [['10:05', 'a3f9c1e', '3 commity · 7 plików zmienionych, 2 usunięte → 9 plików ponownie w indeksie'], ['09:50', '8c21d4b', '1 commit · 2 pliki zmienione → 2 pliki ponownie w indeksie'], ['09:12', '8c21d4b', 'webhook nie doręczony za pierwszym razem, doręczony ponownie 09:13 · bez zmian']]
      : [['10:22', r.commit || '', 'pierwsza synchronizacja w toku']] };
  }
  function renderRepo(host, r) {
    var rs = repoOf(r), tk = rs.token, who = tk && tk.by ? D.person(tk.by) : null;
    host.innerHTML = '<div class="pj-box"><div class="pj-box-title">' + icon('git-branch') + 'Gałąź <span class="pj-key">' + esc(r.branch) + '</span> @ <span class="pj-key">' + esc(r.commit) + '</span></div>' +
      '<div class="pj-box-text">' + esc(r.changed ? r.changed.text + ' · ' + r.changed.schedule : '') + '</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button" data-p03-refresh="' + r.id + '"' + (busy(r) ? ' aria-disabled="true" data-tip="Trwa przetwarzanie repozytorium"' : '') + '>' + icon('refresh') + 'Odśwież przyrostowo</button>' +
      '<button class="btn btn-sm" type="button" data-menu="branch" data-ref="item:' + r.id + '">' + icon('git-branch') + 'Zmień gałąź</button>' +
      '<button class="btn btn-sm btn-ghost" type="button" data-item-retry="' + r.id + '">' + icon('layers') + 'Pełna reindeksacja</button></div>' +
      '<div class="p03-note">Odświeżenie przyrostowe pobiera nowe commity i indeksuje tylko pliki zmienione i usunięte; pełna reindeksacja przetwarza wszystkie ' + F.int(r.files || 0) + ' pliki od nowa.</div></div>' +
      '<section>' + secTitle('Dostęp do repozytorium', 'key') + '<div class="p03-token">' + icon(tk ? 'lock' : 'unlock') + '<span class="cell-2"><span class="cell-title">' + (tk ? 'Token ustawiony' : 'Brak tokenu') + '</span><span class="cell-sub">' +
      (tk ? 'zapisany zaszyfrowany ' + F.date(tk.at) + (who ? ' · ' + esc(who.name) : '') + ' · nie da się go odczytać, można go tylko zastąpić albo wyczyścić' : 'synchronizacja działa tylko dla repozytorium publicznego') + '</span></span></div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p03-token="set" data-ref="' + r.id + '">' + icon('key') + (tk ? 'Ustaw nowy token' : 'Ustaw token') + '</button>' + (tk ? '<button class="btn btn-sm btn-ghost" type="button" data-p03-token="clear" data-ref="' + r.id + '">' + icon('x') + 'Wyczyść token</button>' : '') + '</div></section>' +
      '<section>' + secTitle('Ostatnie odświeżenia', 'history', rs.history.length) + rs.history.map(function (h) { return '<div class="p03-sync"><span class="pj-key">' + h[0] + '</span><span class="pj-key">' + esc(h[1]) + '</span><span>' + esc(h[2]) + '</span></div>'; }).join('') + '</section>' +
      '<div class="p03-note">' + icon('repo', 'icon-sm') + ' Żądania scalenia, gałęzie i przebiegi CI są w module <a class="pj-link" href="p22-repozytoria.html">Repozytoria</a>.</div>';
  }
  function refreshRepo(r) {
    if (busy(r)) return;
    var next = r.id === 'd-repo' ? '5be20d4' : 'b17e0c3', prev = r.commit;
    process(r, 0, { speed: 7, reason: 'odświeżenie przyrostowe ' + r.branch + ' (na żądanie)', script: [
      [4, 'odczyt', 'git fetch ' + r.branch + ': ' + prev + ' → ' + next + ', 2 nowe commity'], [12, 'odczyt', 'zmienione 4 pliki, usunięty 1, nowy 1; pozostałe ' + F.int((r.files || 6) - 6) + ' bez zmian'],
      [30, 'fragmenty', 'usunięto 11 fragmentów usuniętego pliku src/NextApp.Import.Opc/LegacyReader.cs'], [45, 'fragmenty', '5 plików → 38 fragmentów (podział po liniach)'],
      [62, 'wektory', 'wektory 38/38 (' + EMBED + ')'], [85, 'graf', 'TentaGraf: 5 plików, 38 pasaży'], [98, 'graf', 'graf przyrostowo zaktualizowany']],
      done: function () { r.commit = next; r.from = r.from.replace(prev, next); r.changed = { at: '2026-12-03T10:31', text: 'synchronizacja ' + hms(nowSec()).slice(0, 5), schedule: r.changed ? r.changed.schedule : '' }; repoOf(r).history.unshift([hms(nowSec()).slice(0, 5), next, '2 commity · 4 pliki zmienione, 1 usunięty, 1 nowy → 5 plików ponownie w indeksie']); t.update(r.id); refreshActive(r.id); toast('Odświeżono ' + r.name + ': ' + r.branch + ' @ ' + next + ', 5 plików ponownie w indeksie'); } });
    toast('Odświeżanie przyrostowe: ' + r.name, { icon: 'git-branch' });
  }
  function tokenWindow(r) {
    var w = PJ.window({ title: 'Token dostępu do repozytorium', icon: 'key', size: 'sm',
      body: '<div class="pj-form"><label>Repozytorium</label><span class="pj-key">' + esc(r.from.split(' · ')[0]) + '</span><label>Token</label><input class="input" type="password" name="token" autocomplete="off" autofocus placeholder="glpat-…"><span class="span p03-note">Token zapisuje się zaszyfrowany w ustawieniach projektu i służy tylko do synchronizacji. Po zapisaniu nikt go nie odczyta, także Ty: można go tylko zastąpić albo wyczyścić. Wystarczy zakres read_repository.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-tk-ok>' + icon('lock') + 'Zapisz token</button>',
      onOpen: function (bd) {
        q('[data-tk-ok]', bd).addEventListener('click', function () {
          var inp = q('[name="token"]', bd);
          if (!inp.value.trim()) { inp.focus(); toast('Wklej token, żeby go zapisać', { tone: 'info' }); return; }
          var was = repoOf(r).token; repoOf(r).token = { at: '2026-12-03', by: D.me }; w.close(); refreshActive(r.id);
          toast('Token zapisany zaszyfrowany; synchronizacja użyje go przy następnym odświeżeniu', { icon: 'lock', undo: function () { repoOf(r).token = was; refreshActive(r.id); } });
        });
      } });
  }
  function clearToken(r) {
    var w = PJ.window({ title: 'Wyczyścić token?', icon: 'key', size: 'sm',
      body: '<p class="p03-note">Token zostanie usunięty z ustawień projektu i nie da się go przywrócić, bo nikt go nie zna. Synchronizacja prywatnego repozytorium <b>' + esc(r.name) + '</b> przestanie działać, dopóki nie ustawisz nowego tokenu. Indeks i fragmenty zostają.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-tk-clear>' + icon('x') + 'Wyczyść token</button>',
      onOpen: function (bd) { q('[data-tk-clear]', bd).addEventListener('click', function () { repoOf(r).token = null; w.close(); refreshActive(r.id); toast('Token wyczyszczony: ' + r.name, { icon: 'unlock', tone: 'info' }); }); } });
  }

  // ----- Pliki repozytorium: tree, filter, preview in the code editor, copy path, remove from the index -----
  // [name, isDir, filesInIndex, children, taskKey, skipped reason]
  var TREE = {
    'd-repo': [
      ['.gitlab-ci.yml', 0], ['README.md', 0], ['openapi.yaml', 0], ['docs/', 1, 41, [['architektura.md', 0], ['import-opc.md', 0, 0, null, 'NA-231']]], ['deploy/', 1, 12, [['Dockerfile', 0], ['logo.png', 0, 0, null, null, 'obraz bez tekstu']]],
      ['src/', 1, 2914, [
        ['NextApp.Api/', 1, 486, [['Reports/', 1, 26, [['ReportExportController.cs', 0], ['ReportScopeFilter.cs', 0]]], ['Program.cs', 0]]],
        ['NextApp.Import.Opc/', 1, 74, [['OpcImportJob.cs', 0, 0, null, 'NA-231'], ['BatchWriter.cs', 0, 0, null, 'NA-231'], ['OpcFieldMap.cs', 0]]],
        ['NextApp.Rack/', 1, 312], ['NextApp.Emi/', 1, 188], ['NextApp.Web/', 1, 1854, [['package.json', 0], ['wwwroot/', 1, 1712, [['fonts/', 1, 0, [['Manrope.woff2', 0, 0, null, null, 'plik binarny']]]]]]]]],
      ['tests/', 1, 431]],
    'd-repodocs': [['README.md', 0], ['mkdocs.yml', 0], ['docs/', 1, 283]]
  };
  var CODE = {
    '.gitlab-ci.yml': ['stages: [build, test, scan, package]', '', 'variables:', '  DOTNET_VERSION: "10.0"', '', 'build:', '  stage: build', '  image: mcr.microsoft.com/dotnet/sdk:$DOTNET_VERSION', '  script:', '    - dotnet build NextApp.sln -c Release', '', 'test:', '  stage: test', '  script:', '    - dotnet test --logger junit', '', '# SBOM i skany robi TentaFlow (syft, trivy, osv-scanner, gitleaks, semgrep)', 'tentaflow-scan:', '  stage: scan', '  script:', '    - tentaflow-scan --project NA --token "$TENTAFLOW_CI_TOKEN"', '', 'package:', '  stage: package', '  script:', '    - docker build -t registry.solutio.pl/dcim/nextapp:$CI_COMMIT_SHORT_SHA deploy/', '    - cosign sign registry.solutio.pl/dcim/nextapp:$CI_COMMIT_SHORT_SHA'],
    'README.md': ['# NextApp', '', 'DCIM, zarządzanie nieruchomościami i BMS: widok szafy, pomiary EMI, import OPC, procedury zmiany.', '', '## Budowanie', '', '```', 'dotnet build NextApp.sln', 'npm --prefix src/NextApp.Web ci && npm --prefix src/NextApp.Web run build', '```', '', '## Moduły', '', '- Uprawnienia i hasła', '- OMS / Widok szafy', '- Import OPC', '- Procedury zmiany', '- Integracja SDP', '- Dashboard EMI', '- API raportów', '', 'Dokumentacja: docs/ i https://docs.nextapp.solutio.pl'],
    'OpcImportJob.cs': ['namespace NextApp.Import.Opc;', '', '// Import arkusza OPC w paczkach: postęp zapisuje się po każdej paczce,', '// więc przerwany import wznawia się od ostatniej zapisanej paczki (NA-231).', 'public sealed class OpcImportJob', '{', '    private const int BatchSize = 50_000;', '    private readonly BatchWriter _writer;', '    private readonly OpcFieldMap _map;', '', '    public OpcImportJob(BatchWriter writer, OpcFieldMap map)', '    {', '        _writer = writer;', '        _map = map;', '    }', '', '    public async Task<ImportResult> RunAsync(Stream sheet, ImportProgress progress, CancellationToken ct)', '    {', '        var batch = new List<OpcRow>(BatchSize);', '        var saved = progress.LastSavedBatch;', '        await foreach (var row in OpcSheetReader.ReadAsync(sheet, ct))', '        {', '            batch.Add(_map.ToModel(row));', '            if (batch.Count < BatchSize) continue;', '            saved = await _writer.WriteAsync(batch, saved + 1, ct);', '            progress.Save(saved);', '            batch.Clear();', '        }', '        if (batch.Count > 0) saved = await _writer.WriteAsync(batch, saved + 1, ct);', '        return new ImportResult(saved, progress.Rows);', '    }', '}'],
    'BatchWriter.cs': ['namespace NextApp.Import.Opc;', '', '// Jedna transakcja na paczkę zamiast jednej na cały arkusz:', '// przy limicie 2 GB pamięci stary import zatrzymywał się po około 100 tys. wierszy.', 'public sealed class BatchWriter(NextAppDb db)', '{', '    public async Task<int> WriteAsync(IReadOnlyList<OpcRow> rows, int batchNo, CancellationToken ct)', '    {', '        await using var tx = await db.Database.BeginTransactionAsync(ct);', '        db.MeasurementPoints.AddRange(rows.Select(r => r.Point));', '        await db.SaveChangesAsync(ct);', '        await tx.CommitAsync(ct);', '        db.ChangeTracker.Clear();', '        return batchNo;', '    }', '}'],
    'OpcFieldMap.cs': ['namespace NextApp.Import.Opc;', '', '// Załącznik B specyfikacji 2.5: mapowanie pól OPC na model danych NextApp.', 'public sealed class OpcFieldMap', '{', '    public OpcRow ToModel(OpcSheetRow row) => new()', '    {', '        PointId = row.NodeId,', '        DisplayName = row.BrowseName,', '        Value = row.Value,', '        Timestamp = row.SourceTimestamp,', '    };', '}'],
    'ReportExportController.cs': ['namespace NextApp.Api.Reports;', '', '[ApiController]', '[Route("api/v3/reports")]', 'public sealed class ReportExportController(ReportService reports) : ControllerBase', '{', '    // Eksport zbiorczy sprawdza zakres dla każdego raportu osobno (SEC-2026-014).', '    [HttpPost("export")]', '    [ReportScope("reports.export")]', '    public async Task<IActionResult> Export(ExportRequest request, CancellationToken ct)', '    {', '        foreach (var id in request.ReportIds)', '            if (!await reports.CanExportAsync(User, id, ct)) return Forbid();', '        var job = await reports.StartExportAsync(request, ct);', '        return Accepted(new { job = job.Id });', '    }', '}'],
    'ReportScopeFilter.cs': ['namespace NextApp.Api.Reports;', '', '// Filtr zakresu: brak nagłówka zakresu kończy żądanie kodem 403.', 'public sealed class ReportScopeAttribute(string scope) : Attribute, IAuthorizationFilter', '{', '    public void OnAuthorization(AuthorizationFilterContext context)', '    {', '        var scopes = context.HttpContext.User.FindAll("scope").Select(c => c.Value);', '        if (!scopes.Contains(scope)) context.Result = new ForbidResult();', '    }', '}'],
    'Program.cs': ['var builder = WebApplication.CreateBuilder(args);', '', 'builder.Services.AddNextAppDb(builder.Configuration);', 'builder.Services.AddReports();', 'builder.Services.AddOpcImport();', 'builder.Services.AddControllers();', '', 'var app = builder.Build();', 'app.UseAuthentication();', 'app.UseAuthorization();', 'app.MapControllers();', 'app.Run();'],
    'openapi.yaml': ['openapi: 3.1.0', 'info:', '  title: NextApp API', '  version: "3.0"', 'paths:', '  /api/v3/racks:', '    get:', '      tags: [Szafy]', '      summary: Lista szaf w serwerowni', '  /api/v3/racks/{id}/power:', '    get:', '      tags: [Szafy]', '      summary: Moc czynna i pozorna szafy (kafelki mocy)', '  /api/v3/import/opc:', '    post:', '      tags: [Import OPC]', '      summary: Start importu arkusza OPC (paczki po 50 000 wierszy)', '  /api/v3/reports/export:', '    post:', '      tags: [Raporty]', '      summary: Eksport zbiorczy (zakres reports.export)', '      security:', '        - oauth: [reports.export]'],
    'package.json': ['{', '  "name": "nextapp-web",', '  "private": true,', '  "scripts": {', '    "build": "vite build",', '    "test": "vitest run"', '  },', '  "dependencies": {', '    "jquery": "3.7.0"', '  }', '}'],
    'Dockerfile': ['FROM mcr.microsoft.com/dotnet/aspnet:10.0', 'WORKDIR /app', 'COPY publish/ .', 'USER app', 'EXPOSE 8080', 'ENTRYPOINT ["dotnet", "NextApp.Api.dll"]'],
    'architektura.md': ['# Architektura NextApp', '', 'Backend .NET 10 (API, import OPC, procedury zmiany), frontend widoku szafy i dashboardu EMI.', '', '## Import OPC', '', 'Paczki po 50 000 wierszy, jedna transakcja na paczkę, postęp po każdej paczce.', '', '## API raportów', '', 'API raportów jest oddzielone od API administracyjnego.'],
    'import-opc.md': ['# Import OPC', '', 'Arkusze XLSX i CSV z eksportu serwerów OPC UA.', '', '- paczki po 50 000 wierszy', '- import 200 tys. wierszy w mniej niż 6 minut', '- przerwany import wznawia się od ostatniej zapisanej paczki'],
    'mkdocs.yml': ['site_name: NextApp - dokumentacja', 'nav:', '  - Start: index.md', '  - Widok szafy: szafa.md', '  - Import OPC: import-opc.md', '  - Raporty: raporty.md']
  };
  var excluded = {}, openDirs = { 'src/': 1, 'src/NextApp.Import.Opc/': 1, 'src/NextApp.Api/': 1, 'src/NextApp.Api/Reports/': 1 }, fileQuery = '';
  function flatFiles(nodes, prefix, out) {
    nodes.forEach(function (n) { var p = prefix + n[0]; if (n[1] === 1) flatFiles(n[3] || [], p, out); else out.push({ path: p, name: n[0], task: n[4], skip: n[5] }); });
    return out;
  }
  function fileChunks(path) { var c = CODE[path.split('/').pop()]; return c ? Math.max(1, Math.ceil(c.length / 12)) : 0; }
  function fileRowHtml(r, f, depth) {
    var gone = excluded[r.id + ':' + f.path], has = !!CODE[f.name];
    return '<div class="p03-file' + (gone || f.skip ? ' is-muted' : '') + '" style="--d:' + depth + '" data-p03-file="' + esc(f.path) + '" data-repo="' + r.id + '" role="button" tabindex="0" aria-label="Podgląd ' + esc(f.path) + '">' + icon(f.skip ? 'file' : 'file-code') +
      '<span class="cell-2"><span class="cell-title">' + esc(depth < 0 ? f.path : f.name) + '</span>' + (gone ? '<span class="cell-sub">wykluczony z indeksu</span>' : f.skip ? '<span class="cell-sub">pominięty: ' + esc(f.skip) + '</span>' : has ? '<span class="cell-sub">' + fileChunks(f.name) + ' ' + pl(fileChunks(f.name), 'fragment', 'fragmenty', 'fragmentów') + ' · ' + CODE[f.name].length + ' linii</span>' : '') + '</span>' +
      (f.task ? '<button class="pj-key" type="button" data-open-tab="task:' + f.task + '">' + f.task + '</button>' : '') +
      '<span class="p03-file-acts"><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(f.path) + '" data-copy-label="Ścieżka skopiowana" aria-label="Kopiuj ścieżkę ' + esc(f.path) + '" data-tip="Kopiuj ścieżkę">' + icon('copy') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-p03-filemenu="' + esc(f.path) + '" data-repo="' + r.id + '" aria-label="Więcej: ' + esc(f.path) + '" aria-haspopup="menu">' + icon('more') + '</button></span></div>';
  }
  function treeHtml(r, nodes, prefix, depth) {
    return nodes.map(function (n) {
      var p = prefix + n[0];
      if (n[1] !== 1) return fileRowHtml(r, { path: p, name: n[0], task: n[4], skip: n[5] }, depth);
      var open = !!openDirs[p] && n[3];
      return '<div class="p03-file is-dir" style="--d:' + depth + '" data-p03-dir="' + esc(p) + '"' + (n[3] ? '' : ' data-leaf="' + (n[2] || 0) + '"') + ' role="button" tabindex="0" aria-expanded="' + !!open + '">' + icon(open ? 'folder-open' : 'folder') + '<span class="cell-title">' + esc(n[0]) + '</span><span class="pj-muted pj-num">' + F.int(n[2] || 0) + '</span></div>' + (open ? treeHtml(r, n[3], p, depth + 1) : '');
    }).join('');
  }
  function renderFiles(host, r) {
    var tree = TREE[r.id] || [];
    host.innerHTML = '<label class="search-box pj-search p03-fq">' + icon('search') + '<input type="text" data-p03-fq placeholder="Filtruj po ścieżce" aria-label="Filtruj pliki po ścieżce" value="' + esc(fileQuery) + '"></label><div class="p03-files" data-p03-files></div>' +
      '<div class="p03-note">' + F.int(r.files || 0) + ' plików w indeksie · klik w plik otwiera podgląd w edytorze kodu w nowej karcie. Pliki binarne i zależności są pomijane.</div>';
    drawFiles(host, r, tree);
  }
  function drawFiles(host, r, tree) {
    var box = q('[data-p03-files]', host), qq = PJ.fold(fileQuery.trim());
    if (!qq) { box.innerHTML = treeHtml(r, tree, '', 0); return; }
    var hits = flatFiles(tree, '', []).filter(function (f) { return PJ.fold(f.path).indexOf(qq) >= 0; });
    box.innerHTML = hits.map(function (f) { return fileRowHtml(r, f, -1); }).join('') || '<div class="pj-empty">' + icon('search') + '<b>Żadna ścieżka nie pasuje</b></div>';
  }
  function fileMenu(anchor, rid, path) {
    var r = t.row(rid) || D.item(rid);
    PJ.menu(anchor, [{ label: 'Podgląd w edytorze kodu', icon: 'code', run: function () { openCode(r, path); } }, { label: 'Kopiuj ścieżkę', icon: 'copy', run: function () { PJ.copy(path, 'Ścieżka skopiowana'); } },
      { sep: true }, excluded[rid + ':' + path] ? { label: 'Przywróć do indeksu', icon: 'restore', run: function () { delete excluded[rid + ':' + path]; refreshActive(rid); toast('Plik wróci do indeksu przy najbliższym odświeżeniu: ' + path, { icon: 'restore' }); } }
        : { label: 'Usuń z indeksu…', icon: 'trash', danger: true, run: function () { unindex(r, path); } }], { align: 'end' });
  }
  function unindex(r, path) {
    var n = fileChunks(path) || 3;
    PJ.impactWindow({ title: 'Usunąć plik z indeksu?', icon: 'file-code', name: path, kicker: esc(r.name + ' · ' + r.branch + ' @ ' + r.commit),
      gone: [['layers', '<b>' + n + '</b> ' + pl(n, 'fragment', 'fragmenty', 'fragmentów') + ' i ich wektory', 'Chat i Przeszukaj przestają je znajdować'], ['graph', '<b>' + n * 3 + '</b> faktów w grafie', 'TentaGraf projektu ' + esc(PJ.project().name)]],
      stays: [['git-branch', 'Plik w repozytorium', 'TentaFlow niczego nie zmienia w gicie; reguła wykluczenia pomija plik przy kolejnych synchronizacjach'], ['message', 'Przypisy w starych odpowiedziach', 'zostają z dopiskiem „źródło usunięte z indeksu”']],
      undo: 'Cofnij w powiadomieniu albo później: „Przywróć do indeksu” w menu pliku.', confirm: 'Usuń z indeksu',
      onConfirm: function () { excluded[r.id + ':' + path] = 1; refreshActive(r.id); toast('Usunięto z indeksu: ' + path, { icon: 'trash', undo: function () { delete excluded[r.id + ':' + path]; refreshActive(r.id); } }); } });
  }
  var KW = /^(namespace|public|private|sealed|class|const|int|readonly|async|await|return|var|new|foreach|in|if|continue|using|string|void|static|true|false|null)$/;
  function codeLine(s) {
    return s.split(/(\/\/.*$|#.*$|"(?:[^"\\]|\\.)*"|\b[a-z]+\b)/).map(function (part, i) {
      if (i % 2 === 0) return esc(part);
      if (/^(\/\/|#)/.test(part)) return '<span class="c">' + esc(part) + '</span>';
      if (part.charAt(0) === '"') return '<span class="s">' + esc(part) + '</span>';
      return KW.test(part) ? '<span class="k">' + part + '</span>' : esc(part);
    }).join('');
  }
  function openCode(r, path) {
    if (!r) return;
    PJ.openTab({ id: 'code:' + r.id + ':' + path, icon: 'file-code', title: path.split('/').pop(), render: function (host, tab) { renderCode(host, tab.id); } });
  }
  function renderCode(host, id) {
    var parts = id.split(':'), rid = parts[1], path = parts.slice(2).join(':'), r = t.row(rid) || D.item(rid), name = path.split('/').pop(), lines = CODE[name] || ['// ' + path, '// Ten plik nie ma podglądu tekstowego.'];
    var per = 12, gone = excluded[rid + ':' + path];
    host.innerHTML = '<div class="p03-code"><header class="p03-code-head">' + icon('file-code') + '<span class="cell-2"><span class="cell-title">' + esc(path) + '</span><span class="cell-sub">' + esc((r ? r.name + ' · ' + r.branch + ' @ ' + r.commit : '')) + ' · ' + lines.length + ' linii · ' + (gone ? 'wykluczony z indeksu' : Math.ceil(lines.length / per) + ' ' + pl(Math.ceil(lines.length / per), 'fragment', 'fragmenty', 'fragmentów') + ' w indeksie') + '</span></span><span class="pj-spacer"></span>' +
      '<button class="btn btn-sm" type="button" data-copy="' + esc(path) + '" data-copy-label="Ścieżka skopiowana">' + icon('copy') + 'Kopiuj ścieżkę</button><button class="btn btn-sm" type="button" data-copy="' + esc(lines.join('\n')) + '" data-copy-label="Zawartość skopiowana">' + icon('copy') + 'Kopiuj zawartość</button>' +
      (gone ? '' : '<button class="btn btn-sm btn-ghost" type="button" data-p03-unindex="' + esc(rid + ':' + path) + '">' + icon('trash') + 'Usuń z indeksu</button>') + '</header>' +
      '<div class="p03-code-body" tabindex="0" aria-label="Zawartość pliku ' + esc(path) + '">' + lines.map(function (l, i) {
        return (i % per === 0 ? '<div class="p03-code-frag">fragment #' + (i / per + 1) + ' · linie ' + (i + 1) + '-' + Math.min(lines.length, i + per) + '</div>' : '') + '<div class="p03-code-l"><span class="n">' + (i + 1) + '</span><span class="x">' + (codeLine(l) || ' ') + '</span></div>';
      }).join('') + '</div></div>';
  }
  PJ.tabRenderer('code:', function (host, tab) { renderCode(host, tab.id); });

  // =============================================================================
  // Edytuj: name, labels, confidential, in Chat, "Wgraj nową wersję pliku" with history
  // =============================================================================
  function editWindow(r) {
    var labels = (r.labels || []).slice(), conf = !!r.conf, inChat = r.inChat !== false, pending = null, all = {};
    t.all().forEach(function (x) { (x.labels || []).forEach(function (l) { all[l] = (all[l] || 0) + 1; }); });
    var pool = Object.keys(all).sort(function (a, b) { return all[b] - all[a]; }).slice(0, 14);
    labels.forEach(function (l) { if (pool.indexOf(l) < 0) pool.unshift(l); });
    function chipsHtml() { return pool.map(function (l) { var on = labels.indexOf(l) >= 0; return '<button type="button" class="p03-lchip' + (on ? ' is-on' : '') + '" data-lab="' + esc(l) + '" aria-pressed="' + on + '">' + (on ? icon('check', 'icon-sm') : '') + esc(l) + '</button>'; }).join(''); }
    function versHtml() { var vs = (pending ? [pending] : []).concat(versionsOf(r)); return vs.map(function (v, i) { return versionRow(r, v, i); }).join(''); }
    var src = fileLike(r) ? '<div class="span p03-vers"><div class="pj-sec-title">' + icon('history') + 'Wersje pliku<span class="pj-spacer"></span></div><div data-vers>' + versHtml() + '</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-newver>' + icon('upload') + 'Wgraj nową wersję pliku…</button><span class="p03-note">Nowa wersja przetworzy się od nowa; poprzednie zostają w historii i można je przywrócić.</span></div></div>'
      : '<div class="span p03-note">' + icon('refresh', 'icon-sm') + ' Nowe wersje przychodzą ze źródła: ' + esc(r.changed ? r.changed.schedule || r.changed.text : r.from) + '.</div>';
    var w = PJ.window({ title: 'Edytuj element', icon: 'edit',
      body: '<div class="pj-form p03-edit"><label>Nazwa</label><input class="input" name="name" value="' + esc(r.name) + '" autofocus>' +
        '<label>Etykiety</label><div class="p03-lchips" data-labs>' + chipsHtml() + '<input class="input p03-newlab" name="newlab" placeholder="Nowa etykieta, Enter" aria-label="Nowa etykieta"></div>' +
        '<label>Poufne</label><div class="toggle-row"><span class="toggle' + (conf ? ' on' : '') + '" role="switch" tabindex="0" aria-checked="' + conf + '" data-sw="conf" aria-label="Poufne"></span><span>Tylko funkcje z dostępem poufnym; przetwarza wyłącznie model lokalny</span></div>' +
        '<label>Chat</label><div class="toggle-row"><span class="toggle' + (inChat ? ' on' : '') + '" role="switch" tabindex="0" aria-checked="' + inChat + '" data-sw="chat" aria-label="W zakresie Chatu"></span><span>W zakresie Chatu i Przeszukaj</span></div>' + src + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ed-ok>' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        var labsEl = q('[data-labs]', bd), newlab = q('[name="newlab"]', bd);
        function redrawLabs() { qa('.p03-lchip', labsEl).forEach(function (n) { n.remove(); }); newlab.insertAdjacentHTML('beforebegin', chipsHtml()); }
        labsEl.addEventListener('click', function (e) { var b = e.target.closest('[data-lab]'); if (!b) return; var l = b.getAttribute('data-lab'), at = labels.indexOf(l); if (at >= 0) labels.splice(at, 1); else labels.push(l); redrawLabs(); });
        newlab.addEventListener('keydown', function (e) { if (e.key !== 'Enter') return; e.preventDefault(); var l = newlab.value.trim().toLowerCase(); if (!l) return; if (pool.indexOf(l) < 0) pool.push(l); if (labels.indexOf(l) < 0) labels.push(l); newlab.value = ''; redrawLabs(); });
        qa('[data-sw]', bd).forEach(function (s) {
          function flip() { var on = !s.classList.contains('on'); s.classList.toggle('on', on); s.setAttribute('aria-checked', on); if (s.getAttribute('data-sw') === 'conf') conf = on; else inChat = on; }
          s.addEventListener('click', flip); s.addEventListener('keydown', function (e) { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); flip(); } });
        });
        var nv = q('[data-newver]', bd);
        if (nv) nv.addEventListener('click', function () {
          if (pending) { toast('Nowa wersja już czeka na zapis', { tone: 'info' }); return; }
          var cur = versionsOf(r)[0], next = /^\d+\.\d+$/.test(cur.v) ? cur.v.split('.')[0] + '.' + (+cur.v.split('.')[1] + 1) : String(+cur.v + 1);
          pending = { v: next, at: '2026-12-03T10:31', by: D.me, bytes: Math.round((r.bytes || 200000) * 1.03), uploading: true, pending: true };
          q('[data-vers]', bd).innerHTML = versHtml();
          setTimeout(function () { if (!pending) return; pending.uploading = false; pending.note = 'wgrana, przetworzy się po zapisie'; var vs = q('[data-vers]', bd); if (vs) vs.innerHTML = versHtml(); }, reduce ? 0 : 900);
        });
        q('[data-ed-ok]', bd).addEventListener('click', function () {
          var name = q('[name="name"]', bd).value.trim() || r.name, before = { name: r.name, labels: r.labels.slice(), conf: r.conf, inChat: r.inChat, vers: versionsOf(r).slice(), state: r.state, progress: r.progress };
          var changes = [];
          if (name !== r.name) changes.push('nazwa'); if (labels.join() !== r.labels.join()) changes.push('etykiety'); if (conf !== !!r.conf) changes.push('poufne'); if (inChat !== (r.inChat !== false)) changes.push('Chat');
          r.name = name; r.labels = labels.slice(); r.conf = conf; r.inChat = inChat;
          if (pending) { pending.uploading = false; delete pending.pending; pending.note = 'nowa wersja'; VERSIONS[r.id] = [pending].concat(versionsOf(r)); r.bytes = pending.bytes; changes.push('nowa wersja v' + pending.v); process(r, 300, { reason: 'nowa wersja pliku v' + pending.v + ' (' + F.bytes(pending.bytes) + ')' }); }
          w.close(); t.update(r.id); refreshActive(r.id);
          if (!changes.length) { toast('Bez zmian', { tone: 'info' }); return; }
          toast('Zapisano: ' + changes.join(', ') + (pending ? '. Poprzednia wersja jest w historii' : ''), { undo: function () { delete running[r.id]; r.name = before.name; r.labels = before.labels; r.conf = before.conf; r.inChat = before.inChat; VERSIONS[r.id] = before.vers; r.state = before.state; r.progress = before.progress; t.update(r.id); refreshActive(r.id); } });
        });
      } });
    return w;
  }

  // =============================================================================
  // View switch: Elementy | Przeszukaj | Graf (one segmented in the toolbar)
  // =============================================================================
  var VIEW_OF_SCENE = { szukaj: 'szukaj', graf: 'graf' };
  var view = explicitScene ? (VIEW_OF_SCENE[sc.scene] || 'elementy') : PJ.ui.get('view', 'elementy');
  function setView(v) {
    view = v;
    PJ.ui.set('view', v);
    qa('[data-p03-set]').forEach(function (b) { var on = b.getAttribute('data-p03-set') === v; b.classList.toggle('active', on); b.setAttribute('aria-pressed', on); });
    qa('[data-p03-tb]').forEach(function (n) { n.hidden = n.getAttribute('data-p03-tb') !== v; });
    Object.keys(hosts).forEach(function (k) { hosts[k].hidden = k !== v; });
    if (v === 'elementy') t.fit();
    if (v === 'szukaj') renderSearch();
    if (v === 'graf') renderGraph();
  }
  qa('[data-p03-set]').forEach(function (b) { b.setAttribute('data-tip', { elementy: 'Tabela elementów', szukaj: 'Przeszukaj treść fragmentów', graf: 'Graf wiedzy TentaGraf' }[b.getAttribute('data-p03-set')]); });

  // =============================================================================
  // Przeszukaj: question, elements in scope as chips, hits (score, fragment, place), preview and the element
  // =============================================================================
  var search = { q: '', scope: [], hits: null };
  var fragCache = {};
  function searchable(r) { return (r.chunks || 0) > 0 && r.state !== 'pominiete' && r.state !== 'blad'; }
  function fragmentsOf(r) {
    if (fragCache[r.id]) return fragCache[r.id];
    var v = PJ.viewOf('item:' + r.id), tb = v && v.tabs.filter(function (x) { return x.id === 'fragmenty'; })[0], host = doc.createElement('div'), out = [];
    if (tb) { var res = tb.render(host); if (typeof res === 'string') host.innerHTML = res; }
    qa('[data-frag]', host).forEach(function (n) { out.push({ i: +n.getAttribute('data-frag'), where: (q('.pj-sec-title', n) || {}).textContent || '', text: (q('.pj-box-text', n) || {}).textContent || '' }); });
    return fragCache[r.id] = out;
  }
  var STOP = { jak: 1, jaki: 1, jakie: 1, czy: 1, sie: 1, ktore: 1, ktory: 1, dla: 1, przez: 1, oraz: 1, jest: 1, sa: 1, the: 1, co: 1, w: 1, z: 1, na: 1, do: 1, i: 1, o: 1, po: 1, od: 1 };
  function stems(text) { return PJ.fold(text).split(/[^a-z0-9.]+/).filter(function (w) { return w.length > 2 && !STOP[w]; }).map(function (w) { return w.replace(/\.$/, '').slice(0, Math.max(4, w.length - 2)); }); }
  function runSearch(text) {
    search.q = (text || '').trim();
    PJ.ui.set('search', { q: search.q, scope: search.scope });
    if (!search.q) { search.hits = null; renderSearch(); focusQuery(); return; }
    var words = stems(search.q), hits = [];
    var pool = t.all().filter(function (r) { return searchable(r) && (!search.scope.length || search.scope.indexOf(r.id) >= 0); });
    pool.forEach(function (r) {
      var nameF = PJ.fold(r.name);
      fragmentsOf(r).forEach(function (f) {
        var hay = PJ.fold(f.where + ' ' + f.text), m = words.filter(function (w) { return hay.indexOf(w) >= 0; }).length;
        if (!m || !words.length) return;
        var score = 0.4 + 0.52 * (m / words.length) + (words.some(function (w) { return nameF.indexOf(w) >= 0; }) ? 0.04 : 0) - ((f.i * 7 + r.id.length) % 5) * 0.008;
        hits.push({ r: r, f: f, score: Math.min(0.98, score) });
      });
    });
    hits.sort(function (a, b) { return b.score - a.score; });
    search.hits = hits.slice(0, 20);
    search.total = hits.length;
    renderSearch();
  }
  function marked(text, words) {
    var f = PJ.fold(text), pos = [];
    words.forEach(function (w) { var i = f.indexOf(w); while (i >= 0) { for (var k = 0; k < w.length; k++) pos.push(i + k); i = f.indexOf(w, i + w.length); } });
    return PJ.highlight(text, pos);
  }
  function scopeChipsHtml() {
    var ids = search.scope, items = ids.map(function (id) { return t.row(id); }).filter(Boolean);
    if (!items.length) return '<button class="pj-fchip" type="button" data-p03-scopeadd aria-haspopup="menu">' + icon('database') + 'Wszystkie elementy' + icon('chevron-d') + '</button>';
    return items.slice(0, 2).map(function (r) { return '<span class="pj-fchip is-on p03-schip" data-tip="' + esc(r.name) + '">' + icon(typeOf(r).icon) + '<b>' + esc(r.name) + '</b><button class="pj-fchip-x" type="button" data-p03-unscope="' + r.id + '" aria-label="Usuń z zakresu: ' + esc(r.name) + '">' + icon('x') + '</button></span>'; }).join('') +
      (items.length > 2 ? '<button class="pj-fchip is-on" type="button" data-p03-scopeadd aria-haspopup="menu">+' + (items.length - 2) + '</button>' : '') +
      '<button class="pj-fchip is-add" type="button" data-p03-scopeadd aria-haspopup="menu">' + icon('plus') + 'Element</button>';
  }
  function setScope(ids) { search.scope = ids.slice(); PJ.ui.set('search', { q: search.q, scope: search.scope }); q('[data-p03="scope"]').innerHTML = scopeChipsHtml(); if (search.q) runSearch(search.q); }
  function scopeMenu(anchor) {
    var list = t.all().filter(searchable).sort(function (a, b) { return (b.generated ? 0 : 1) - (a.generated ? 0 : 1) || (b.cited || 0) - (a.cited || 0); });
    var extra = search.scope.map(function (id) { return t.row(id); }).filter(function (r) { return r && list.slice(0, 14).indexOf(r) < 0; });
    PJ.menu(anchor, [{ header: 'Szukaj tylko w' }, { label: 'Wszystkie elementy', icon: 'database', checked: !search.scope.length, run: function () { setScope([]); } }, { sep: true }]
      .concat(extra.concat(list.slice(0, 14)).map(function (r) { return { label: r.name, icon: typeOf(r).icon, end: F.int(r.chunks), checked: search.scope.indexOf(r.id) >= 0, keepOpen: true, run: function () { var s = search.scope.slice(), at = s.indexOf(r.id); if (at >= 0) s.splice(at, 1); else s.push(r.id); setScope(s); } }; }))
      .concat([{ sep: true }, { note: 'Inne elementy: zaznacz je w widoku Elementy i wybierz „Przeszukaj zaznaczone”.' }]), { align: 'start' });
  }
  function renderSearch() {
    var host = hosts.szukaj, inp = q('[data-p03="q"]');
    if (inp && inp.value !== search.q && doc.activeElement !== inp) inp.value = search.q;
    q('[data-p03="scope"]').innerHTML = scopeChipsHtml();
    if (search.hits === null) {
      host.innerHTML = '<div class="p03-scroll"><div class="pj-empty p03-sempty">' + icon('search-text') + '<b>Przeszukaj treść danych ' + esc(PJ.project().name) + '</b><span>Wynik to fragment z miejscem w dokumencie i trafnością po reranku. Te same fragmenty widzi Chat. Klik otwiera fragment w panelu elementu.</span><div class="pj-actions">' +
        ['limity importu OPC', 'zakres reports.export', 'rola Audytor'].map(function (s) { return '<button class="btn btn-sm" type="button" data-p03-ask="' + esc(s) + '">' + esc(s) + '</button>'; }).join('') + '</div></div></div>';
      return;
    }
    var words = stems(search.q), inScope = search.scope.length ? search.scope.length + ' ' + pl(search.scope.length, 'elemencie', 'elementach', 'elementach') : 'wszystkich elementach';
    host.innerHTML = '<div class="p03-scroll"><div class="p03-hits"><div class="p03-hits-head"><b>' + search.hits.length + '</b> ' + pl(search.hits.length, 'wynik', 'wyniki', 'wyników') + (search.total > search.hits.length ? ' z ' + search.total : '') + ' dla „' + esc(search.q) + '” w ' + inScope +
      '<span class="pj-spacer"></span><span class="pj-muted" data-tip-wide data-tip="Ta sama ścieżka co w Chacie: osadzenie zapytania, wyszukiwanie po znaczeniu i po słowach (BM25), TentaGraf, rerank. Trafność to wynik rerankera (0-1).">' + icon('info', 'icon-sm') + ' znaczenie + słowa' + (graphOn() ? ' + TentaGraf' : '') + ' · rerank</span></div>' +
      (search.hits.length ? search.hits.map(function (h, k) {
        return '<article class="p03-hit"><div class="p03-hit-head"><span class="cell-ico" data-it="' + h.r.type + '">' + icon(typeOf(h.r).icon) + '</span><span class="cell-2"><button class="p03-hit-name" type="button" data-p03-hit="' + k + '" data-peek="item:' + h.r.id + '">' + esc(h.r.name) + (h.r.conf ? ' ' + icon('lock', 'icon-sm') : '') + '</button>' +
          '<span class="cell-sub">' + (/^fragment \d+$/.test(h.f.where) ? '' : esc(h.f.where) + ' · ') + 'fragment #' + (h.f.i + 1) + '</span></span><span class="p03-score" data-tip="Trafność po reranku">' + h.score.toFixed(2).replace('.', ',') + '</span></div>' +
          '<p class="p03-hit-text">' + marked(h.f.text, words) + '</p><div class="p03-hit-acts"><button class="btn btn-sm" type="button" data-p03-hit="' + k + '">' + icon('eye') + 'Podgląd fragmentu</button><button class="btn btn-sm btn-ghost" type="button" data-p03-hitrow="' + h.r.id + '">' + icon('list') + 'Pokaż w tabeli</button>' +
          '<button class="btn btn-sm btn-ghost" type="button" data-open-tab="item:' + h.r.id + '">' + icon('external') + 'Otwórz element</button></div></article>';
      }).join('') : '<div class="pj-empty">' + icon('search') + '<b>Nic nie znaleziono</b><span>Spróbuj innych słów albo poszerz zakres do wszystkich elementów.</span>' + (search.scope.length ? '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p03-unscope="*">Szukaj we wszystkich</button></div>' : '') + '</div>') + '</div></div>';
    PJ.hydrate(host);
  }
  function focusQuery() { var i = q('[data-p03="q"]'); if (i) setTimeout(function () { i.focus(); }, 0); }
  (function () { var s = PJ.ui.get('search', null); if (s) { search.q = s.q || ''; search.scope = (s.scope || []).filter(function (id) { return !!t.row(id); }); } })();
  q('[data-p03="q"]').addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); runSearch(e.target.value); } });

  // =============================================================================
  // Graf: TentaGraf of the project - status, build actions with a cost estimate, relations and entities (first 2000)
  // =============================================================================
  var GRAPH_LIMIT = 2000, graphCache = null, graphJob = null, graphFailed = [], graphStale = false, gmode = PJ.ui.get('gmode', 'rel');
  function graphOn() { return true; }
  function graphStatus() {
    var rows = t.all(), eligible = rows.filter(function (r) { return (r.chunks || 0) > 0 && D.stateGroup[r.state] === 'ready'; });
    var withG = eligible.filter(function (r) { return r.state !== 'bez-grafu' && graphFailed.indexOf(r.id) < 0; }), missing = eligible.filter(function (r) { return r.state === 'bez-grafu'; });
    var failed = graphFailed.map(function (id) { return t.row(id); }).filter(Boolean);
    var passages = 0, facts = 0;
    withG.forEach(function (r) { passages += r.chunks || 0; facts += D.graphFactsOf(r); });
    var entities = Math.round(facts * 0.31), synonyms = Math.round(entities * 0.09), sum = function (l) { return l.reduce(function (s, r) { return s + (r.chunks || 0); }, 0); };
    var state = graphJob ? 'building' : graphStale ? 'stale' : failed.length ? 'failed' : missing.length ? 'incomplete' : 'ready';
    return { state: state, eligible: eligible.length, ready: withG.length, missing: missing, failed: failed, missingFragments: sum(missing), failedFragments: sum(failed), passages: passages, facts: facts, entities: entities, synonyms: synonyms,
      busy: rows.filter(function (r) { return busy(r); }).length, reembed: passages + entities + facts, readiness: eligible.length ? Math.floor(withG.length / eligible.length * 100) : 100 };
  }
  var TG_STATE = { ready: ['ok', 'Gotowy'], incomplete: ['warn', 'Niepełny'], stale: ['warn', 'Wektory do przeliczenia'], building: ['info busy', 'W budowie'], failed: ['bad', 'Błędy budowy'] };
  // relations: curated facts of the story first, then facts derived from the modules, labels and elements (deterministic)
  var CURATED = [['Import OPC', 'dzieli na paczki', '50 000 wierszy', 'd-spec', 0], ['Import OPC', 'zapisuje postęp', 'po każdej paczce', 'd-spec', 0], ['Import 200 tys. wierszy', 'trwa krócej niż', '6 minut', 'd-spec', 1], ['Rola Audytor', 'ma dostęp', 'tylko do odczytu', 'd-spec', 3],
    ['Eksport raportów', 'wymaga zakresu', 'reports.export', 'd-spec', 3], ['Widok szafy', 'odświeża się w', 'poniżej 2 s', 'd-spec', 5], ['Procedura zmiany', 'wymaga', 'dwóch zatwierdzeń', 'd-spec', 4], ['Kafelki mocy', 'odświeżają się co', '30 sekund', 'd-spec', 2],
    ['NodeId', 'mapuje się na', 'identyfikator punktu pomiarowego', 'd-spec', 7], ['BrowseName', 'mapuje się na', 'nazwę wyświetlaną urządzenia', 'd-spec', 7], ['API raportów v3', 'zwraca raport w', 'JSON, CSV lub PDF', 'd-spec', 6],
    ['Obecny import', 'zatrzymuje się po', 'około 100 tys. wierszy', 'd-arch', 3], ['API raportów', 'oddzielone od', 'API administracyjnego', 'd-arch', 2], ['Pipeline', 'podpisuje obrazy', 'cosign', 'd-arch', 2],
    ['Energetyka Centrum', 'przyjęła obejście', 'import w paczkach po 50 tys.', 'd-meet-ec', 0], ['Energetyka Centrum', 'pyta o', 'wcześniejsze wydanie dla linii 2.4', 'd-meet-ec', 1], ['Szkolenia administratorów', 'odbędą się', '08.12', 'd-meet-ec', 2],
    ['Plan Premium 24/7', 'ma cel', '95% zgłoszeń P1-P2 w terminie', 'd-sla-annex', 1], ['Kredyt SLA', 'wynosi', '5% opłaty miesięcznej', 'd-sla-annex', 1], ['Polityka CVD', 'podaje adres', 'security@solutio.pl', 'd-cvd', 0],
    ['Model zagrożeń', 'wskazuje ryzyko', 'brak sprawdzenia reports.export', 'd-threat', 1], ['Reguła WAF', 'blokuje', 'eksport bez nagłówka zakresu', 'd-threat', 2], ['ASVS L2', 'spełnione', '236 z 286 wymagań', 'd-asvs', 1], ['Pentest 2.4', 'znalazł', '9 znalezisk', 'd-pentest', 1],
    ['openapi.yaml', 'opisuje', '48 endpointów', 'd-openapi', 0], ['Endpointy raportów', 'wymagają zakresu', 'reports.read', 'd-openapi', 1]];
  var PREDS = [['opisany w', 'doc'], ['dotyczy modułu', 'mod'], ['wymaga uprawnienia', 'scope'], ['używa protokołu', 'proto'], ['ma wymaganie', 'req'], ['zależy od', 'mod'], ['testowany w', 'round']];
  var OBJ = { scope: ['reports.read', 'reports.export', 'racks.write', 'import.run', 'changes.approve', 'emi.read', 'devices.write'], proto: ['Modbus', 'BACnet', 'SNMP', 'OPC UA'], req: ['czas odpowiedzi poniżej 2 s', 'zapis audytu każdej zmiany', 'obsługa 50 użytkowników naraz', 'polskie znaki w eksporcie CSV', 'eksport do PDF', 'paczki po 50 000 wierszy'], round: ['runda 2.5.0-rc.2', 'runda 2.4.3', 'testy regresji 2.5'] };
  var MODS = ['Uprawnienia i hasła', 'Widok szafy', 'Import OPC', 'Procedury zmiany', 'Integracja SDP', 'Dashboard EMI', 'API raportów'];
  var CONCEPTS = ['Kafelki mocy', 'Nakładka Góra szafy', 'Rola Audytor', 'Eksport raportów', 'Punkt pomiarowy', 'Alarm EMI', 'Szafa', 'Urządzenie PDU', 'Procedura zmiany', 'Kalendarz zmian', 'Mapowanie pól OPC', 'Raport zmian w szafach', 'Próg alarmowy', 'Paczka importu', 'Hasło użytkownika', 'Sesja użytkownika', 'Serwerownia B', 'Integracja SDP v2'];
  function buildGraph() {
    var rows = t.all(), src = rows.filter(function (r) { return (r.chunks || 0) > 0 && D.stateGroup[r.state] === 'ready' && r.state !== 'bez-grafu' && graphFailed.indexOf(r.id) < 0; });
    if (!src.length) return { rel: [], ent: [] };
    var seen = {}, rel = [], rnd = D.rng ? D.rng(77) : Math.random;
    function add(s, p, o, item, frag) { var key = s + '|' + p + '|' + o; if (seen[key] || rel.length >= GRAPH_LIMIT) return; seen[key] = 1; rel.push({ id: 'r' + rel.length, s: s, p: p, o: o, item: item, frag: frag }); }
    CURATED.forEach(function (c) { if (t.row(c[3]) && src.indexOf(t.row(c[3])) >= 0) add(c[0], c[1], c[2], c[3], c[4]); });
    var subjects = MODS.concat(CONCEPTS), guard = 0;
    while (rel.length < GRAPH_LIMIT && guard++ < 30000) {
      var s = subjects[Math.floor(rnd() * subjects.length)], pr = PREDS[Math.floor(rnd() * PREDS.length)], it = src[Math.floor(rnd() * src.length)], o;
      if (pr[1] === 'doc') o = it.name.replace(/\.\w+$/, '');
      else if (pr[1] === 'mod') { o = MODS[Math.floor(rnd() * MODS.length)]; if (o === s) continue; }
      else o = OBJ[pr[1]][Math.floor(rnd() * OBJ[pr[1]].length)];
      add(s, pr[0], o, it.id, Math.floor(rnd() * 4));
    }
    var ent = {}, e;
    rel.forEach(function (x) { [x.s, x.o].forEach(function (n) { e = ent[n] = ent[n] || { id: 'e' + Object.keys(ent).length, name: n, deg: 0, files: {}, kind: MODS.indexOf(n) >= 0 ? 'moduł' : OBJ.scope.indexOf(n) >= 0 ? 'uprawnienie' : OBJ.proto.indexOf(n) >= 0 ? 'protokół' : 'pojęcie' }; e.deg++; e.files[x.item] = 1; }); });
    var entList = Object.keys(ent).map(function (k) { var x = ent[k]; x.nfiles = Object.keys(x.files).length; return x; }).sort(function (a, b) { return b.deg - a.deg || (a.name < b.name ? -1 : 1); });
    return { rel: rel, ent: entList };
  }
  function graph() { return graphCache = graphCache || buildGraph(); }
  var gtRel = null, gtEnt = null;
  function costLine(kind, s) {
    if (kind === 'missing') return 'Do ' + F.int(s.missingFragments * 2) + ' wywołań modelu dla ' + F.int(s.missingFragments) + ' fragmentów z ' + s.missing.length + ' ' + pl(s.missing.length, 'pliku', 'plików', 'plików') + '; fragmenty znane z wcześniejszej budowy nic nie kosztują.';
    if (kind === 'failed') return s.failed.length ? 'Do ' + F.int(s.failedFragments * 2) + ' wywołań modelu dla ' + F.int(s.failedFragments) + ' fragmentów z ' + s.failed.length + ' ' + pl(s.failed.length, 'pliku', 'plików', 'plików') + '.' : 'Brak plików z nieudaną budową grafu.';
    return 'Bez wywołań modelu językowego: ' + F.int(s.reembed) + ' tekstów (pasaże, encje, fakty) do przeliczenia modelem ' + EMBED + '.';
  }
  function graphCard(s) {
    var stt = TG_STATE[s.state], hints = [];
    if (s.missing.length) hints.push(s.missing.length + ' ' + pl(s.missing.length, 'plik nie ma', 'pliki nie mają', 'plików nie ma') + ' grafu (zaindeksowane bez ekstrakcji).');
    if (s.failed.length) hints.push('Budowa grafu nie powiodła się dla ' + s.failed.length + ' ' + pl(s.failed.length, 'pliku', 'plików', 'plików') + '; pliki są nadal wyszukiwane po treści.');
    if (s.state === 'stale') hints.push('Wektory grafu liczone innym modelem embeddingów niż obecny: do przeliczenia graf nie jest używany w wyszukiwaniu.');
    if (s.busy) hints.push(s.busy + ' ' + pl(s.busy, 'element jest', 'elementy są', 'elementów jest') + ' w przetwarzaniu; ich graf dojdzie po zakończeniu.');
    var dis = function (why) { return why ? ' aria-disabled="true" data-tip="' + esc(why) + '"' : ''; };
    var act = function (id, ic, label, why) { return '<div class="p03-tg-act"><button class="btn btn-sm' + (id === 'missing' ? ' btn-primary' : '') + '" type="button" data-p03-tg="' + id + '"' + dis(why) + '>' + icon(ic) + label + '</button><span>' + esc(costLine(id, s)) + '</span></div>'; };
    var building = graphJob ? 'Trwa ' + graphJob.label.toLowerCase() : null;
    return '<section class="p03-tg"><div class="p03-tg-head">' + icon('graph') + '<b>Stan TentaGrafu</b>' + PJ.st(stt[0], stt[1]) +
      (graphJob ? '<span class="pj-progress p03-tg-bar"><i data-p03-tgbar style="--p:' + graphJob.p + '"></i></span><span class="pj-muted" data-p03-tgtxt>' + esc(graphJob.text) + '</span>' : '<span class="p03-tg-hint">' + esc(hints[0] || 'Graf obejmuje wszystkie gotowe elementy.') + (hints.length > 1 ? ' <span class="pj-muted" data-tip-wide data-tip="' + esc(hints.slice(1).join(' ')) + '">+' + (hints.length - 1) + '</span>' : '') + '</span>') +
      '<span class="pj-spacer"></span><span class="pj-muted p03-tg-model" data-tip-wide data-tip="Pasaże grafu mają ten sam wektor co fragmenty wyszukiwania: jedna przestrzeń embeddingów, jeden zbiór identyfikatorów.">' + icon('database', 'icon-sm') + ' Model embeddingów: <b>' + EMBED + '</b></span></div>' +
      '<div class="pj-kpis p03-tg-kpis">' + [['file', 'Dokumenty', F.int(s.ready) + '<small> / ' + F.int(s.eligible) + '</small>', 'z grafem / gotowe z treścią'], ['layers', 'Pasaże', F.int(s.passages), 'fragmenty w grafie'], ['users', 'Encje', F.int(s.entities), 'nazwane byty'], ['link', 'Fakty', F.int(s.facts), 'trójki od-relacja-do'], ['share', 'Synonimy', F.int(s.synonyms), 'pary podobnych encji'], ['gauge', 'Gotowość', s.readiness + '<small>%</small>', s.state === 'ready' ? 'graf kompletny' : 'dokumentów z grafem']].map(function (k) {
        return '<div class="pj-kpi"><span class="pj-kpi-label">' + icon(k[0]) + k[1] + '</span><span class="pj-kpi-value">' + k[2] + '</span><span class="pj-kpi-sub">' + k[3] + '</span></div>';
      }).join('') + '</div>' +
      '<div class="p03-tg-acts">' + act('missing', 'play', 'Zbuduj brakujące', building || (s.missing.length ? '' : 'Wszystkie gotowe pliki mają graf')) + act('failed', 'refresh', 'Ponów nieudane', building || (s.failed.length ? '' : 'Brak plików z nieudaną budową grafu')) + act('reembed', 'database', 'Przelicz embeddingi', building) + '</div></section>';
  }
  function renderGraph() {
    var host = hosts.graf, s = graphStatus(), g = graph();
    var tg = q('[data-p03="tgsw"]');
    if (tg) tg.innerHTML = icon('graph', 'icon-sm') + ' TentaGraf w wyszukiwaniu: <b>' + (D.rag.of(PJ.project().id).graphSearch ? 'włączony' : 'wyłączony') + '</b>';
    if (!q('[data-p03-gpanel]', host)) {
      host.innerHTML = '<div class="p03-graf"><div data-p03-gcard></div><section class="pj-panel p03-gpanel" data-p03-gpanel><div class="pj-panel-head">' + icon('link') + '<span class="pj-panel-title">Graf wiedzy</span>' +
        '<div class="p03-gtabs" role="tablist"><button type="button" role="tab" data-p03-gmode="rel">Relacje</button><button type="button" role="tab" data-p03-gmode="ent">Encje</button></div><span class="pj-spacer"></span></div>' +
        '<div class="p03-gtable" data-p03-gt="rel"></div><div class="p03-gtable" data-p03-gt="ent"></div></section></div>';
      gtRel = PJ.table(q('[data-p03-gt="rel"]', host), { name: 'graf-rel', label: 'Relacje grafu', rows: g.rel, rowHeight: 38,
        columns: [{ key: 's', label: 'Od', flex: 150, grow: 2, priority: 1, sort: function (x) { return x.s; }, render: function (x) { return '<span class="cell-title p03-ent">' + esc(x.s) + '</span>'; } },
          { key: 'p', label: 'Relacja', flex: 120, grow: 1, priority: 1, sort: function (x) { return x.p; }, render: function (x) { return '<span class="pj-muted">' + esc(x.p) + '</span>'; } },
          { key: 'o', label: 'Do', flex: 150, grow: 2, priority: 1, sort: function (x) { return x.o; }, render: function (x) { return '<span class="cell-title p03-ent">' + esc(x.o) + '</span>'; } },
          { key: 'item', label: 'Źródło', flex: 150, grow: 2, priority: 3, sort: function (x) { return (t.row(x.item) || {}).name; }, render: function (x) { var r = t.row(x.item); return r ? '<span class="p03-src" data-peek="item:' + r.id + '">' + icon(typeOf(r).icon, 'icon-sm') + '<span>' + esc(r.name) + '</span></span>' : ''; } }],
        search: function (x) { return x.s + ' ' + x.p + ' ' + x.o; }, onOpen: function (x) { showFact(x); },
        foot: function (v, all) { return graphFoot(v, all); }, empty: function () { return '<div class="pj-empty">' + icon('graph') + '<b>Graf wiedzy jest pusty</b><span>Powstaje podczas przetwarzania elementów, gdy ekstrakcja grafu jest włączona. Pliki zaindeksowane bez niej uzupełnisz przyciskiem „Zbuduj brakujące”.</span></div>'; } });
      gtEnt = PJ.table(q('[data-p03-gt="ent"]', host), { name: 'graf-ent', label: 'Encje grafu', rows: g.ent, rowHeight: 38,
        columns: [{ key: 'name', label: 'Encja', flex: 180, grow: 3, priority: 1, sort: function (x) { return x.name; }, render: function (x) { return '<span class="cell-title p03-ent">' + esc(x.name) + '</span>'; } },
          { key: 'kind', label: 'Rodzaj', width: 110, priority: 3, sort: function (x) { return x.kind; }, render: function (x) { return '<span class="pj-muted">' + esc(x.kind) + '</span>'; } },
          { key: 'deg', label: 'Relacje', width: 90, align: 'end', priority: 1, sort: function (x) { return x.deg; }, render: function (x) { return F.int(x.deg); } },
          { key: 'nfiles', label: 'Pliki', width: 80, align: 'end', priority: 2, sort: function (x) { return x.nfiles; }, render: function (x) { return F.int(x.nfiles); } }],
        search: function (x) { return x.name + ' ' + x.kind; }, onOpen: function (x) { showEntityNode(x); },
        foot: function (v, all) { return graphFoot(v, all); }, empty: function () { return '<div class="pj-empty">' + icon('graph') + '<b>Brak encji</b></div>'; } });
    } else { gtRel.setRows(g.rel); gtEnt.setRows(g.ent); }
    q('[data-p03-gcard]', host).innerHTML = graphCard(s);
    PJ.hydrate(q('[data-p03-gcard]', host));
    setGMode(gmode);
  }
  function graphFoot(v, all) {
    var s = graphStatus();
    return '<span>Widoczne: <b>' + F.int(v.length) + '</b></span><span class="pj-sep-dot"></span><span>w grafie ' + F.int(s.entities) + ' encji i ' + F.int(s.facts) + ' relacji</span>' + (s.facts > GRAPH_LIMIT ? '<span class="pj-sep-dot"></span><span>pobrano pierwsze ' + F.int(GRAPH_LIMIT) + '</span>' : '');
  }
  function setGMode(m) {
    gmode = m; PJ.ui.set('gmode', m);
    qa('[data-p03-gmode]').forEach(function (b) { var on = b.getAttribute('data-p03-gmode') === m; b.classList.toggle('active', on); b.setAttribute('aria-selected', on); });
    qa('[data-p03-gt]').forEach(function (n) { n.hidden = n.getAttribute('data-p03-gt') !== m; });
    (m === 'rel' ? gtRel : gtEnt).fit();
  }
  function showFact(x) {
    var r = t.row(x.item);
    PJ.ctx({ type: 'Fakt TentaGrafu', icon: 'link', title: x.s + ' → ' + x.o, sub: '<span class="pj-muted">' + esc(x.p) + '</span>', tabs: [{ id: 'fakt', label: 'Fakt', render: function () {
      return '<div class="pj-box p03-triple"><button class="pj-link" type="button" data-p03-ent="' + esc(x.s) + '">' + esc(x.s) + '</button><span class="pj-muted">' + esc(x.p) + '</span><button class="pj-link" type="button" data-p03-ent="' + esc(x.o) + '">' + esc(x.o) + '</button></div>' +
        (r ? '<section>' + secTitle('Źródło', 'file') + PJ.rowHtml('item:' + r.id) + '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p03-frag="' + r.id + ':' + x.frag + '">' + icon('eye') + 'Pokaż fragment #' + (x.frag + 1) + '</button></div></section>' : '') +
        '<div class="p03-note">Fakt wyczytali agenci TentaGraf Encje i TentaGraf Trójki z fragmentu źródła. Pasaż ma ten sam identyfikator i wektor co fragment wyszukiwania.</div>';
    } }] });
  }
  function showEntityNode(x) {
    var g = graph(), rels = g.rel.filter(function (r) { return r.s === x.name || r.o === x.name; }), files = Object.keys(x.files);
    var syn = { 'Import OPC': ['import z OPC', 'OPC import'], 'Widok szafy': ['widok szaf', 'rack view'], 'Rola Audytor': ['audytor'], 'API raportów': ['API raportów v3', 'reports API'] }[x.name] || [];
    PJ.ctx({ type: 'Encja TentaGrafu · ' + x.kind, icon: 'graph', title: x.name, sub: F.int(x.deg) + ' ' + pl(x.deg, 'relacja', 'relacje', 'relacji') + ' · ' + files.length + ' ' + pl(files.length, 'plik', 'pliki', 'plików'), tabs: [{ id: 'encja', label: 'Encja', render: function () {
      return (syn.length ? '<section>' + secTitle('Synonimy', 'share', syn.length) + '<div class="pj-actions">' + syn.map(function (s) { return '<span class="pj-label">' + esc(s) + '</span>'; }).join('') + '</div></section>' : '') +
        '<section>' + secTitle('Relacje', 'link', rels.length) + '<table class="pj-matrix"><tbody>' + rels.slice(0, 14).map(function (r) { return '<tr><td><b>' + esc(r.s) + '</b></td><td class="pj-muted">' + esc(r.p) + '</td><td>' + esc(r.o) + '</td></tr>'; }).join('') + '</tbody></table>' + (rels.length > 14 ? '<div class="p03-note">i ' + (rels.length - 14) + ' kolejnych w tabeli Relacje</div>' : '') + '</section>' +
        '<section>' + secTitle('Pliki', 'file', files.length) + files.slice(0, 6).map(function (id) { return PJ.rowHtml('item:' + id); }).join('') + '</section>';
    } }] });
  }
  function graphAction(kind) {
    var s = graphStatus(), label = { missing: 'Budowa brakującego grafu', failed: 'Ponowienie nieudanych', reembed: 'Przeliczenie embeddingów' }[kind];
    var list = kind === 'missing' ? s.missing : kind === 'failed' ? s.failed : [];
    var rows = kind === 'reembed' ? [['database', '<b>' + F.int(s.reembed) + '</b> tekstów do przeliczenia', 'pasaże ' + F.int(s.passages) + ', encje ' + F.int(s.entities) + ', fakty ' + F.int(s.facts) + ' · model ' + EMBED], ['graph', 'Do końca przeliczenia graf nie jest używany w wyszukiwaniu', 'wyszukiwanie po znaczeniu i słowach działa bez przerwy']]
      : [['file', '<b>' + list.length + '</b> ' + pl(list.length, 'plik', 'pliki', 'plików') + ': ' + esc(list.slice(0, 3).map(function (r) { return r.name; }).join(', ')) + (list.length > 3 ? ' i ' + (list.length - 3) + ' innych' : ''), F.int(kind === 'missing' ? s.missingFragments : s.failedFragments) + ' fragmentów'],
        ['bot', 'Do <b>' + F.int((kind === 'missing' ? s.missingFragments : s.failedFragments) * 2) + '</b> wywołań modelu', 'dwa na fragment: encje, potem trójki (agenci TentaGraf Encje i TentaGraf Trójki, model lokalny); odpowiedzi z pamięci podręcznej nic nie kosztują']];
    var w = PJ.window({ title: label + '?', icon: kind === 'reembed' ? 'database' : 'graph', size: 'sm',
      body: '<div class="p03-cost">' + rows.map(function (x) { return '<div class="pj-del-line">' + icon(x[0]) + '<span class="cell-2"><span class="cell-title">' + x[1] + '</span><span class="cell-sub">' + x[2] + '</span></span></div>'; }).join('') +
        '<div class="p03-note">Szacunek to górna granica. Budowa działa w tle na węźle projektu; tabela elementów i Chat działają w tym czasie normalnie.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-tg-go>' + icon(kind === 'reembed' ? 'database' : 'play') + 'Uruchom</button>',
      onOpen: function (bd) { q('[data-tg-go]', bd).addEventListener('click', function () { w.close(); startGraphJob(kind, list, label); }); } });
  }
  function startGraphJob(kind, list, label) {
    var total = kind === 'reembed' ? 20 : list.length, k = 0;
    graphJob = { kind: kind, label: label, p: 0, text: label + ': 0 z ' + total };
    if (kind === 'reembed') graphStale = true;
    toast(label + ': zaplanowano', { icon: 'graph' });
    if (view === 'graf') renderGraph();
    var fail = kind === 'missing' ? list.filter(function (r) { return r.type === 'audio' || r.type === 'pptx'; }).slice(0, 1).map(function (r) { return r.id; }) : [];
    function step() {
      k++;
      if (kind !== 'reembed') {
        var r = list[k - 1];
        if (r) { if (fail.indexOf(r.id) >= 0) { if (graphFailed.indexOf(r.id) < 0) graphFailed.push(r.id); r.state = 'gotowe'; } else { graphFailed = graphFailed.filter(function (x) { return x !== r.id; }); r.state = 'gotowe'; r.graphFacts = r.graphFacts || Math.round((r.chunks || 0) * 3); } t.update(r.id); }
      }
      graphJob.p = k / total; graphJob.text = label + ': ' + k + ' z ' + total + (kind === 'reembed' ? ' paczek' : ' ' + pl(total, 'pliku', 'plików', 'plików'));
      var bar = q('[data-p03-tgbar]'), txt = q('[data-p03-tgtxt]');
      if (bar) bar.style.setProperty('--p', graphJob.p); if (txt) txt.textContent = graphJob.text;
      if (k < total) { setTimeout(step, reduce ? 0 : kind === 'reembed' ? 160 : 650); return; }
      graphJob = null; graphCache = null;
      if (kind === 'reembed') graphStale = false;
      if (view === 'graf') renderGraph();
      if (fail.length) toast('TentaGraf: zbudowano ' + (total - fail.length) + ' z ' + total + '; 1 plik nieudany (model tentagraf-trojki nie odpowiedział w czasie)', { tone: 'warn', action: { label: 'Ponów', run: function () { graphAction('failed'); } } });
      else toast(kind === 'reembed' ? 'Embeddingi grafu przeliczone: graf znów jest używany w wyszukiwaniu' : 'TentaGraf: zbudowano ' + total + ' ' + pl(total, 'plik', 'pliki', 'plików'), { icon: 'graph' });
    }
    setTimeout(step, reduce ? 0 : 500);
  }
  q('[data-p03="gq"]').addEventListener('input', function (e) { if (gtRel) { gtRel.setSearch(e.target.value); gtEnt.setSearch(e.target.value); } });

  // =============================================================================
  // Filter chips of Elementy: Typ and Stan pinned, Etykieta, Dodał, Poufne under "+ Filtr"
  // =============================================================================
  var chipsHost = q('[data-p03="chips"]'), chips = null;
  function filterFn(v) {
    return function (r) {
      if (v.typ && r.type !== v.typ) return false;
      if (v.stan && !(v.stan === 'nieaktualne' ? r.state === 'nieaktualne' : D.stateGroup[r.state] === v.stan)) return false;
      if (v.etykieta && (r.labels || []).indexOf(v.etykieta) < 0) return false;
      if (v.dodal && r.added.by !== v.dodal) return false;
      if (v.poufne && (v.poufne === 'tak') !== !!r.conf) return false;
      return true;
    };
  }
  function buildChips(initial) {
    var rows = t.all(), cnt = function (fn) { return rows.filter(fn).length; };
    var types = Object.keys(D.itemTypes).map(function (k) { return { v: k, label: D.itemTypes[k].label, count: cnt(function (r) { return r.type === k; }) }; }).filter(function (o) { return o.count; });
    var labels = {}, adders = {};
    rows.forEach(function (r) { (r.labels || []).forEach(function (l) { labels[l] = (labels[l] || 0) + 1; }); adders[r.added.by] = (adders[r.added.by] || 0) + 1; });
    var fresh = chipsHost.cloneNode(false);
    chipsHost.replaceWith(fresh);
    chipsHost = fresh;
    chips = PJ.filterChips(chipsHost, {
      name: 'dane:' + sc.scene + ':' + PJ.project().id, value: initial,
      defs: [
        { key: 'typ', label: 'Typ', icon: 'file', pinned: true, options: types },
        { key: 'stan', label: 'Stan', icon: 'circle-dot', pinned: true, options: [{ v: 'ready', label: 'Gotowe', count: cnt(function (r) { return D.stateGroup[r.state] === 'ready'; }) }, { v: 'busy', label: 'W toku', count: cnt(function (r) { return D.stateGroup[r.state] === 'busy'; }) },
          { v: 'error', label: 'Błąd', count: cnt(function (r) { return r.state === 'blad'; }) }, { v: 'skipped', label: 'Pominięte', count: cnt(function (r) { return r.state === 'pominiete'; }) }, { v: 'nieaktualne', label: 'Nieaktualne', count: cnt(function (r) { return r.state === 'nieaktualne'; }) }] },
        { key: 'etykieta', label: 'Etykieta', icon: 'tag', options: Object.keys(labels).sort().map(function (l) { return { v: l, label: l, count: labels[l] }; }) },
        { key: 'dodal', label: 'Dodał', icon: 'user', options: Object.keys(adders).map(function (id) { var p = D.person(id); return { v: id, label: p ? p.name : 'automat', count: adders[id] }; }) },
        { key: 'poufne', label: 'Poufne', icon: 'lock', options: [{ v: 'tak', label: 'Tylko poufne' }, { v: 'nie', label: 'Bez poufnych' }] }
      ],
      onChange: function (v) { t.setFilter(filterFn(v)); }
    });
    t.setFilter(filterFn(chips.values()));
  }
  function buildChipsFresh() { var all = PJ.ui.get('filters', {}); delete all['dane:' + sc.scene + ':' + PJ.project().id]; PJ.ui.set('filters', all); buildChips({}); }

  // =============================================================================
  // Clicks of the screen (body, toolbar, context panel, windows)
  // =============================================================================
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p03], [data-p03-set], [data-p03-cancel], [data-p03-tab], [data-p03-refresh], [data-p03-token], [data-p03-csv], [data-p03-epm], [data-p03-dir], [data-p03-file], [data-p03-filemenu], [data-p03-unindex], [data-p03-edit], [data-p03-restore], [data-p03-ask], [data-p03-hit], [data-p03-hitrow], [data-p03-scopeadd], [data-p03-unscope], [data-p03-tg], [data-p03-gmode], [data-p03-frag], [data-p03-ent]');
    if (!b) return;
    var a;
    if ((a = b.getAttribute('data-p03-set'))) { setView(a); return; }
    if ((a = b.getAttribute('data-p03-cancel'))) { var rc = t.row(a); if (rc && busy(rc)) cancelJob(rc); return; }
    if ((a = b.getAttribute('data-p03-tab'))) { PJ.ctxTab(a); return; }
    if ((a = b.getAttribute('data-p03-refresh'))) { if (b.getAttribute('aria-disabled') !== 'true') refreshRepo(t.row(a)); return; }
    if ((a = b.getAttribute('data-p03-token'))) { var rt = t.row(b.getAttribute('data-ref')); if (a === 'set') tokenWindow(rt); else clearToken(rt); return; }
    if ((a = b.getAttribute('data-p03-csv'))) { exportCsv(t.row(a) || D.item(a)); return; }
    if (b.hasAttribute('data-p03-epm')) { epFilter.m = b.getAttribute('data-p03-epm'); var hh = b.closest('.pj-ctx-body, .pj-page-body') || q('.pj-ctx-body'); qa('[data-p03-epm]', hh).forEach(function (x) { x.classList.toggle('is-on', x === b); }); var ra = t.row(t.active()); if (ra) drawEndpoints(hh, ra); return; }
    if ((a = b.getAttribute('data-p03-dir'))) { if (b.hasAttribute('data-leaf')) { toast('Katalog ' + a + ': ' + F.int(+b.getAttribute('data-leaf')) + ' plików w indeksie; filtr po ścieżce przeszukuje wszystkie', { tone: 'info', icon: 'folder' }); return; } openDirs[a] = !openDirs[a]; var rr = t.row(t.active()); if (rr) drawFiles(b.closest('.pj-ctx-body') || q('.pj-ctx-body'), rr, TREE[rr.id] || []); return; }
    if ((a = b.getAttribute('data-p03-filemenu'))) { e.stopPropagation(); fileMenu(b, b.getAttribute('data-repo'), a); return; }
    if ((a = b.getAttribute('data-p03-file'))) { if (e.target.closest('button')) return; openCode(t.row(b.getAttribute('data-repo')) || D.item(b.getAttribute('data-repo')), a); return; }
    if ((a = b.getAttribute('data-p03-unindex'))) { var pi = a.indexOf(':'), ru = t.row(a.slice(0, pi)) || D.item(a.slice(0, pi)); unindex(ru, a.slice(pi + 1)); return; }
    if ((a = b.getAttribute('data-p03-edit'))) { editWindow(t.row(a)); return; }
    if ((a = b.getAttribute('data-p03-restore'))) { if (b.closest('.window')) PJ.closeWindow(); var pr = a.split(':'); restoreVersion(t.row(pr[0]), +pr[1]); return; }
    if ((a = b.getAttribute('data-p03-ask'))) { q('[data-p03="q"]').value = a; runSearch(a); return; }
    if ((a = b.getAttribute('data-p03-hit'))) { var h = search.hits && search.hits[+a]; if (h) showItem(h.r.id, { tab: 'fragmenty', highlight: h.f.i }); return; }
    if ((a = b.getAttribute('data-p03-hitrow'))) { setView('elementy'); buildChipsFresh(); t.activate(a, { scroll: true, open: false }); showItem(a); return; }
    if (b.hasAttribute('data-p03-scopeadd')) { scopeMenu(b); return; }
    if ((a = b.getAttribute('data-p03-unscope'))) { setScope(a === '*' ? [] : search.scope.filter(function (x) { return x !== a; })); return; }
    if ((a = b.getAttribute('data-p03-tg'))) { if (b.getAttribute('aria-disabled') !== 'true') graphAction(a); return; }
    if ((a = b.getAttribute('data-p03-gmode'))) { setGMode(a); return; }
    if ((a = b.getAttribute('data-p03-frag'))) { var pf = a.split(':'); showItem(pf[0], { tab: 'fragmenty', highlight: +pf[1] }); return; }
    if ((a = b.getAttribute('data-p03-ent'))) { var en = graph().ent.filter(function (x) { return x.name === a; })[0]; if (en) showEntityNode(en); return; }
    var what = b.getAttribute('data-p03');
    if (what === 'cols') t.columnsMenu(b);
    else if (what === 'clear') buildChipsFresh();
    else if (what === 'run') runSearch(q('[data-p03="q"]').value);
  });
  doc.addEventListener('keydown', function (e) {
    if ((e.key === 'Enter' || e.key === ' ') && e.target.matches && e.target.matches('[data-p03-dir], [data-p03-file]')) { e.preventDefault(); e.target.click(); }
  });
  doc.addEventListener('input', function (e) {
    var n = e.target;
    if (n.matches('[data-p03-epq]')) { epFilter.q = n.value; var r = t.row(t.active()); if (r) drawEndpoints(n.closest('.pj-ctx-body, .pj-page-body'), r); }
    else if (n.matches('[data-p03-fq]')) { fileQuery = n.value; var rf = t.row(t.active()); if (rf) drawFiles(n.closest('.pj-ctx-body, .pj-page-body'), rf, TREE[rf.id] || []); }
  });

  // a different project in the switcher: its data in the same views
  PJ.on('project', function (p) {
    Object.keys(running).forEach(function (id) { delete running[id]; });
    t.setRows(D.itemsOf(p.id));
    PJ.ctx(null);
    graphCache = null; graphFailed = []; fragCache = {};
    search = { q: '', scope: [], hits: null };
    buildChips({});
    setView(view);
  });

  // =============================================================================
  // Scenes
  // =============================================================================
  buildChips(sc.scene === 'bledy' ? { stan: 'error' } : {});
  setView(view);
  if (view === 'szukaj' && search.q && !explicitScene) runSearch(search.q);
  function select(id, o) { t.activate(id, { open: false }); showItem(id, o); }
  // domyslna, wiedza, dodawanie, szukaj, graf: nothing selected, so the context panel leaves its space to the view
  if (sc.scene === 'podglad') select('d-spec', { tab: 'podglad' });
  else if (sc.scene === 'repo') select('d-repo', { tab: 'pliki' });
  else if (sc.scene === 'openapi') select('d-openapi', { tab: 'endpointy' });
  else if (sc.scene === 'przetwarzanie') select('d-docs', { tab: 'historia' });
  else if (sc.scene === 'bledy') select('d-err-price', { tab: 'streszczenie' });
  else if (sc.scene === 'edytuj') { select('d-spec', { tab: 'historia' }); editWindow(t.row('d-spec')); }
  else if (sc.scene === 'usun') { select('d-spec', { tab: 'streszczenie' }); deleteItem(t.row('d-spec')); }
  else if (sc.scene === 'szukaj') { search.scope = ['d-spec', 'd-arch', 'd-meet-ec']; q('[data-p03="q"]').value = 'limity importu OPC w paczkach'; runSearch('limity importu OPC w paczkach'); }
  else if (sc.scene === 'dodawanie') {
    var files = [['Protokół odbioru środowiska testowego 17.11.pdf', 2100000, { pages: 12, labels: ['energetyka'] }], ['Lista kontrolna wydania 2.5.0.docx', 182000, { pages: 6, labels: ['2.5', 'wydanie'] }],
      ['Zrzuty - kafelki mocy.png', 1640000, { labels: ['oms'] }], ['Notatki z przeglądu sprintu 49.docx', 96000, { pages: 4, labels: ['spotkanie'] }]];
    setTimeout(function () { showDrop('Upuść 4 pliki, aby dodać do ' + PJ.project().name); }, reduce ? 0 : 250);
    setTimeout(function () { hideDrop(); addRows(files.map(function (f) { return newRow(f[0], f[1], f[2]); })); }, reduce ? 0 : 1250);
  }
})();
