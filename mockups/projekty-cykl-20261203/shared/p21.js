// ===== File: p21.js - P21 Dokumentacja: documents of a project generated from its data and approved, with an editor whose footnotes open data elements =====
// Table of documents (PJ.table, chips Typ / Stan / Autor), the document panel (Szczegóły / Źródła / Wersje), the editor in its own tab
// (footnotes -> PJ.showEntity('item:...', {tab: 'fragmenty', highlight}), sentences the agent could not confirm, versions, approval),
// a new document from a template or from data written by the documentation agent with progress, and deletion to the project bin.
// Scenes: domyslna | edytor | nowy | usun. Data only this screen needs lives here, derived from PJ_DATA where possible.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  var NOW = D.NOW, TODAY = String(NOW).slice(0, 10);
  var BIN_DAYS = 30, BIN_UNTIL = '2027-01-02';
  function q(n) { return doc.querySelector('[data-p21="' + n + '"]'); }
  var bodyHost = q('body');

  // =============================================================================
  // Vocabulary of the module
  // =============================================================================
  var AGENT = D.person('ag-doc');
  var TYPES = D.docTypes;
  var STATES = { szkic: ['muted', 'szkic'], przeglad: ['warn', 'do zatwierdzenia'], ok: ['ok', 'zatwierdzony'], gen: ['agent busy', 'generowanie'] };
  var STATE_ORDER = { gen: 0, przeglad: 1, szkic: 2, ok: 3 };
  var TEMPLATES = D.docTemplates;
  function tpl(id) { return TEMPLATES.filter(function (t) { return t.id === id; })[0]; }

  // fragments of an element: the hand-written fragments of the specification (same order as the element panel), otherwise
  // the sentences of the summary, which is exactly how the shared element panel numbers them
  var SPEC_FR = [
    'Import przyjmuje arkusze XLSX i CSV z eksportu serwerów OPC UA, dzieli je na paczki po 50 000 wierszy i zapisuje postęp po każdej paczce.',
    'Import do 200 000 wierszy kończy się w mniej niż 6 minut na serwerze referencyjnym, a przekroczenie limitu pamięci kończy zadanie z komunikatem i numerem ostatniej zapisanej paczki.',
    'Kafelki mocy pokazują bieżącą moc czynną i pozorną szafy (kW, kVA) z odczytów EMI i odświeżają się co 30 sekund.',
    'Rola Audytor ma dostęp tylko do odczytu do wszystkich modułów poza ustawieniami systemowymi.',
    'Procedura zmiany wymaga dwóch zatwierdzeń, a data końca nie może być wcześniejsza niż data początku.',
    'Widok szafy z 42 urządzeniami odświeża się poniżej 2 sekund przy 50 jednoczesnych użytkownikach.',
    'Endpointy /api/v3/reports zwracają raport w JSON, CSV lub PDF, a eksport zbiorczy sprawdza zakres dla każdego raportu osobno.',
    'Pole OPC NodeId mapuje się na identyfikator punktu pomiarowego, a BrowseName na nazwę wyświetlaną urządzenia.'
  ];
  function sentences(text) { return String(text || '').split(/(?<=[.!?])\s+(?=[A-ZĄĆĘŁŃÓŚŹŻ0-9])/).filter(Boolean); }
  function fragTexts(it) { return it.id === 'd-spec' ? SPEC_FR : sentences(it.summary); }
  function isReady(it) { return it && D.stateGroup[it.state] === 'ready'; }

  // documents of the projects, templates and types: PJ_DATA (documents, docTemplates, docTypes)
  var DOCS = D.documents, ADMIN_FIX = D.docAdminFix;
  function v(n, at, by, note, extra) { var o = { v: n, at: at, by: by, note: note }; for (var k in extra) o[k] = extra[k]; return o; }
  function mk(o) { o.versions = o.versions || [v(1, o.changed, o.author, 'pierwsza wersja')]; o.v = o.versions[o.versions.length - 1].v; o.kind = 'doc'; o.project = o.project || PJ.project().id; return o; }
  function docsOf(pid) { return DOCS[pid] || (DOCS[pid] = []); }
  function findDoc(id) { var all = [], k; for (k in DOCS) all = all.concat(DOCS[k]); return all.filter(function (d) { return d.id === id; })[0] || null; }
  function hasModule(p) { return p.modules.indexOf('dokumentacja') >= 0; }

  // generic content: every section gets two sentences of its sources, each with the footnote of the fragment it came from
  function contentOf(d) {
    if (d.content) return d.content;
    var srcs = d.sources.map(D.item).filter(isReady), outline = d.outline || ['Treść'], used = {};
    d.content = outline.map(function (h, i) {
      if (!srcs.length) return { h: h, ps: [['Sekcja czeka na źródła: dodaj elementy danych albo napisz treść.']] };
      var ps = [], para = [];
      for (var k = 0; k < 2; k++) {
        // each source gives its next sentence, so a sentence repeats only after the source ran out of new ones
        var it = srcs[(i * 2 + k) % srcs.length], frs = fragTexts(it), j = (used[it.id] = (used[it.id] === undefined ? -1 : used[it.id]) + 1) % frs.length, text = frs[j].replace(/\.$/, '');
        para.push((k ? ' ' : '') + text, { fn: [it.id, j] }, '.');
      }
      ps.push(para);
      return { h: h, ps: ps };
    });
    return d.content;
  }
  // footnotes are numbered in reading order
  function citesOf(d) {
    var out = [];
    contentOf(d).forEach(function (s) { s.ps.forEach(function (p) { p.forEach(function (x) { if (x && x.fn) out.push(x.fn); }); }); });
    return out;
  }
  function checksOf(d) { var n = 0; contentOf(d).forEach(function (s) { s.ps.forEach(function (p) { p.forEach(function (x) { if (x && x.q && !x.checked) n++; }); }); }); return n; }

  // =============================================================================
  // Small HTML builders
  // =============================================================================
  function agentAv(size) { return '<span class="pj-av is-agent' + (size ? ' is-' + size : '') + '" data-tip="' + AGENT.name + ' · ' + AGENT.model + ' (lokalny)">' + icon('bot') + '</span>'; }
  function authorHtml(d, o) {
    var p = D.person(d.author);
    if (!d.agent) return PJ.who(d.author, o);
    return '<span class="pj-who">' + PJ.avatar(d.author, { size: 'sm' }) + '<span class="p21-name">' + esc(o && o.short ? p.first : p.name) + '</span><span class="p21-withagent" data-tip="Szkic napisał ' + AGENT.name + ' (' + AGENT.model + ', lokalny)">' + icon('bot') + '</span></span>';
  }
  function stateChip(d) {
    var s = STATES[d.state];
    if (d.state === 'gen') return '<span class="pj-cell-state">' + PJ.st(s[0], s[1], 'bot') + '<span class="p21-stage"><span class="pj-progress"><i style="--p:' + (d.progress || 0) / 100 + '"></i></span><span>' + (d.progress || 0) + '%</span></span></span>';
    return PJ.st(s[0], s[1]);
  }
  function approvedV(d) { var a = d.versions.filter(function (x) { return x.state === 'zatwierdzona'; }); return a.length ? a[a.length - 1].v : null; }
  function canApprove(d) { return d.approver === D.me && d.author !== D.me; }
  function approverTip(d) { var p = D.person(d.approver); return 'Zatwierdza ' + p.name + ' (' + p.functions[0] + ')'; }
  function typeLabel(d) { return TYPES[d.type][0]; }
  function sectionsBox(d) {
    if (!d.sections) return '';
    var f = D.facts.cra;
    return '<div class="pj-box"><div class="pj-box-title">' + icon('list-ordered') + 'Sekcje Załącznika VII: <b data-bind="cra.docsReady">' + f.docsReady + '</b>&nbsp;z&nbsp;<b data-bind="cra.docs">' + f.docs + '</b> gotowych</div>' +
      '<div class="pj-progress is-warn" style="margin-top:8px"><i style="--p:' + (f.docsReady / f.docs) + '"></i></div><div class="pj-box-text">Brakujące sekcje blokują bramkę Dokumentacja wydania 2.5.0. <a class="pj-link" href="p16-zgodnosc.html">Zgodność CRA</a></div></div>';
  }

  // =============================================================================
  // Table of documents
  // =============================================================================
  var columns = [
    { key: 'title', label: 'Dokument', flex: 220, ideal: 320, grow: 3, priority: 1, sort: function (d) { return d.title; }, render: function (d) {
      return '<span class="cell-ico" data-dt="' + d.type + '">' + icon(TYPES[d.type][1]) + '</span><span class="cell-2"><span class="cell-title">' + esc(d.title) + (d.conf ? ' <span class="p21-lock" data-tip="Poufne: tylko funkcje z dostępem poufnym">' + icon('lock') + '</span>' : '') + '</span>' +
        '<span class="cell-sub">' + esc(typeLabel(d)) + (d.cra ? ' · ' + esc(d.cra) : d.release ? ' · ' + esc(d.release) : '') + (d.note ? ' · ' + esc(d.note) : '') + '</span></span>';
    } },
    { key: 'state', label: 'Stan', width: 136, priority: 1, sort: function (d) { return STATE_ORDER[d.state]; }, render: stateChip },
    { key: 'v', label: 'Wersja', width: 92, priority: 1, sort: function (d) { return d.v; }, render: function (d) {
      var a = approvedV(d);
      return '<span class="cell-2"><span class="cell-title p21-small">v' + d.v + '</span><span class="cell-sub">' + (d.state === 'gen' ? 'powstaje' : a && a !== d.v ? 'zatw. v' + a : a ? 'zatwierdzona' : '') + '</span></span>';
    } },
    { key: 'author', label: 'Autor', width: 176, priority: 2, sort: function (d) { return D.person(d.author).name; }, render: function (d) { return authorHtml(d); } },
    { key: 'approver', label: 'Zatwierdza', width: 150, priority: 4, sort: function (d) { return D.person(d.approver).name; }, render: function (d) { return PJ.who(d.approver, { size: 'sm' }); } },
    { key: 'sources', label: 'Źródła', width: 96, priority: 3, align: 'end', sort: function (d) { return d.sources.length; }, render: function (d) {
      var n = d.state === 'gen' ? 0 : citesOf(d).length;
      return '<span class="cell-2 p21-end"><span class="cell-title p21-small" data-peek="item:' + d.sources[0] + '">' + d.sources.length + ' ' + PJ.plural(d.sources.length, 'element', 'elementy', 'elementów') + '</span><span class="cell-sub">' + (n ? n + ' ' + PJ.plural(n, 'przypis', 'przypisy', 'przypisów') : '-') + '</span></span>';
    } },
    { key: 'changed', label: 'Zmieniono', width: 96, priority: 2, sort: function (d) { return d.changed; }, render: function (d) { return '<span class="p21-small">' + F.timeOrDt(d.changed) + '</span>'; } },
    { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (d) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p21-row" data-ref="' + d.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];
  function foot(view, all) {
    var c = { przeglad: 0, szkic: 0, ok: 0, gen: 0 }, mine = 0;
    all.forEach(function (d) { c[d.state]++; if (d.state === 'przeglad' && d.approver === D.me) mine++; });
    return (view.length !== all.length ? '<span>Pokazano <b>' + view.length + '</b> z ' + all.length + '</span><span class="pj-sep-dot"></span>' : '') +
      '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'dokument', 'dokumenty', 'dokumentów') + '</span><span class="pj-sep-dot"></span><span' + (mine ? ' class="p21-warn"' : '') + '>' + c.przeglad + ' do zatwierdzenia' + (mine ? ' (przez Ciebie: ' + mine + ')' : '') + '</span>' +
      '<span class="pj-sep-dot"></span><span>' + c.szkic + ' ' + PJ.plural(c.szkic, 'szkic', 'szkice', 'szkiców') + '</span><span class="pj-sep-dot"></span><span>' + c.ok + ' ' + PJ.plural(c.ok, 'zatwierdzony', 'zatwierdzone', 'zatwierdzonych') + '</span>' +
      (c.gen ? '<span class="pj-sep-dot"></span><span>' + c.gen + ' powstaje</span>' : '') + '<span class="pj-spacer"></span><span class="p21-hint">' + icon('external', 'icon-sm') + ' Enter otwiera dokument w edytorze</span>';
  }
  var t = null, chips = null, emptyEl = null;
  function buildTable() {
    t = PJ.table(bodyHost, {
      name: 'dokumenty', label: 'Dokumenty', rows: docsOf(PJ.project().id).slice(), columns: columns, foot: foot,
      search: function (d) { return d.title + ' ' + typeLabel(d) + ' ' + (d.cra || '') + ' ' + D.person(d.author).name; },
      rowClass: function (d) { return d.state === 'gen' ? 'p21-row-gen' : ''; },
      onOpen: function (d) { showDoc(d); },
      onEnter: function (d) { openEditor(d); },
      empty: function () { return '<div class="pj-empty">' + icon('book') + '<b>Nic nie pasuje do filtrów</b><span>Zmień filtry albo utwórz dokument z danych projektu.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p21="clear">Wyczyść filtry</button><button class="btn btn-primary btn-sm" type="button" data-p21="new">' + icon('sparkles') + 'Nowy dokument</button></div></div>'; }
    });
  }
  function refreshRow(d) { if (t && t.row(d.id)) t.update(d.id); if (t && t.active() === d.id && doc.querySelector('.pj-ctx[data-state="full"]') && ctxDoc === d.id) showDoc(d, { keepTab: true }); }

  // ----- filter chips: Typ, Stan pinned; Autor under "+ Filtr" -----
  var chipsHost = q('chips');
  function filterFn(val) {
    return function (d) {
      if (val.typ && d.type !== val.typ) return false;
      if (val.stan && d.state !== val.stan) return false;
      if (val.autor && !(val.autor === 'agent' ? d.agent : d.author === val.autor)) return false;
      return true;
    };
  }
  function buildChips(initial) {
    var rows = t.all(), cnt = function (fn) { return rows.filter(fn).length; }, authors = {};
    rows.forEach(function (d) { authors[d.author] = (authors[d.author] || 0) + 1; });
    var fresh = chipsHost.cloneNode(false);
    chipsHost.replaceWith(fresh);
    chipsHost = fresh;
    chips = PJ.filterChips(chipsHost, {
      name: 'dokumenty:' + PJ.project().id, value: initial,
      defs: [
        { key: 'typ', label: 'Typ', icon: 'file-text', pinned: true, options: Object.keys(TYPES).map(function (k) { return { v: k, label: TYPES[k][0], count: cnt(function (d) { return d.type === k; }) }; }).filter(function (o) { return o.count; }) },
        { key: 'stan', label: 'Stan', icon: 'circle-dot', pinned: true, options: ['przeglad', 'szkic', 'ok'].map(function (k) { return { v: k, label: STATES[k][1], count: cnt(function (d) { return d.state === k; }) }; }) },
        { key: 'autor', label: 'Autor', icon: 'user', options: [{ v: 'agent', label: 'Z agentem', count: cnt(function (d) { return d.agent; }) }].concat(Object.keys(authors).map(function (id) { return { v: id, label: D.person(id).name, count: authors[id] }; })) }
      ],
      onChange: function (val) { t.setFilter(filterFn(val)); }
    });
    t.setFilter(filterFn(chips.values()));
  }

  // =============================================================================
  // Document panel: Szczegóły / Źródła / Wersje
  // =============================================================================
  var ctxDoc = null;
  function approvalSteps(d) {
    var st = d.state, steps = [['Szkic', st !== 'gen'], ['Przegląd', st === 'przeglad' || st === 'ok'], ['Zatwierdzenie', st === 'ok']];
    var cur = st === 'szkic' || st === 'gen' ? 0 : st === 'przeglad' ? (d.reviewer ? 2 : 1) : 3;
    return '<ol class="p21-steps">' + steps.map(function (s, i) {
      var who = i === 0 ? D.person(d.author).initials + (d.agent ? ' z agentem' : '') : i === 1 ? (d.reviewer ? D.person(d.reviewer).initials + ' ' + F.timeOrDt(d.reviewed) : st === 'przeglad' ? 'czeka' : '') : D.person(d.approver).initials;
      return '<li class="' + (i < cur ? 'is-done' : i === cur ? 'is-current' : '') + '"><span class="p21-dot">' + (i < cur ? icon('check') : '') + '</span><span><b>' + s[0] + '</b>' + (who ? '<small>' + esc(who) + '</small>' : '') + '</span></li>';
    }).join('') + '</ol>';
  }
  function primaryFor(d, small) {
    // the context panel is not a second main action of the view: there the same button is a plain one
    var cls = small ? 'btn btn-sm' : 'btn btn-primary';
    if (d.state === 'gen') return '<button class="' + cls + '" type="button" aria-disabled="true" data-tip="Agent jeszcze pisze dokument">' + icon('badge-check') + 'Zatwierdź</button>';
    if (d.state === 'szkic') return '<button class="' + cls + '" type="button" data-p21-act="send" data-id="' + d.id + '">' + icon('send') + 'Wyślij do zatwierdzenia</button>';
    if (d.state === 'przeglad') return canApprove(d) ? '<button class="' + cls + '" type="button" data-p21-act="approve" data-id="' + d.id + '">' + icon('badge-check') + 'Zatwierdź</button>'
      : '<button class="' + cls + '" type="button" aria-disabled="true" data-tip="' + esc(approverTip(d)) + '">' + icon('badge-check') + 'Zatwierdź</button>';
    return '<button class="' + cls + '" type="button" data-p21-act="pdf" data-id="' + d.id + '">' + icon('download') + 'Eksportuj PDF</button>';
  }
  function versionRows(d) {
    return d.versions.slice().reverse().map(function (x) {
      var cur = x.v === d.v, tone = x.state === 'zatwierdzona' ? 'ok' : x.state === 'do zatwierdzenia' ? 'warn' : 'muted';
      return '<div class="p21-ver' + (cur ? ' is-current' : '') + '"><span class="p21-ver-n">v' + x.v + '</span><span class="cell-2"><span class="cell-title p21-small">' + esc(x.note) + '</span><span class="cell-sub">' + F.dt(x.at) + ' · ' + esc(D.person(x.by).name) + (x.agent ? ' z agentem' : '') +
        (x.approvedBy ? ' · zatwierdził(a) ' + esc(D.person(x.approvedBy).initials) : '') + '</span></span>' + PJ.st(tone, x.state || (cur ? 'bieżąca' : 'archiwalna')) +
        (cur ? '' : '<button class="pj-icon-btn is-sm" type="button" data-menu="p21-ver" data-ref="' + d.id + ':' + x.v + '" aria-label="Akcje wersji v' + x.v + '" aria-haspopup="menu">' + icon('more') + '</button>') + '</div>';
    }).join('');
  }
  function sourceRows(d) {
    var cites = d.state === 'gen' ? [] : citesOf(d), per = {};
    cites.forEach(function (c) { per[c[0]] = (per[c[0]] || 0) + 1; });
    return d.sources.map(function (id) {
      var it = D.item(id);
      if (!it) return '';
      var n = per[id] || 0, ty = D.itemTypes[it.type] || D.itemTypes.file;
      return '<button class="pj-row" type="button" data-entity="item:' + id + '" data-peek="item:' + id + '"><span class="cell-ico" data-it="' + it.type + '">' + icon(ty.icon) + '</span><span class="cell-2"><span class="cell-title">' + esc(it.name) + (it.conf ? ' ' + icon('lock', 'icon-sm') : '') + '</span>' +
        '<span class="cell-sub">' + (isReady(it) ? n + ' ' + PJ.plural(n, 'przypis', 'przypisy', 'przypisów') : 'w kolejce Danych: jeszcze nie cytowany') + '</span></span></button>';
    }).join('');
  }
  function showDoc(d, o) {
    o = o || {};
    ctxDoc = d.id;
    var conf = d.sources.map(D.item).filter(function (it) { return it && it.conf; }).length;
    PJ.ctx({
      type: 'Dokument · ' + typeLabel(d), icon: TYPES[d.type][1], key: 'v' + d.v, title: d.title, conf: d.conf,
      sub: STATES[d.state][1] + (d.release ? ' · wydanie ' + esc(d.release) : '') + (d.cra ? ' · ' + esc(d.cra) : ''),
      openTab: { id: 'doc:' + d.id, icon: 'book', title: d.title, href: 'p21-dokumentacja.html?scene=edytor&doc=' + d.id },
      menu: function () { return rowMenu(d); },
      tabs: [
        { id: 'szczegoly', label: 'Szczegóły', render: function () {
          return approvalSteps(d) + sectionsBox(d) +
            '<dl class="pj-props">' + [['Typ', esc(typeLabel(d))], ['Stan', stateChip(d)], ['Wersja', 'v' + d.v + (approvedV(d) ? ' <span class="pj-muted">zatwierdzona v' + approvedV(d) + '</span>' : '')], ['Autor', authorHtml(d)],
              ['Przegląd', d.reviewer ? PJ.who(d.reviewer) + ' <span class="pj-muted">' + F.timeOrDt(d.reviewed) + '</span>' : ''], ['Zatwierdza', PJ.who(d.approver)], ['Wydanie', d.release ? '<button class="pj-link" type="button" data-entity="release:' + d.release + '">' + esc(d.release) + '</button>' : ''],
              ['CRA', d.cra ? esc(d.cra) : ''], ['Dowód', d.evidence ? PJ.st('info', 'zatwierdzona wersja dla ' + d.evidence, 'lock') : ''], ['Poufne', d.conf ? PJ.confBadge() + '<span class="pj-muted">' + conf + ' ' + PJ.plural(conf, 'źródło poufne', 'źródła poufne', 'źródeł poufnych') + ', tylko model lokalny</span>' : ''], ['Komentarze', d.comments ? String(d.comments) : '']]
              .filter(function (r) { return r[1]; }).map(function (r) { return '<dt>' + r[0] + '</dt><dd>' + r[1] + '</dd>'; }).join('') + '</dl>' +
            '<div class="pj-actions">' + primaryFor(d, true) + '<button class="btn btn-sm" type="button" data-p21-act="edit" data-id="' + d.id + '">' + icon('edit') + 'Otwórz w edytorze</button></div>';
        } },
        { id: 'zrodla', label: 'Źródła', n: d.sources.length, render: function () {
          return '<div class="pj-muted p21-note">Klik otwiera element danych. Przypisy w treści wskazują konkretny fragment.</div><div>' + sourceRows(d) + '</div>';
        } },
        { id: 'wersje', label: 'Wersje', n: d.versions.length, render: function () { return '<div>' + versionRows(d) + '</div>'; } }
      ]
    }, { tab: o.keepTab ? undefined : o.tab });
  }

  // =============================================================================
  // Actions: send, approve (with a check of flagged sentences), export, versions, delete
  // =============================================================================
  function stamp() { return TODAY + 'T10:30'; }
  function afterChange(d) { refreshRow(d); renderEditorFor(d); }
  function sendToApproval(d) {
    var before = d.state;
    d.state = 'przeglad';
    d.versions[d.versions.length - 1].state = 'do zatwierdzenia';
    d.changed = stamp();
    afterChange(d);
    PJ.toast('Wysłano do zatwierdzenia: ' + d.title + ' · zatwierdza ' + D.person(d.approver).name, { undo: function () { d.state = before; delete d.versions[d.versions.length - 1].state; afterChange(d); } });
  }
  function approve(d) {
    var checks = checksOf(d), vv = d.versions[d.versions.length - 1];
    var w = PJ.window({ title: 'Zatwierdź dokument', icon: 'badge-check', size: 'sm',
      body: '<div class="p21-approve"><p>Zatwierdzasz wersję <b>v' + d.v + '</b> dokumentu <b>' + esc(d.title) + '</b>. Zatwierdzona wersja jest zamrożona; dalsze zmiany tworzą nową wersję.</p>' +
        (d.reviewer ? '<div class="p21-mini">' + icon('check-circle') + '<span>Przegląd merytoryczny: ' + esc(D.person(d.reviewer).name) + ', ' + F.dt(d.reviewed) + '</span></div>' : '') +
        '<div class="p21-mini">' + icon('link') + '<span>' + citesOf(d).length + ' przypisów do ' + d.sources.length + ' elementów danych</span></div>' +
        (checks ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + checks + ' ' + PJ.plural(checks, 'zdanie oznaczone', 'zdania oznaczone', 'zdań oznaczonych') + ' przez agenta</div><div class="pj-box-text">Agent nie potwierdził ich w danych projektu.</div>' +
          '<label class="p21-check"><input type="checkbox" data-p21-ok> Oznaczone zdania są sprawdzone</label></div>' : '') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p21-confirm' + (checks ? ' disabled' : '') + '>' + icon('badge-check') + 'Zatwierdź v' + d.v + '</button>',
      onOpen: function (bd) {
        var ok = bd.querySelector('[data-p21-confirm]'), box = bd.querySelector('[data-p21-ok]');
        if (box) box.addEventListener('change', function () { ok.disabled = !box.checked; });
        ok.addEventListener('click', function () {
          w.close();
          var before = { state: d.state, vstate: vv.state }, flagged = [];
          contentOf(d).forEach(function (s) { s.ps.forEach(function (p) { p.forEach(function (x) { if (x && x.q && !x.checked) { x.checked = true; flagged.push(x); } }); }); });
          d.state = 'ok'; vv.state = 'zatwierdzona'; vv.approvedBy = D.me; d.changed = stamp();
          afterChange(d);
          PJ.toast('Zatwierdzono v' + d.v + ': ' + d.title, { icon: 'badge-check', undo: function () { d.state = before.state; vv.state = before.vstate; delete vv.approvedBy; flagged.forEach(function (x) { x.checked = false; }); afterChange(d); } });
        });
      } });
  }
  function exportPdf(d) { PJ.toast('Eksport PDF: ' + d.title + ' v' + d.v + ' z przypisami jako odnośnikami do źródeł', { icon: 'download' }); }
  function duplicate(d) {
    var copy = mk({ id: d.id + '-k' + Date.now().toString(36), title: d.title + ' (kopia)', type: d.type, state: 'szkic', author: D.me, approver: d.approver === D.me ? d.author : d.approver, release: d.release, sources: d.sources.slice(), changed: stamp(), outline: d.outline, content: d.content,
      versions: [v(1, stamp(), D.me, 'kopia v' + d.v + ' dokumentu ' + d.title)] });
    docsOf(PJ.project().id).unshift(copy);
    t.addRows([copy], { top: true, flash: true });
    PJ.toast('Utworzono kopię: ' + copy.title, { undo: function () { removeDoc(copy, true); } });
  }
  function newVersion(d) {
    var before = d.state;
    d.versions.push(v(d.v + 1, stamp(), D.me, 'nowa wersja z v' + d.v));
    d.v = d.v + 1; d.state = 'szkic'; d.changed = stamp();
    afterChange(d);
    PJ.toast('Nowa wersja v' + d.v + ' (szkic); v' + (d.v - 1) + ' zostaje zatwierdzona', { undo: function () { d.versions.pop(); d.v = d.v - 1; d.state = before; afterChange(d); } });
  }
  function restoreVersion(d, n) {
    d.versions.push(v(d.v + 1, stamp(), D.me, 'przywrócona treść v' + n));
    d.v = d.v + 1; var before = d.state; d.state = 'szkic'; d.changed = stamp();
    afterChange(d);
    PJ.toast('Treść v' + n + ' przywrócona jako szkic v' + d.v, { undo: function () { d.versions.pop(); d.v = d.v - 1; d.state = before; afterChange(d); } });
  }
  function compareVersion(d, n) {
    var a = contentOf(d)[0], w = PJ.window({ title: 'Porównanie v' + n + ' → v' + d.v, icon: 'diff', size: 'lg',
      body: '<div class="p21-diff"><section><div class="pj-sec-title">' + icon('history') + 'v' + n + '</div><div class="p21-diff-col"><h4>' + esc(a.h) + '</h4><p class="is-del">' + esc(plain(a.ps[0]).slice(0, 140)) + '</p></div></section>' +
        '<section><div class="pj-sec-title">' + icon('file-text') + 'v' + d.v + ' (bieżąca)</div><div class="p21-diff-col"><h4>' + esc(a.h) + '</h4><p class="is-add">' + esc(plain(a.ps[0])) + '</p></div></section></div>' +
        '<div class="pj-muted p21-note">Różnice liczone po sekcjach; przypisy porównywane po fragmencie, który cytują.</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Zamknij</button><button class="btn" type="button" data-p21-restore>' + icon('restore') + 'Przywróć v' + n + ' jako szkic</button>',
      onOpen: function (bd) { bd.querySelector('[data-p21-restore]').addEventListener('click', function () { w.close(); restoreVersion(d, n); }); } });
  }
  function plain(parts) { return parts.map(function (x) { return typeof x === 'string' ? x : x.q || (x.label || ''); }).join(''); }

  // ----- delete: the shared impact window of the set (PJ.impactWindow), then a toast with "Cofnij" -----
  var impactWindow = PJ.impactWindow;
  function deleteDoc(d) {
    var cites = citesOf(d).length, pv = d.versions.length, exported = d.state === 'ok';
    impactWindow({
      title: 'Przenieś dokument do kosza', icon: TYPES[d.type][1], name: d.title, kicker: typeLabel(d) + ' · v' + d.v + ' · ' + STATES[d.state][1],
      gone: [['history', pv + ' ' + PJ.plural(pv, 'wersja', 'wersje', 'wersji'), 'cała historia zmian i zatwierdzeń'], ['link', cites + ' ' + PJ.plural(cites, 'przypis', 'przypisy', 'przypisów'), 'odnośniki do ' + d.sources.length + ' elementów danych'],
        ['message', (d.comments || 0) + ' ' + PJ.plural(d.comments || 0, 'komentarz', 'komentarze', 'komentarzy'), 'wątki przy sekcjach']],
      stays: [['database', d.sources.length + ' ' + PJ.plural(d.sources.length, 'element danych', 'elementy danych', 'elementów danych'), 'źródła zostają w Danych bez zmian'], ['download', 'pliki wyeksportowane wcześniej', exported ? 'PDF wysłane poza TentaFlow nie wracają' : 'dokument nie był eksportowany']],
      undo: d.evidence ? 'Archiwizacja zdejmuje dokument z listy, ale wszystkie wersje i przypisy zostają jako dowód; przywrócisz go z archiwum projektu.'
        : 'Dokument trafia do kosza projektu na ' + BIN_DAYS + ' dni (ustawienia retencji), czyli do ' + F.date(BIN_UNTIL) + '. Przywrócisz go w Koszu; po tym terminie zniknie trwale.',
      blocks: d.evidence ? ['Zatwierdzona wersja jest dowodem zgodności CRA dla wydania ' + esc(d.evidence) + ' (' + esc(d.cra || 'dokumentacja techniczna') + '). Polityka organizacji i zobowiązania umowne: dowody wydań przechowujemy 10 lat od wprowadzenia wydania do obrotu.', 'Zamiast usuwać, zarchiwizuj dokument: zniknie z listy, a dowód zostanie.'] : null,
      blockTip: 'Dowód wydania: polityka przechowywania 10 lat', alt: d.evidence ? { label: 'Archiwizuj', icon: 'archive', run: function () { removeDoc(d, false, 'Zarchiwizowano: ' + d.title + ' · dowód CRA zostaje'); } } : null,
      confirm: 'Przenieś do kosza', onConfirm: function () { removeDoc(d, false); }
    });
  }
  function removeDoc(d, quiet, text) {
    var list = docsOf(PJ.project().id), at = list.indexOf(d), tabId = 'doc:' + d.id;
    if (at < 0) return;
    list.splice(at, 1);
    t.setRows(t.all().filter(function (x) { return x !== d; }));
    if (ctxDoc === d.id) { ctxDoc = null; PJ.ctx(null); }
    if (doc.querySelector('.pj-tab[data-tab="' + tabId + '"]')) PJ.closeTab(tabId);
    if (quiet) return;
    PJ.toast(text || 'Przeniesiono do kosza: ' + d.title + ' · ' + BIN_DAYS + ' dni na przywrócenie', { icon: text ? 'archive' : 'trash',
      undo: function () { list.splice(at, 0, d); t.setRows(list.slice()); t.activate(d.id, { open: false }); },
      action: text ? null : { label: 'Kosz', run: function () { location.href = 'p28-kosz.html?scene=kosz'; } } });
  }

  // ----- row menu and version menu -----
  function rowMenu(d) {
    var items = [{ header: d.title }, { label: 'Otwórz w edytorze', icon: 'edit', kbd: 'Enter', run: function () { openEditor(d); } }];
    if (d.state === 'szkic') items.push({ label: 'Wyślij do zatwierdzenia', icon: 'send', run: function () { sendToApproval(d); } });
    if (d.state === 'przeglad') items.push(canApprove(d) ? { label: 'Zatwierdź', icon: 'badge-check', run: function () { approve(d); } } : { label: 'Zatwierdź', icon: 'badge-check', disabled: approverTip(d) });
    if (d.state === 'ok') items.push({ label: 'Nowa wersja', icon: 'plus', run: function () { newVersion(d); } });
    items.push({ label: 'Historia wersji', icon: 'history', run: function () { t.activate(d.id, { open: false }); showDoc(d, { tab: 'wersje' }); } },
      { label: 'Eksportuj PDF', icon: 'download', run: function () { exportPdf(d); } },
      { label: 'Duplikuj', icon: 'copy', run: function () { duplicate(d); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/' + PJ.project().id + '/dokumentacja/' + d.id, 'Link do dokumentu skopiowany'); } },
      { sep: true },
      d.evidence ? { label: 'Archiwizuj', icon: 'archive', run: function () { removeDoc(d, false, 'Zarchiwizowano: ' + d.title + ' · dowód CRA zostaje'); } } : null,
      { label: 'Przenieś do kosza', icon: 'trash', danger: true, run: function () { deleteDoc(d); } });
    return items.filter(Boolean);
  }
  PJ.registerMenu('p21-row', function (anchor, id) { var d = findDoc(id); return d ? rowMenu(d) : []; });
  PJ.registerMenu('p21-ver', function (anchor, ref) {
    var parts = ref.split(':'), d = findDoc(parts[0]), n = +parts[1];
    if (!d) return [];
    return [{ header: 'Wersja v' + n }, { label: 'Porównaj z bieżącą', icon: 'diff', run: function () { compareVersion(d, n); } }, { label: 'Przywróć jako szkic', icon: 'restore', run: function () { restoreVersion(d, n); } },
      { label: 'Eksportuj PDF tej wersji', icon: 'download', run: function () { PJ.toast('Eksport PDF: ' + d.title + ' v' + n, { icon: 'download' }); } }];
  });

  // =============================================================================
  // Editor tab: bar, rail (approval, outline, sources), document with footnotes and flagged sentences
  // =============================================================================
  var activeFn = null;
  function partHtml(x, d, state) {
    if (typeof x === 'string') return esc(x);
    if (x.fn) {
      state.n++;
      var n = state.n, it = D.item(x.fn[0]);
      return '<button class="p21-fn' + (activeFn === d.id + ':' + n ? ' is-active' : '') + '" type="button" contenteditable="false" data-fn="' + x.fn[0] + ':' + x.fn[1] + '" data-fn-n="' + n + '" data-peek="item:' + x.fn[0] + '" aria-label="Przypis ' + n + ': ' + esc(it ? it.name : '') + '">' + n + '</button>';
    }
    if (x.q) { state.q++; return '<mark class="p21-q' + (x.checked ? ' is-checked' : '') + '" data-q="' + (state.q - 1) + '" data-tip="' + esc(x.checked ? 'Sprawdzone' : x.why) + '" data-tip-wide>' + esc(x.q) + '</mark>'; }
    if (x.pend) { var pi = D.item(x.pend); return '<button class="p21-pend" type="button" contenteditable="false" data-entity="item:' + x.pend + '" data-tip="Element czeka w kolejce Danych; przypis pojawi się po przetworzeniu">' + icon('hourglass') + esc(pi ? pi.name : x.pend) + '</button>'; }
    if (x.ref) return '<button class="p21-ref" type="button" contenteditable="false" data-open-tab="' + x.ref + '" data-peek="' + x.ref + '">' + esc(x.label) + '</button>';
    return '';
  }
  function docHtml(d) {
    var state = { n: 0, q: 0 };
    return contentOf(d).map(function (s, i) {
      return '<section data-sec="' + i + '"><h2>' + (i + 1) + '. ' + esc(s.h) + '</h2>' + s.ps.map(function (p, pi) {
        var html = '<p>' + p.map(function (x) { return partHtml(x, d, state); }).join('') + '</p>';
        var fix = d.fix && d.fix[i + ':' + pi];
        if (fix) html += '<div class="p21-fix" contenteditable="false" data-fix="' + i + ':' + pi + '"><div class="p21-fix-head">' + icon('bot') + '<b>Propozycja agenta</b><span class="pj-muted">' + AGENT.model + ' · na podstawie danych projektu</span></div>' +
          '<p>' + partHtml(fix[0], d, state) + ' ' + esc(fix[1]) + '</p><div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-p21-fix="yes">' + icon('check') + 'Przyjmij</button><button class="btn btn-sm btn-ghost" type="button" data-p21-fix="no">Odrzuć</button></div></div>';
        return html;
      }).join('') + '</section>';
    }).join('');
  }
  function editorHtml(d) {
    var checks = checksOf(d), cites = citesOf(d), outline = contentOf(d);
    var draft = d.draft ? '<span class="p21-saved">' + icon('check') + 'szkic v' + (d.v + 1) + ' zapisany ' + d.draft + '</span>' : '<span class="p21-saved">' + icon('clock') + 'zmieniono ' + F.timeOrDt(d.changed) + '</span>';
    return '<div class="p21-ed" data-doc="' + d.id + '">' +
      '<div class="p21-ed-bar"><span class="cell-ico" data-dt="' + d.type + '">' + icon(TYPES[d.type][1]) + '</span><span class="p21-ed-title">' + esc(d.title) + '</span>' + stateChip(d) +
        '<button class="btn btn-ghost btn-sm p21-vbtn" type="button" data-menu="p21-vers" data-ref="' + d.id + '" aria-haspopup="menu">v' + d.v + icon('chevron-d') + '</button>' +
        (checks ? '<button class="p21-chk" type="button" data-p21-act="next-q" data-id="' + d.id + '">' + icon('alert') + checks + ' do sprawdzenia</button>' : '') + draft +
        '<button class="btn btn-ghost btn-sm" type="button" data-p21-act="agent" data-id="' + d.id + '">' + icon('bot') + '<span class="pj-btn-text">Popraw z agentem</span></button>' + primaryFor(d, true) +
        '<button class="pj-icon-btn" type="button" data-menu="p21-row" data-ref="' + d.id + '" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="p21-ed-main"><aside class="p21-rail">' +
        '<section><div class="pj-sec-title">' + icon('badge-check') + 'Zatwierdzanie</div>' + approvalSteps(d) + '</section>' + sectionsBox(d) +
        '<section><div class="pj-sec-title">' + icon('list-ordered') + 'Spis treści</div><nav class="p21-toc">' + outline.map(function (s, i) { return '<button type="button" data-p21-toc="' + i + '"><span>' + (i + 1) + '</span>' + esc(s.h) + '</button>'; }).join('') + '</nav></section>' +
        '<section><div class="pj-sec-title">' + icon('database') + 'Źródła<span class="n">' + d.sources.length + '</span></div>' + sourceRows(d) + '</section></aside>' +
        '<div class="p21-ed-scroll"><div class="p21-fmt" role="toolbar" aria-label="Formatowanie">' +
          [['heading', 'Nagłówek', 'formatBlock'], ['bold', 'Pogrubienie', 'bold'], ['italic', 'Kursywa', 'italic'], ['list', 'Lista', 'insertUnorderedList']].map(function (b) { return '<button class="pj-icon-btn is-sm" type="button" data-p21-fmt="' + b[2] + '" aria-label="' + b[1] + '" data-tip="' + b[1] + '">' + icon(b[0]) + '</button>'; }).join('') +
          '<span class="p21-fmt-sep"></span><button class="btn btn-ghost btn-sm" type="button" data-menu="p21-cite" data-ref="' + d.id + '" aria-haspopup="menu">' + icon('link') + 'Wstaw przypis</button>' +
          '<span class="pj-toolbar-spacer"></span><span class="pj-muted p21-fmt-note">' + cites.length + ' przypisów · klik w numer otwiera fragment źródła</span></div>' +
          '<article class="p21-doc" contenteditable="true" spellcheck="false" aria-label="Treść dokumentu"><h1>' + esc(d.title) + '</h1>' + docHtml(d) + '</article></div></div></div>';
  }
  function tabPage() { return doc.querySelector('.pj-tabpage'); }
  function currentEditor() { var e = doc.querySelector('.p21-ed'); return e && PJ.shell.getAttribute('data-tab') === 'other' ? e : null; }
  function renderEditor(id) {
    var host = tabPage(), d = findDoc(id);
    if (!host) return;
    if (!d) { host.innerHTML = '<div class="pj-page-inner"><div class="pj-empty">' + icon('book') + '<b>Dokumentu nie ma na liście</b><span>Mógł trafić do kosza albo powstał w poprzedniej sesji mockupu.</span><div class="pj-actions"><a class="btn btn-sm" href="p28-kosz.html?scene=kosz">' + icon('trash') + 'Kosz</a></div></div></div>'; return; }
    host.innerHTML = editorHtml(d);
    PJ.hydrate(host);
  }
  function renderEditorFor(d) { var e = currentEditor(); if (e && e.getAttribute('data-doc') === d.id) { var sc0 = e.querySelector('.p21-ed-scroll').scrollTop; renderEditor(d.id); currentEditor().querySelector('.p21-ed-scroll').scrollTop = sc0; } }
  function openEditor(d) {
    if (d.state === 'gen') { PJ.toast('Agent jeszcze pisze ten dokument: ' + (d.progress || 0) + '%', { tone: 'info' }); return; }
    PJ.openTab({ id: 'doc:' + d.id, icon: 'book', title: d.title, render: function () { renderEditor(d.id); } });
  }
  // the editor is the content of its tab (also after a reload restores the tab)
  PJ.tabRenderer('doc:', function (host, tab) { renderEditor(String(tab.id).slice(4)); });
  PJ.registerMenu('p21-vers', function (anchor, id) {
    var d = findDoc(id);
    if (!d) return [];
    return [{ header: 'Wersje' }].concat(d.versions.slice().reverse().map(function (x) {
      return { label: 'v' + x.v + ' · ' + x.note, icon: x.state === 'zatwierdzona' ? 'badge-check' : x.agent ? 'bot' : 'file-text', checked: x.v === d.v, run: function () { if (x.v === d.v) PJ.toast('To jest bieżąca wersja v' + x.v); else compareVersion(d, x.v); } };
    }), [{ sep: true }, { label: 'Historia w panelu', icon: 'history', run: function () { showDoc(d, { tab: 'wersje' }); } }]);
  });
  // "Wstaw przypis": sources of the document first, then other ready elements of the project
  PJ.registerMenu('p21-cite', function (anchor, id) {
    var d = findDoc(id), mine = d.sources.map(D.item).filter(isReady), others = D.itemsOf(PJ.project().id).filter(function (it) { return isReady(it) && d.sources.indexOf(it.id) < 0; }).sort(function (a, b) { return (b.cited || 0) - (a.cited || 0); }).slice(0, 6);
    function item(it) { var ty = D.itemTypes[it.type] || D.itemTypes.file; return { label: it.name, icon: ty.icon, run: function () { insertCite(d, it); } }; }
    return [{ header: 'Źródła dokumentu' }].concat(mine.map(item), [{ sep: true }, { header: 'Inne elementy danych' }], others.map(item), [{ sep: true }, { note: 'Przypis wskazuje fragment najbliższy zaznaczonemu zdaniu.' }]);
  });
  var lastRange = null;
  doc.addEventListener('selectionchange', function () {
    var s = window.getSelection(), art = doc.querySelector('.p21-doc');
    if (art && s && s.rangeCount && art.contains(s.anchorNode)) lastRange = s.getRangeAt(0).cloneRange();
  });
  function insertCite(d, it) {
    var art = doc.querySelector('.p21-doc');
    if (!art) return;
    var n = citesOf(d).length + art.querySelectorAll('.p21-fn.is-new').length + 1;
    var b = PJ.el('<button class="p21-fn is-new" type="button" contenteditable="false" data-fn="' + it.id + ':0" data-fn-n="' + n + '" data-peek="item:' + it.id + '" aria-label="Przypis ' + n + ': ' + esc(it.name) + '">' + n + '</button>');
    if (lastRange && art.contains(lastRange.endContainer)) { var r = lastRange.cloneRange(); r.collapse(false); r.insertNode(b); }
    else { var ps = art.querySelectorAll('p'); ps[ps.length - 1].appendChild(b); }
    var added = d.sources.indexOf(it.id) < 0;
    if (added) d.sources.push(it.id);
    markDraft(d);
    PJ.toast('Wstawiono przypis ' + n + ': ' + it.name + (added ? ' (nowe źródło dokumentu)' : ''), { undo: function () { b.remove(); if (added) d.sources.pop(); } });
  }
  function markDraft(d) {
    var first = !d.draft;
    d.draft = '10:' + (31 + (d.edits = (d.edits || 0) + 1) % 20);
    var saved = doc.querySelector('.p21-saved');
    if (saved) saved.innerHTML = icon('check') + 'szkic v' + (d.v + 1) + ' zapisany ' + d.draft;
    if (first) PJ.toast(d.state === 'ok' || d.state === 'przeglad' ? 'Edytujesz nową wersję v' + (d.v + 1) + ' (szkic). Wersja v' + d.v + ' zostaje bez zmian.' : 'Zmiany zapisują się same w szkicu v' + (d.v + 1), { tone: 'info' });
  }
  function agentFix(d) {
    var w = PJ.window({ title: 'Popraw z agentem', icon: 'bot', size: 'sm',
      body: '<div class="pj-form"><label class="span">Co poprawić</label><textarea class="textarea span" name="ask" rows="3" autofocus>' + (checksOf(d) ? 'Sprawdź zdania oznaczone do sprawdzenia i zaproponuj wersje zgodne z danymi projektu.' : 'Skróć tekst i ujednolić terminologię.') + '</textarea>' +
        '<div class="span pj-actions">' + ['Uzupełnij luki', 'Skróć tekst', 'Ujednolić terminologię', 'Dodaj przykłady'].map(function (x) { return '<button class="pj-fchip" type="button" data-p21-ask="' + x + '">' + esc(x) + '</button>'; }).join('') + '</div>' +
        '<span class="pj-form-hint span">' + AGENT.name + ' · ' + AGENT.model + ' (lokalny). Zmiany pojawią się jako propozycje do przyjęcia; nic nie zapisze się bez Twojej zgody.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p21-go>' + icon('send') + 'Wyślij do agenta</button>',
      onOpen: function (bd) {
        var ta = bd.querySelector('textarea');
        bd.querySelectorAll('[data-p21-ask]').forEach(function (b) { b.addEventListener('click', function () { ta.value = b.getAttribute('data-p21-ask') + '. ' + ta.value; b.classList.add('is-on'); }); });
        bd.querySelector('[data-p21-go]').addEventListener('click', function () {
          w.close();
          var fix = {}, k = 0;
          contentOf(d).forEach(function (s, i) { s.ps.forEach(function (p, pi) { if (p.some(function (x) { return x && x.q && !x.checked; })) fix[i + ':' + pi] = d.id === 'doc-admin' ? ADMIN_FIX[k++] : null; }); });
          Object.keys(fix).forEach(function (key) { if (!fix[key]) delete fix[key]; });
          var n = Object.keys(fix).length;
          if (!n) { PJ.toast('Agent sprawdził ' + citesOf(d).length + ' przypisów: treść zgodna ze źródłami, bez propozycji', { icon: 'bot' }); return; }
          d.fix = fix;
          renderEditorFor(d);
          PJ.toast('Agent przygotował ' + n + ' ' + PJ.plural(n, 'propozycję', 'propozycje', 'propozycji') + ' zmian', { icon: 'bot' });
          var first = doc.querySelector('.p21-fix');
          if (first) first.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' });
        });
      } });
  }
  function applyFix(d, key, yes) {
    var parts = key.split(':'), sec = contentOf(d)[+parts[0]], para = sec.ps[+parts[1]], fix = d.fix[key];
    delete d.fix[key];
    if (yes) {
      var old = para.slice();
      sec.ps[+parts[1]] = para.map(function (x) { return x && x.q && !x.checked ? fix[1] + ' ' : x; }).concat([fix[0]]);
      markDraft(d);
      renderEditorFor(d); refreshRow(d);
      PJ.toast('Przyjęto propozycję agenta', { undo: function () { sec.ps[+parts[1]] = old; d.fix[key] = fix; renderEditorFor(d); } });
    } else { renderEditorFor(d); PJ.toast('Odrzucono propozycję; zdanie zostaje oznaczone', { undo: function () { d.fix[key] = fix; renderEditorFor(d); } }); }
  }
  function qPart(d, idx) { var k = -1, hit = null; contentOf(d).forEach(function (s) { s.ps.forEach(function (p) { p.forEach(function (x) { if (x && x.q && ++k === idx) hit = x; }); }); }); return hit; }

  // ----- clicks inside the editor and the panel -----
  doc.addEventListener('click', function (e) {
    var b, ed = e.target.closest && e.target.closest('.p21-ed'), d = ed ? findDoc(ed.getAttribute('data-doc')) : null;
    if ((b = e.target.closest('[data-p21-act]'))) {
      var dd = findDoc(b.getAttribute('data-id')), act = b.getAttribute('data-p21-act');
      if (!dd || b.getAttribute('aria-disabled') === 'true') return;
      if (act === 'send') sendToApproval(dd); else if (act === 'approve') approve(dd); else if (act === 'pdf') exportPdf(dd); else if (act === 'edit') openEditor(dd); else if (act === 'agent') agentFix(dd);
      else if (act === 'next-q') { var m = doc.querySelector('.p21-q:not(.is-checked)'); if (m) { m.scrollIntoView({ block: 'center', behavior: reduce ? 'auto' : 'smooth' }); m.classList.add('is-flash'); setTimeout(function () { m.classList.remove('is-flash'); }, 1200); } }
      return;
    }
    if ((b = e.target.closest('[data-p21="new"], [data-p21="clear"]'))) {
      var w = b.getAttribute('data-p21');
      if (w === 'new') { if (b.getAttribute('aria-disabled') !== 'true') openNew(); }
      else if (w === 'clear') { chips.clear(); }
      return;
    }
    if (!d) return;
    if ((b = e.target.closest('.p21-fn'))) {
      e.preventDefault();
      var fn = b.getAttribute('data-fn').split(':');
      activeFn = d.id + ':' + b.getAttribute('data-fn-n');
      ed.querySelectorAll('.p21-fn.is-active').forEach(function (x) { x.classList.remove('is-active'); });
      b.classList.add('is-active');
      PJ.showEntity('item:' + fn[0], { tab: 'fragmenty', highlight: +fn[1] });
      return;
    }
    if ((b = e.target.closest('.p21-q'))) {
      var idx = +b.getAttribute('data-q'), part = qPart(d, idx);
      if (!part) return;
      PJ.menu(b, [{ header: part.checked ? 'Zdanie sprawdzone' : 'Do sprawdzenia' }, { note: part.why }].concat(part.ref ? [{ label: 'Otwórz ' + part.ref.split(':')[1], icon: 'external', run: function () { PJ.openTab({ ref: part.ref }); } }] : [],
        [{ label: part.checked ? 'Oznacz ponownie do sprawdzenia' : 'Oznacz jako sprawdzone', icon: 'check', run: function () { part.checked = !part.checked; renderEditorFor(d); refreshRow(d); PJ.toast(part.checked ? 'Zdanie oznaczone jako sprawdzone' : 'Zdanie znów do sprawdzenia', { undo: function () { part.checked = !part.checked; renderEditorFor(d); } }); } },
          { label: 'Poproś agenta o poprawkę', icon: 'bot', run: function () { agentFix(d); } }]));
      return;
    }
    if ((b = e.target.closest('[data-p21-fix]'))) { applyFix(d, b.closest('[data-fix]').getAttribute('data-fix'), b.getAttribute('data-p21-fix') === 'yes'); return; }
    if ((b = e.target.closest('[data-p21-toc]'))) { var s = ed.querySelector('section[data-sec="' + b.getAttribute('data-p21-toc') + '"]'); if (s) s.scrollIntoView({ block: 'start', behavior: reduce ? 'auto' : 'smooth' }); return; }
    if ((b = e.target.closest('[data-p21-fmt]'))) {
      var cmd = b.getAttribute('data-p21-fmt'), sel = window.getSelection(), art = ed.querySelector('.p21-doc');
      if (!sel || !sel.rangeCount || sel.isCollapsed || !art.contains(sel.anchorNode)) { art.focus(); PJ.toast('Zaznacz tekst w dokumencie, a potem wybierz: ' + b.getAttribute('aria-label').toLowerCase(), { tone: 'info' }); return; }
      doc.execCommand(cmd, false, cmd === 'formatBlock' ? 'h2' : null);
      markDraft(d);
    }
  });
  doc.addEventListener('input', function (e) { var ed = e.target.closest && e.target.closest('.p21-ed'); if (ed) markDraft(findDoc(ed.getAttribute('data-doc'))); });

  // =============================================================================
  // New document: template or data, then the agent writes with visible progress (window and table row)
  // =============================================================================
  var gen = null;
  function openNew(preset) {
    var p = PJ.project();
    if (!hasModule(p)) return;
    preset = preset || {};
    var tplId = preset.tpl || (p.template === 'dokumenty' ? 'offer' : 'instr-user'), mode = preset.mode || 'data';
    var picked = (preset.sources || suggestSources(tplId)).slice();
    var w = PJ.window({ title: 'Nowy dokument', icon: 'sparkles', size: 'lg', body: '<div class="p21-new" data-p21-new></div>',
      foot: '<span class="p21-new-foot" data-p21-foot></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p21-create>' + icon('sparkles') + 'Generuj szkic</button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p21-new]'), create = bd.querySelector('[data-p21-create]');
        var state = { tpl: tplId, mode: mode, title: preset.title || defaultTitle(tplId), ask: preset.ask || '', release: preset.release || (p.id === 'nextapp' ? '2.5.0' : ''), approver: preset.approver || (tpl(tplId).approver || (p.pm === D.me ? 'kd' : p.pm)) };
        function confCount() { return picked.map(D.item).filter(function (it) { return it && it.conf; }).length; }
        function draw() {
          var items = picked.map(D.item).filter(Boolean), chunks = items.reduce(function (s, it) { return s + (it.chunks || 0); }, 0);
          host.innerHTML = '<div class="p21-modes">' + [['data', 'bot', 'Z danych', 'Agent pisze szkic z wybranych elementów danych, z przypisami do fragmentów.'], ['tpl', 'list-ordered', 'Z szablonu', 'Pusty dokument z sekcjami szablonu do napisania samodzielnie.'], ['blank', 'file-text', 'Pusty', 'Bez sekcji i bez źródeł.']].map(function (m) {
              return '<label class="pj-option"><input type="radio" name="p21-mode" value="' + m[0] + '"' + (state.mode === m[0] ? ' checked' : '') + '><span><b>' + icon(m[1]) + ' ' + m[2] + '</b><span>' + m[3] + '</span></span></label>';
            }).join('') + '</div>' +
            '<div class="pj-form">' +
              '<label for="p21-tpl">Szablon</label><select class="select" id="p21-tpl" name="tpl"' + (state.mode === 'blank' ? ' disabled' : '') + '>' + TEMPLATES.filter(function (x) { return x.id !== 'offer' || p.type === 'wiedza'; }).map(function (x) { return '<option value="' + x.id + '"' + (x.id === state.tpl ? ' selected' : '') + '>' + esc(x.label) + '</option>'; }).join('') + '</select>' +
              '<label for="p21-title">Tytuł</label><input class="input" id="p21-title" name="title" value="' + esc(state.title) + '" autocomplete="off">' +
              (state.mode === 'data' ? '<label>Źródła</label><div class="p21-srcs">' + items.map(function (it) { var ty = D.itemTypes[it.type] || D.itemTypes.file; return '<span class="pj-fchip is-on" data-peek="item:' + it.id + '">' + icon(ty.icon) + esc(it.name) + (it.conf ? icon('lock') : '') + '<button class="pj-fchip-x" type="button" data-p21-unpick="' + it.id + '" aria-label="Usuń źródło ' + esc(it.name) + '">' + icon('x') + '</button></span>'; }).join('') +
                '<button class="pj-fchip" type="button" data-p21-pick aria-haspopup="menu">' + icon('plus') + 'Dodaj źródło</button></div>' +
                '<span class="pj-form-hint">' + items.length + ' ' + PJ.plural(items.length, 'element', 'elementy', 'elementów') + ', ' + F.int(chunks) + ' fragmentów' + (confCount() ? ' · ' + confCount() + ' poufne: tylko model lokalny, dokument dostanie oznaczenie poufne' : '') + '</span>' +
                '<label for="p21-ask">Polecenie</label><textarea class="textarea" id="p21-ask" name="ask" rows="2" placeholder="Dla kogo, co ma się znaleźć, czego unikać">' + esc(state.ask) + '</textarea>' +
                '<label>Agent</label><div class="p21-agentline">' + agentAv('sm') + '<span><b>' + AGENT.name + '</b> · ' + AGENT.model + ' (lokalny)</span><span class="pj-muted">zdania bez źródła oznaczy do sprawdzenia</span></div>' : '') +
              (p.id === 'nextapp' ? '<label for="p21-rel">Wydanie</label><select class="select" id="p21-rel" name="release">' + ['2.5.0', '2.4.4', ''].map(function (r) { return '<option value="' + r + '"' + (r === state.release ? ' selected' : '') + '>' + (r || 'bez wydania') + '</option>'; }).join('') + '</select>' : '') +
              '<label for="p21-appr">Zatwierdza</label><select class="select" id="p21-appr" name="approver">' + D.people.map(function (x) { return '<option value="' + x.id + '"' + (x.id === state.approver ? ' selected' : '') + '>' + esc(x.name + ' · ' + x.functions[0]) + '</option>'; }).join('') + '</select>' +
              '<span class="pj-form-hint">Zatwierdzający musi być inną osobą niż autor.</span>' +
            '</div>';
          create.innerHTML = state.mode === 'data' ? icon('sparkles') + 'Generuj szkic' : icon('plus') + 'Utwórz';
          bd.querySelector('[data-p21-foot]').textContent = state.mode === 'data' ? 'Generowanie trwa kilkanaście sekund; okno można zamknąć.' : '';
          PJ.hydrate(host);
        }
        draw();
        host.addEventListener('change', function (e) {
          var n = e.target.name;
          if (n === 'p21-mode') { state.mode = e.target.value; draw(); }
          else if (n === 'tpl') { state.tpl = e.target.value; state.title = defaultTitle(state.tpl); picked = suggestSources(state.tpl); if (tpl(state.tpl).approver) state.approver = tpl(state.tpl).approver; draw(); }
          else if (n === 'release' || n === 'approver') state[n] = e.target.value;
        });
        host.addEventListener('input', function (e) { if (e.target.name === 'title' || e.target.name === 'ask') state[e.target.name] = e.target.value; });
        host.addEventListener('click', function (e) {
          var b;
          if ((b = e.target.closest('[data-p21-unpick]'))) { picked = picked.filter(function (id) { return id !== b.getAttribute('data-p21-unpick'); }); draw(); }
          else if ((b = e.target.closest('[data-p21-pick]'))) {
            var cand = D.itemsOf(p.id).filter(function (it) { return isReady(it) && picked.indexOf(it.id) < 0; }).sort(function (a, c) { return (c.cited || 0) - (a.cited || 0); }).slice(0, 10);
            PJ.menu(b, [{ header: 'Elementy danych · ' + p.name }].concat(cand.map(function (it) { var ty = D.itemTypes[it.type] || D.itemTypes.file; return { label: it.name, icon: ty.icon, run: function () { picked.push(it.id); draw(); } }; }), [{ sep: true }, { note: 'Najczęściej cytowane elementy; wszystkie są w module Dane.' }]));
          }
        });
        create.addEventListener('click', function () {
          if (!state.title.trim()) { host.querySelector('[name="title"]').focus(); PJ.toast('Wpisz tytuł dokumentu', { tone: 'warn' }); return; }
          // the author is the signed-in person, so the approver has to be someone else (separation of duties)
          if (state.approver === D.me) { PJ.toast('Zatwierdzający musi być inną osobą niż autor', { tone: 'warn' }); return; }
          var d = mk({ id: 'new-' + Date.now().toString(36), title: state.title.trim(), type: tpl(state.tpl).type, state: state.mode === 'data' ? 'gen' : 'szkic', author: D.me, agent: state.mode === 'data', approver: state.approver, release: state.release || undefined,
            sources: state.mode === 'data' ? picked.slice() : [], changed: stamp(), outline: state.mode === 'blank' ? ['Treść'] : tpl(state.tpl).outline.slice(), conf: state.mode === 'data' && confCount() > 0,
            versions: [v(1, stamp(), D.me, state.mode === 'data' ? 'szkic agenta z ' + picked.length + ' elementów danych' : 'z szablonu ' + tpl(state.tpl).label, { agent: state.mode === 'data' })] });
          if (state.mode !== 'data') d.content = d.outline.map(function (h) { return { h: h, ps: [['']] }; });
          docsOf(p.id).unshift(d);
          t.addRows([d], { top: true, flash: true });
          if (state.mode === 'data') { runGeneration(d, host, bd, w); }
          else { w.close(); PJ.toast('Utworzono: ' + d.title, { undo: function () { removeDoc(d, true); } }); openEditor(d); }
        });
      } });
    return w;
  }
  function defaultTitle(tplId) {
    var p = PJ.project(), r = p.id === 'nextapp' ? ' NextApp 2.5' : p.id === 'tentaflow' ? ' TentaFlow 0.4' : '';
    return tpl(tplId).label + r;
  }
  function suggestSources(tplId) {
    var p = PJ.project(), items = D.itemsOf(p.id).filter(isReady);
    var want = { 'instr-user': ['specyfikacja', 'dokumentacja', 'spotkanie'], 'instr-admin': ['specyfikacja', 'api', 'architektura'], release: ['2.5', 'wydanie'], 'cra-2': ['cra', 'bezpieczeństwo'], 'cra-7': ['cra', 'bezpieczeństwo', 'architektura'], tech: ['architektura', 'api', 'kod'], policy: ['bezpieczeństwo'], offer: ['przetarg'] }[tplId] || [];
    var hit = items.filter(function (it) { return !it.conf && (it.labels || []).some(function (l) { return want.indexOf(l) >= 0; }); }).sort(function (a, b) { return (b.cited || 0) - (a.cited || 0); });
    return (hit.length ? hit : items).slice(0, 3).map(function (it) { return it.id; });
  }
  // the agent's run: read sources -> plan -> write sections -> check footnotes -> draft v1. The window and the table row are
  // updated in place (bar, numbers, step marks), so buttons never get replaced while the user may be clicking them.
  function runGeneration(d, host, bd, w) {
    var items = d.sources.map(D.item), chunks = items.reduce(function (s, it) { return s + (it.chunks || 0); }, 0), secs = d.outline.length;
    var steps = [['Czytam źródła', items.length + ' ' + PJ.plural(items.length, 'element', 'elementy', 'elementów') + ', ' + F.int(chunks) + ' fragmentów'], ['Plan dokumentu', secs + ' ' + PJ.plural(secs, 'sekcja', 'sekcje', 'sekcji') + ' z szablonu'],
      ['Piszę sekcje', '0 z ' + secs], ['Sprawdzam przypisy', 'każde zdanie musi mieć fragment źródła'], ['Gotowe', 'szkic v1 do przeglądu']];
    gen = { d: d, timer: 0 };
    var foot = bd.querySelector('.window-foot');
    host.innerHTML = '<div class="p21-gen"><div class="p21-gen-head">' + agentAv() + '<span class="cell-2"><b>' + esc(d.title) + '</b><span class="cell-sub">' + AGENT.name + ' · ' + AGENT.model + ' (lokalny)' + (d.conf ? ' · źródła poufne zostają na węźle helios' : '') + '</span></span><span class="p21-gen-pct" data-g="pct">0%</span></div>' +
      '<div class="pj-progress" data-g="bar"><i style="--p:0"></i></div>' +
      '<ol class="p21-gen-steps">' + steps.map(function (st, i) { return '<li data-g-step="' + i + '"><span class="p21-dot">' + icon('check') + '</span><span><b>' + st[0] + '</b><small>' + st[1] + '</small></span></li>'; }).join('') + '</ol>' +
      '<div data-g="end"><div class="pj-muted p21-note">Możesz zamknąć okno: dokument powstaje w tle, a postęp widać w wierszu tabeli.</div></div></div>';
    PJ.hydrate(host);
    foot.innerHTML = '<button class="btn btn-ghost" type="button" data-p21-stop>Przerwij</button><button class="btn" type="button" data-window-close>' + icon('minus') + 'Zamknij, pisz w tle</button>';
    function g(n) { return host.querySelector('[data-g="' + n + '"]'); }
    function draw() {
      if (!host.isConnected) return;
      var p = d.progress || 0, cur = p >= 100 ? 5 : p >= 85 ? 3 : p >= 25 ? 2 : p >= 10 ? 1 : 0, done = Math.min(secs, Math.max(0, Math.floor((p - 25) / (60 / secs))));
      g('pct').textContent = p + '%';
      g('bar').classList.toggle('is-ok', p >= 100);
      g('bar').firstChild.style.setProperty('--p', p / 100);
      host.querySelectorAll('[data-g-step]').forEach(function (li, i) { li.className = i < cur ? 'is-done' : i === cur ? 'is-current' : ''; });
      host.querySelector('[data-g-step="2"] small').textContent = done + ' z ' + secs + (cur === 2 ? ': ' + d.outline[Math.min(secs - 1, done)] : '');
      if (p >= 100) {
        host.querySelector('[data-g-step="3"] small').textContent = citesOf(d).length + ' przypisów, wszystkie zdania mają źródło';
        g('end').innerHTML = '<div class="pj-box is-agent"><div class="pj-box-title">' + icon('bot') + 'Szkic gotowy</div><div class="pj-box-text">Przejrzyj przypisy i wyślij dokument do zatwierdzenia (' + esc(D.person(d.approver).name) + ').</div></div>';
        foot.innerHTML = '<button class="btn btn-ghost" type="button" data-window-close>Zamknij</button><button class="btn btn-primary" type="button" data-p21-open>' + icon('edit') + 'Otwórz w edytorze</button>';
      }
    }
    // the table row: only the progress cell changes until the draft is ready
    function drawRow() {
      var cell = doc.querySelector('.pj-tr[data-id="' + d.id + '"] .p21-stage');
      if (!cell || d.progress >= 100) { refreshRow(d); return; }
      cell.querySelector('i').style.setProperty('--p', d.progress / 100);
      cell.lastChild.textContent = d.progress + '%';
    }
    foot.addEventListener('click', function (e) {
      if (e.target.closest('[data-p21-open]')) { w.close(); openEditor(d); }
      else if (e.target.closest('[data-p21-stop]')) { clearInterval(gen.timer); gen = null; w.close(); removeDoc(d, true); PJ.toast('Przerwano generowanie: ' + d.title, { tone: 'warn' }); }
    });
    d.progress = 0;
    contentOf(d);
    draw();
    function tick() {
      if (!gen || gen.d !== d) return;
      d.progress = Math.min(100, (d.progress || 0) + (reduce ? 100 : 4));
      if (d.progress >= 100) { clearInterval(gen.timer); gen = null; d.state = 'szkic'; d.changed = stamp(); PJ.toast('Szkic gotowy: ' + d.title + ' · ' + citesOf(d).length + ' przypisów', { icon: 'bot', action: { label: 'Otwórz', run: function () { openEditor(d); } } }); }
      drawRow();
      draw();
    }
    if (reduce) tick(); else gen.timer = setInterval(tick, 260);
  }

  // =============================================================================
  // Project switch: documents of THAT project, or how to switch the module on
  // =============================================================================
  function renderProject() {
    var p = PJ.project(), on = hasModule(p), btn = doc.querySelector('[data-p21="new"]');
    if (emptyEl) { emptyEl.remove(); emptyEl = null; }
    if (btn) { if (on) { btn.removeAttribute('aria-disabled'); btn.removeAttribute('data-tip'); } else { btn.setAttribute('aria-disabled', 'true'); btn.setAttribute('data-tip', 'Moduł Dokumentacja jest wyłączony w tym projekcie'); } }
    chipsHost.hidden = !on;
    if (!on) {
      if (t) t.setRows([]);
      emptyEl = PJ.el('<div class="p21-off"><div class="pj-empty">' + icon('book') + '<b>Dokumentacja nie jest włączona w projekcie ' + esc(p.name) + '</b><span>Szablon „' + esc(D.types[p.template].label) + '” startuje bez tego modułu. Włączenie niczego nie usuwa; dokumenty powstają z danych projektu.</span>' +
        '<div class="pj-actions"><a class="btn btn-primary btn-sm" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Włącz w Ustawieniach projektu</a></div></div></div>');
      bodyHost.appendChild(emptyEl);
      return;
    }
    t.setRows(docsOf(p.id).slice());
    buildChips({});
  }
  PJ.on('project', function () { ctxDoc = null; PJ.ctx(null); renderProject(); });
  PJ.command('doc.new', { title: 'Nowy dokument z danych', icon: 'sparkles', run: function () { openNew(); } });

  // =============================================================================
  // Start and scenes
  // =============================================================================
  buildTable();
  renderProject();
  // a document tab restored from the stored layout gets its editor back
  var activeTab = doc.querySelector('.pj-tab.active[data-tab^="doc:"]');
  if (activeTab) renderEditor(activeTab.getAttribute('data-tab').slice(4));

  if (sc.scene === 'edytor') {
    var ed = findDoc(sc.param('doc') || 'doc-admin') || findDoc('doc-admin');
    t.activate(ed.id, { open: false });
    openEditor(ed);
    var first = doc.querySelector('.p21-ed .p21-fn[data-fn-n="2"]');
    if (first) first.click();
  } else if (sc.scene === 'nowy') {
    openNew({ tpl: 'instr-user', title: 'Import OPC w paczkach - instrukcja dla operatorów', sources: ['d-spec', 'd-arch', 'd-meet-ec'], release: '2.4.4', approver: 'kd',
      ask: 'Opisz import w paczkach po 50 tys. wierszy, obejście dla dużych arkuszy i komunikaty błędów. Dla operatorów Energetyki i Wodociągów.' });
    setTimeout(function () { var c = doc.querySelector('[data-p21-create]'); if (c) c.click(); }, reduce ? 0 : 500);
  } else if (sc.scene === 'usun') {
    var dd = findDoc('doc-dup');
    t.activate(dd.id, { open: false });
    showDoc(dd);
    deleteDoc(dd);
  }
})();
