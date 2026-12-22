// ===== File: p09.js - P09 Testy: release test round 2.5.0-rc.2 seen by the tester EW, and the "Do weryfikacji" queue =====
// Cases are generated deterministically per module so that the totals equal PJ_DATA.testRounds (214 = 138 passed, 6 failed,
// 3 blocked, 4 to retest, 63 to do); failed and retest cases point to the real tasks. Scene "weryfikacja" opens the queue
// with NA-233 from the explorer agent (screenshot, recording, log, 3 occurrences, similar tasks; confirm / duplicate / reject).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  PJ.setMe('ew');
  var body = doc.querySelector('[data-p09="body"]'), bar = doc.querySelector('[data-p09="toolbar"]');
  // the round of the project's release: NextApp 2.5.0-rc.2 or TentaFlow 0.4.0-beta.2 (on tf-beta)
  var TF = PJ.project().id === 'tentaflow', PRODUCT = TF ? 'TentaFlow' : 'NextApp', SPEC_V = TF ? '0.4' : '2.5';
  var R = D.entity('round:' + (TF ? 'tr-04b2' : 'tr-250rc2')), ENV = D.entity('env:' + R.env);
  var view = sc.scene === 'weryfikacja' ? 'verify' : 'cases';

  // =============================================================================
  // Cases of the round
  // =============================================================================
  // module: [prefix, total, passed, failed, blocked, retest, todo] - sums equal the round in PJ_DATA
  var MODS = [
    ['Uprawnienia i hasła', 'UPR', 38, 26, 1, 0, 1, 10], ['OMS / Widok szafy', 'OMS', 42, 25, 2, 0, 0, 15], ['Import OPC', 'OPC', 30, 20, 1, 2, 1, 6],
    ['Procedury zmiany', 'PZM', 26, 18, 0, 0, 1, 7], ['Integracja SDP', 'SDP', 22, 15, 1, 0, 0, 6], ['Dashboard EMI', 'EMI', 28, 19, 1, 0, 1, 7], ['API raportów', 'API', 28, 15, 0, 1, 0, 12]
  ];
  if (TF) MODS = [['Serwisy i mesh', 'SRV', 18, 12, 0, 0, 1, 5], ['Projekty', 'PRJ', 16, 11, 0, 0, 0, 5], ['Przepływy i chat', 'FLW', 14, 7, 1, 0, 0, 6]];
  var TPL_TF = {
    SRV: ['Instalacja usługi z katalogu kreatorem', 'Parowanie nowego węzła mesh kodem QR', 'Test połączenia usługi po instalacji', 'Odinstalowanie usługi z węzła', 'Aktualizacja usługi z paczki wersji', 'Lista węzłów z obciążeniem'],
    PRJ: ['Przełączenie projektu w panelu', 'Lista zadań z GitHuba (PR i CI)', 'Moduł Dane: dodanie pliku', 'Ustawienia projektu: członkowie', 'Kosz projektu: przywrócenie elementu'],
    FLW: ['Przepływ z węzłem modelu lokalnego', 'Limit tokenów w węźle przepływu', 'Chat projektu z przypisami', 'Zmiana modelu w trakcie rozmowy', 'Limit równoległych przebiegów']
  };
  var TPL = TF ? TPL_TF : {
    UPR: ['Logowanie hasłem zgodnym z polityką 12 znaków', 'Blokada konta po 5 nieudanych próbach', 'Zmiana hasła kończy inne sesje', 'Rola Operator widzi tylko swoje moduły', 'Nadanie uprawnień grupie z katalogu', 'Reset hasła linkiem jednorazowym', 'Zmiany uprawnień w dzienniku audytu', 'Sesja wygasa po 30 min bezczynności', 'Uprawnienia szafy dziedziczone z pomieszczenia', 'Eksport listy użytkowników do CSV'],
    OMS: ['Widok szafy z 42 urządzeniami', 'Przeciągnięcie urządzenia między pozycjami U', 'Nakładka Góra szafy: temperatura', 'Kolizja urządzeń w tej samej pozycji U', 'Filtr urządzeń po strefie zasilania', 'Wydruk widoku szafy do PDF', 'Historia zmian w szafie', 'Etykiety urządzeń na froncie', 'Widok tyłu szafy z portami', 'Wyszukiwanie urządzenia po numerze seryjnym'],
    OPC: ['Import arkusza XLSX 50 000 wierszy', 'Mapowanie pól NodeId i BrowseName', 'Import CSV z nagłówkiem', 'Walidacja jednostek przy imporcie', 'Raport błędów importu', 'Anulowanie importu w trakcie', 'Ponowny import tego samego pliku', 'Import ze znacznikami czasu UTC'],
    PZM: ['Utworzenie procedury zmiany', 'Zatwierdzenie dwuetapowe', 'Odrzucenie z komentarzem', 'Powiadomienie e-mail zatwierdzającego', 'Kalendarz okien serwisowych', 'Szablon procedury', 'Eksport procedury do PDF', 'Zmiana zatwierdzającego w trakcie'],
    SDP: ['Zgłoszenie w SDP z alarmu', 'Synchronizacja statusu z SDP', 'Mapowanie kategorii SDP', 'Załącznik z widoku szafy w zgłoszeniu', 'Ponowienie po błędzie API SDP', 'Zamknięcie zgłoszenia w NextApp', 'Komentarz z SDP w historii urządzenia'],
    EMI: ['Wykres mocy z ostatnich 24 h', 'Alarm progu temperatury', 'Eksport pomiarów do CSV', 'Odczyt Modbus co 30 s', 'Odczyt BACnet z czujnika', 'Agregacja dobowa pomiarów', 'Wskaźnik offline przy braku odczytu', 'Jednostki kW i kVA na wykresie'],
    API: ['GET /api/v3/racks zwraca listę szaf', 'Eksport raportu w PDF przez API', 'Token z zakresem reports.read', 'Limit zapytań i odpowiedź 429', 'Paginacja listy urządzeń', 'Odpowiedź zgodna z openapi.yaml', 'Błąd 401 bez tokenu', 'Filtr raportów po dacie']
  };
  // the cases that carry a story: failed, blocked and retest rows point to tasks of NextApp
  var SPECIAL = {
    UPR: { failed: [['Dwukrotne Zapisz w Ustawieniach systemowych zwraca 500', 'NA-233']], retest: [['Rola Audytor nie widzi ustawień systemowych', 'NA-225']] },
    OMS: { failed: [['Kafelek mocy pokazuje kW zamiast kVA przy zasilaniu trójfazowym', 'NA-228'], ['Odświeżenie widoku szafy po imporcie trwa ponad 2 s', null]] },
    OPC: { failed: [['Import CSV z separatorem średnika gubi kolumnę wartości', null]], blocked: [['Import z serwera OPC UA na żywo', null, 'symulator OPC UA niedostępny w test-2.5.0-rc2'], ['Import przyrostowy co 15 minut', null, 'symulator OPC UA niedostępny w test-2.5.0-rc2']], retest: [['Sortowanie po dacie uwzględnia strefę czasową', 'NA-222']] },
    PZM: { retest: [['Data końca nie może być wcześniejsza niż data początku', 'NA-216']] },
    SDP: { failed: [['Zegar SLA pauzuje w statusie Czeka na informacje', 'NA-224']] },
    EMI: { failed: [['Wykres EMI pokazuje ostatni punkt pomiaru', 'NA-232']], retest: [['Kafelek PUE liczy z mocy całkowitej', 'NA-218']] },
    API: { blocked: [['Eksport raportu przez API v3 kontem audytora', null, 'konto test.audytor bez zakresu reports.export']] }
  };
  if (TF) SPECIAL = { SRV: { retest: [['Ponowne parowanie węzła po zmianie klucza', 'TF-147']] }, FLW: { failed: [['Strumień odpowiedzi urywa się po zmianie modelu w trakcie rozmowy', 'TF-148']] } };
  var RES = { passed: ['ok', 'zdany'], failed: ['bad', 'niezdany'], blocked: ['warn', 'zablokowany'], retest: ['info', 'do retestu'], todo: ['muted', 'do wykonania'] };
  var RES_ORDER = { failed: 0, blocked: 1, retest: 2, todo: 3, passed: 4 };
  var rnd = D.rng(250);
  var CASES = [];
  MODS.forEach(function (m) {
    var pre = m[1], sp = SPECIAL[pre] || {}, list = [], tpl = TPL[pre], k = 0;
    function title() { var t = tpl[k % tpl.length] + (k >= tpl.length ? ' · wariant ' + (Math.floor(k / tpl.length) + 1) : ''); k++; return t; }
    [['failed', m[4]], ['blocked', m[5]], ['retest', m[6]], ['passed', m[3]], ['todo', m[7]]].forEach(function (r) {
      for (var i = 0; i < r[1]; i++) {
        var s = (sp[r[0]] || [])[i];
        list.push({ res: r[0], title: s ? s[0] : title(), task: s ? s[1] : null, why: s && s[2] ? s[2] : null });
      }
    });
    list.forEach(function (c, i) {
      var p = c.task || c.res === 'failed' ? 'P1' : rnd() < 0.3 ? 'P1' : rnd() < 0.6 ? 'P2' : 'P3';
      var done = c.res !== 'todo', day = ['2026-11-30', '2026-12-01', '2026-12-02', '2026-12-03'][Math.floor(rnd() * 4)];
      CASES.push({ id: 'TC-' + pre + '-' + String(101 + i), module: m[0], pre: pre, title: c.title, res: c.res, prio: p, task: c.task, why: c.why,
        by: done ? (c.res === 'passed' && rnd() < 0.35 ? 'ag-test' : rnd() < 0.8 ? 'ew' : 'kd') : null, at: done ? day + 'T' + ['09:10', '10:42', '13:05', '14:30', '15:55'][Math.floor(rnd() * 5)] : null,
        rc1: c.res === 'retest' ? 'failed' : c.res === 'todo' ? null : 'passed' });
    });
  });
  var caseById = {};
  CASES.forEach(function (c) { caseById[c.id] = c; });
  function counts(list) { var c = { passed: 0, failed: 0, blocked: 0, retest: 0, todo: 0 }; (list || CASES).forEach(function (x) { c[x.res]++; }); return c; }

  // =============================================================================
  // Toolbar
  // =============================================================================
  var filters = {}, table = null;
  function toolbar() {
    var ACT = 'p09';
    bar.innerHTML = '<div class="segmented p-tsplit" role="group" aria-label="Dział testów"><button type="button" data-testy-go="p23-testy.html"' + (ACT === 'p23' ? ' class="active"' : '') + ' data-tip="Plany, przebiegi i pokrycie ekranów agentów testujących">' + icon('bot') + 'Agenci</button><button type="button" data-testy-go="p09-testy.html"' + (ACT === 'p09' ? ' class="active"' : '') + ' data-tip="Runda testów kandydata wydania: kryteria wyjścia, retesty, kolejka Do weryfikacji">' + icon('flask') + 'Runda <span class="p-tsplit-l">wydania</span></button></div><span class="p-tsplit-sep"></span>' + '<div class="segmented" role="group" aria-label="Widok"><button type="button" data-p09-view="cases"' + (view === 'cases' ? ' class="active"' : '') + '>' + icon('list') + 'Przypadki rundy</button>' +
      '<button type="button" data-p09-view="verify"' + (view === 'verify' ? ' class="active"' : '') + '>' + icon('bot') + 'Do weryfikacji <span class="pj-panel-count" data-p09="vcount">' + queue.length + '</span></button></div>' +
      (view === 'cases' ? '<div class="pj-fchips" data-p09="chips"></div><label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-pj-search="przypadki" placeholder="Szukaj przypadku" aria-label="Szukaj przypadku" autocomplete="off" spellcheck="false"></label>' : '<span class="pj-toolbar-meta">automaty zgłaszają tu podejrzenia błędów; decyzję podejmuje tester</span>') +
      '<span class="pj-toolbar-spacer"></span>' + (view === 'cases' ? '<button class="pj-icon-btn" type="button" data-p09-cols aria-label="Kolumny" data-tip="Kolumny" aria-haspopup="menu">' + icon('columns') + '</button>' : '') +
      '<button class="btn btn-primary" type="button" data-p09-bug>' + icon('bug') + '<span class="pj-btn-text">Zgłoś błąd</span></button>';
    if (view === 'cases') {
      PJ.filterChips(bar.querySelector('[data-p09="chips"]'), { name: 'przypadki', defs: [
        { key: 'modul', label: 'Moduł', icon: 'package', pinned: true, options: MODS.map(function (m) { return { v: m[0], label: m[0], count: m[2] }; }) },
        { key: 'wynik', label: 'Wynik', icon: 'circle-dot', pinned: true, options: Object.keys(RES).map(function (k) { return { v: k, label: RES[k][1], count: counts()[k] }; }) },
        { key: 'prio', label: 'Priorytet', icon: 'flag', options: ['P1', 'P2', 'P3'].map(function (p) { return { v: p, label: p, count: CASES.filter(function (c) { return c.prio === p; }).length }; }) }
      ], onChange: function (v) { filters = v; applyFilter(); renderModules(); } });
      filters = PJ.ui.get('filters', {}).przypadki || {};
    }
  }
  bar.addEventListener('click', function (e) {
    var go = e.target.closest('[data-testy-go]');
    if (go) { if (!go.classList.contains('active')) location.href = go.getAttribute('data-testy-go'); return; }
    var b = e.target.closest('[data-p09-view]');
    if (b) { view = b.getAttribute('data-p09-view'); try { history.replaceState(null, '', location.pathname.split('/').pop() + (view === 'verify' ? '?scene=weryfikacja' : '')); } catch (err) { /* file:// without history */ } markScene(); toolbar(); render(); }
    if (e.target.closest('[data-p09-cols]') && table) table.columnsMenu(e.target.closest('[data-p09-cols]'));
    if (e.target.closest('[data-p09-bug]')) bugWindow(null);
  });
  function markScene() { doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === (view === 'verify' ? 'weryfikacja' : 'domyslna')); }); }

  // =============================================================================
  // Round view: strip (progress, exit criteria, environment, retests) + modules + table
  // =============================================================================
  function stackHtml(c, total) {
    return '<span class="p09-stack">' + ['passed', 'failed', 'blocked', 'retest', 'todo'].map(function (k) { return c[k] ? '<i class="is-' + k + '" style="flex:' + c[k] + '" data-tip="' + RES[k][1] + ': ' + c[k] + '"></i>' : ''; }).join('') + '</span>';
  }
  function stripHtml() {
    var c = counts(), total = CASES.length, exe = c.passed + c.failed, pct = Math.round(exe / (total - c.blocked) * 100);
    var p1 = CASES.filter(function (x) { return x.prio === 'P1'; }), p1ok = p1.filter(function (x) { return x.res === 'passed'; }).length;
    var crit = (TF ? D.tfTasks : D.tasks).filter(function (t) { return t.sev === 'krytyczny' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; });
    var retests = CASES.filter(function (x) { return x.res === 'retest'; }), blocked = CASES.filter(function (x) { return x.res === 'blocked'; });
    var crits = [
      [p1ok === p1.length, 'Wszystkie przypadki P1 zdane', p1ok + ' z ' + p1.length],
      [!crit.length, 'Brak otwartych błędów krytycznych', crit.length ? crit.map(function (t) { return t.key; }).join(', ') + ' w toku' : 'brak'],
      [!retests.length, 'Retesty po poprawkach wykonane', retests.length ? retests.length + ' czeka' : 'wszystkie'],
      [blocked.every(function (x) { return x.why; }), 'Zablokowane mają powód', blocked.length + ' z ' + blocked.length]
    ], met = crits.filter(function (x) { return x[0]; }).length;
    return '<div class="p09-strip">' +
      '<section class="p09-card is-progress"><div class="p09-card-h">' + icon('flask') + 'Postęp rundy<span class="pj-spacer"></span><button class="pj-link p09-small" type="button" data-entity="round:' + R.id + '">szczegóły</button></div>' +
      '<div class="p09-big"><span data-count>' + pct + '%</span><span class="pj-muted">wykonano ' + exe + ' z ' + (total - c.blocked) + ' wykonalnych</span></div>' + stackHtml(c, total) +
      '<div class="p09-legend">' + ['passed', 'failed', 'blocked', 'retest', 'todo'].map(function (k) { return '<button type="button" data-p09-res="' + k + '"><i class="is-' + k + '"></i>' + RES[k][1] + ' <b>' + c[k] + '</b></button>'; }).join('') + '</div></section>' +
      '<section class="p09-card"><div class="p09-card-h">' + icon('target') + 'Kryteria wyjścia<span class="pj-spacer"></span><span class="pj-muted">' + met + ' z ' + crits.length + '</span></div><ul class="p09-crit">' +
      crits.map(function (x) { return '<li class="' + (x[0] ? 'is-ok' : 'is-bad') + '">' + icon(x[0] ? 'check-circle' : 'x-circle') + '<span>' + esc(x[1]) + '</span><span class="pj-muted">' + esc(x[2]) + '</span></li>'; }).join('') + '</ul></section>' +
      '<section class="p09-card' + (ENV.released ? ' is-off' : '') + '"><div class="p09-card-h">' + icon('server') + 'Środowisko<span class="pj-spacer"></span><span class="pj-key">' + esc(ENV.version) + '</span><button class="pj-icon-btn is-sm" type="button" data-menu="p09-env" aria-haspopup="menu" aria-label="Akcje środowiska" data-tip="Edytuj, przedłuż, zwolnij">' + icon('more') + '</button></div>' +
      '<div class="p09-ttl">' + (ENV.released ? PJ.st('muted', 'zwolnione ' + F.date(ENV.released)) : PJ.st(ENV.ttl <= '2026-12-10' ? 'warn' : 'info', 'wygasa ' + F.date(ENV.ttl) + (ENV.ttlNote ? ' ' + ENV.ttlNote : ''), 'hourglass')) + '</div>' +
      '<div class="p09-env"><button class="pj-link p09-url" type="button" data-copy="' + esc(ENV.url) + '" data-copy-label="Adres środowiska skopiowany" data-tip="Kopiuj adres">' + esc(ENV.url.replace('https://', '')) + icon('copy', 'icon-sm') + '</button></div>' +
      '<div class="p09-accounts">' + ENV.accounts.map(function (a) { return '<button class="p09-acc" type="button" data-copy="' + esc(a[1]) + '" data-copy-label="Login ' + esc(a[1]) + ' skopiowany" data-tip="Kopiuj login; hasło w sejfie projektu"><span class="pj-muted">' + esc(a[0]) + '</span><span class="pj-key">' + esc(a[1]) + '</span>' + icon('copy', 'icon-sm') + '</button>'; }).join('') + '</div>' +
      '<button class="btn btn-sm p09-secret" type="button" data-p09-secret>' + icon('key') + 'Kopiuj hasło z sejfu</button></section>' +
      '<section class="p09-card"><div class="p09-card-h">' + icon('refresh') + 'Retesty po poprawkach<span class="pj-spacer"></span><span class="pj-panel-count">' + retests.length + '</span></div><div class="p09-retests">' +
      (retests.map(function (x) { var t = D.task(x.task); return '<div class="p09-rt"><button class="pj-link p09-rt-t" type="button" data-p09-case="' + x.id + '">' + esc(x.title) + '</button><span class="cell-sub"><button class="pj-key" type="button" data-open-tab="task:' + t.key + '">' + t.key + '</button> · ' + esc(PJ.stepLabel(t.proc, t.step)) + '</span></div>'; }).join('') || '<div class="pj-muted p09-small">Wszystkie retesty wykonane.</div>') + '</div></section></div>';
  }
  function renderModules() {
    var host = body.querySelector('[data-p09="mods"]');
    if (!host) return;
    var all = counts();
    host.innerHTML = '<div class="pj-panel-group">Moduły</div>' + '<button class="p09-mod' + (!filters.modul ? ' is-on' : '') + '" type="button" data-p09-mod=""><span class="p09-mod-t">Wszystkie</span><span class="p09-mod-n">' + all.passed + '/' + CASES.length + '</span>' + stackHtml(all) + '</button>' +
      MODS.map(function (m) { var list = CASES.filter(function (c) { return c.module === m[0]; }), c = counts(list); return '<button class="p09-mod' + (filters.modul === m[0] ? ' is-on' : '') + '" type="button" data-p09-mod="' + esc(m[0]) + '"><span class="p09-mod-t">' + esc(m[0]) + '</span><span class="p09-mod-n">' + c.passed + '/' + list.length + '</span>' + stackHtml(c) + (c.failed ? '<span class="p09-mod-bad">' + c.failed + ' ' + PJ.plural(c.failed, 'niezdany', 'niezdane', 'niezdanych') + '</span>' : '') + '</button>'; }).join('');
  }
  function applyFilter() {
    if (!table) return;
    table.setFilter(function (c) { return (!filters.modul || c.module === filters.modul) && (!filters.wynik || c.res === filters.wynik) && (!filters.prio || c.prio === filters.prio); });
  }
  function renderCases() {
    body.innerHTML = '<div class="p09">' + stripHtml() + '<div class="p09-main"><nav class="p09-mods" data-p09="mods" aria-label="Moduły"></nav><div class="p09-table" data-p09="table"></div></div></div>';
    renderModules();
    table = PJ.table(body.querySelector('[data-p09="table"]'), {
      name: 'przypadki', label: 'Przypadki rundy', rows: CASES, selectable: true, rowHeight: 44,
      columns: [
        { key: 'title', label: 'Przypadek', flex: 220, ideal: 320, grow: 3, pri: 1, sort: function (r) { return r.title; }, render: function (r) { return '<span class="cell-2"><span class="cell-title">' + esc(r.title) + '</span><span class="cell-sub"><span class="pj-key">' + r.id + '</span>' + (r.why ? ' · ' + esc(r.why) : '') + '</span></span>'; } },
        { key: 'module', label: 'Moduł', width: 150, pri: 5, sort: function (r) { return r.module; }, render: function (r) { return '<span class="p09-small">' + esc(r.module) + '</span>'; } },
        { key: 'prio', label: 'Priorytet', width: 82, pri: 4, sort: function (r) { return r.prio; }, render: function (r) { return PJ.prio(r.prio); } },
        { key: 'res', label: 'Wynik', width: 128, pri: 1, sort: function (r) { return RES_ORDER[r.res]; }, render: function (r) { return PJ.st(RES[r.res][0], RES[r.res][1]); } },
        { key: 'by', label: 'Wykonał', width: 150, pri: 3, sort: function (r) { return r.by || '~'; }, render: function (r) { return r.by ? PJ.who(r.by, { size: 'sm', noModel: true }) : '<span class="pj-muted">-</span>'; } },
        { key: 'at', label: 'Kiedy', width: 96, pri: 6, sort: function (r) { return r.at || '9'; }, render: function (r) { return r.at ? '<span class="p09-small">' + F.timeOrDt(r.at) + '</span>' : '<span class="pj-muted">-</span>'; } },
        { key: 'task', label: 'Zadanie', width: 92, pri: 2, sort: function (r) { return r.task || '~'; }, render: function (r) { return r.task ? '<button class="pj-key" type="button" data-open-tab="task:' + r.task + '" data-peek="task:' + r.task + '">' + r.task + '</button>' : r.res === 'failed' ? '<button class="pj-link p09-small" type="button" data-p09-report="' + r.id + '">Zgłoś</button>' : '<span class="pj-muted">-</span>'; } },
        { key: 'more', label: '', width: 40, pri: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p09-case" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { return r.id + ' ' + r.title + ' ' + r.module + ' ' + (r.task || ''); },
      onOpen: function (r) { caseCtx(r.id); },
      foot: function (v) { var c = counts(v); return '<span><b>' + v.length + '</b> z ' + CASES.length + ' przypadków</span>' + ['passed', 'failed', 'blocked', 'retest', 'todo'].map(function (k) { return '<span class="pj-sep-dot"></span><span>' + RES[k][1] + ' ' + c[k] + '</span>'; }).join('') + '<span class="pj-spacer"></span><span>' + esc(R.title) + ' · ' + esc(R.env) + '</span>'; },
      bulk: [
        { label: 'Zdane', icon: 'check', run: function (rows) { setResult(rows, 'passed'); } },
        { label: 'Niezdane', icon: 'x', run: function (rows) { setResult(rows, 'failed'); } },
        { label: 'Przydziel', icon: 'user-plus', menu: function (rows) { return [{ header: 'Przydziel do' }].concat(['ew', 'kd', 'ag-test'].map(function (id) { return { label: D.person(id).name, html: PJ.avatar(id, { size: 'sm' }), run: function () { table.clearSelection(); PJ.toast(rows.length + ' przypadków przydzielono: ' + D.person(id).name, { undo: function () {} }); } }; })); } }
      ]
    });
    applyFilter();
    PJ.hydrate(body.querySelector('.p09-strip'));
  }
  // ----- the test environment: edit (address, TTL, accounts per role), extend, release; the round and its results stay -----
  PJ.registerMenu('p09-env', function () {
    var off = ENV.released ? 'Środowisko zwolnione ' + F.date(ENV.released) : undefined;
    return [{ header: ENV.title }, { label: 'Edytuj środowisko…', icon: 'edit', disabled: off, run: envWindow },
      { label: 'Przedłuż o 7 dni', icon: 'hourglass', disabled: off, end: 'do ' + F.date(addDays(ENV.ttl, 7)), run: function () { setTtl(addDays(ENV.ttl, 7), 'przedłużono'); } },
      { sep: true }, { label: 'Zwolnij środowisko…', icon: 'trash', danger: true, disabled: off, run: releaseWindow }];
  });
  function addDays(iso, n) { var d = new Date(iso + 'T12:00:00Z'); d.setUTCDate(d.getUTCDate() + n); return d.toISOString().slice(0, 10); }
  function setTtl(v, how) {
    var before = { ttl: ENV.ttl, note: ENV.ttlNote };
    ENV.ttl = v; ENV.ttlNote = how === 'przedłużono' ? 'przedłużono' : ENV.ttlNote; refreshStrip();
    PJ.toast('TTL ' + ENV.title + ': wygasa ' + F.date(v), { icon: 'hourglass', undo: function () { ENV.ttl = before.ttl; ENV.ttlNote = before.note; refreshStrip(); } });
  }
  function envWindow() {
    var rows = ENV.accounts.map(function (a) { return '<div class="p09-accrow"><input class="input" name="role" value="' + esc(a[0]) + '" aria-label="Rola"><input class="input" name="login" value="' + esc(a[1]) + '" aria-label="Login"></div>'; }).join('');
    var w = PJ.window({ title: 'Edytuj środowisko ' + ENV.title, icon: 'server', body: '<div class="pj-form"><label>Adres</label><input class="input" name="url" value="' + esc(ENV.url) + '">' +
      '<label>Wygasa (TTL)</label><input class="input" type="date" name="ttl" value="' + ENV.ttl + '" min="' + D.NOW.slice(0, 10) + '"><span class="pj-form-hint">Po terminie węzeł ' + esc(ENV.node || '') + ' zwalnia instancję; wyniki rundy i nagrania zostają.</span>' +
      '<label>Konta ról</label><div class="p09-accrows" data-p09="accrows">' + rows + '</div><button class="btn btn-ghost btn-sm" type="button" data-p09-addacc>' + icon('plus') + 'Dodaj konto roli</button>' +
      '<span class="pj-form-hint">Hasła są w sejfie organizacji; tu tylko role i loginy.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p09-envsave>' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p09-addacc]').addEventListener('click', function () { bd.querySelector('[data-p09="accrows"]').insertAdjacentHTML('beforeend', '<div class="p09-accrow"><input class="input" name="role" placeholder="rola" aria-label="Rola"><input class="input" name="login" placeholder="test.login" aria-label="Login"></div>'); });
        bd.querySelector('[data-p09-envsave]').addEventListener('click', function () {
          var before = { url: ENV.url, ttl: ENV.ttl, accounts: ENV.accounts.slice() }, roles = bd.querySelectorAll('[name="role"]'), logins = bd.querySelectorAll('[name="login"]'), acc = [];
          roles.forEach(function (r, i) { if (r.value.trim() && logins[i].value.trim()) acc.push([r.value.trim(), logins[i].value.trim()]); });
          ENV.url = bd.querySelector('[name="url"]').value.trim() || ENV.url; ENV.ttl = bd.querySelector('[name="ttl"]').value || ENV.ttl; ENV.accounts = acc.length ? acc : ENV.accounts;
          w.close(); refreshStrip();
          PJ.toast('Zapisano środowisko ' + ENV.title + ': ' + ENV.accounts.length + ' ' + PJ.plural(ENV.accounts.length, 'konto', 'konta', 'kont') + ' ról, wygasa ' + F.date(ENV.ttl), { undo: function () { ENV.url = before.url; ENV.ttl = before.ttl; ENV.accounts = before.accounts; refreshStrip(); } });
        });
      } });
  }
  function releaseWindow() {
    var left = CASES.filter(function (c) { return c.res === 'todo' || c.res === 'retest'; }).length;
    PJ.impactWindow({ title: 'Zwolnić ' + ENV.title + '?', icon: 'server', windowIcon: 'trash', name: ENV.title, kicker: PRODUCT + ' ' + ENV.version + ' · wygasa ' + F.date(ENV.ttl),
      gone: [['server', 'Instancja na węźle ' + (ENV.node || ''), 'baza testowa i pliki'], ['key', ENV.accounts.length + ' ' + PJ.plural(ENV.accounts.length, 'konto', 'konta', 'kont') + ' ról', 'hasła w sejfie zostają unieważnione']],
      stays: [['flask', 'Runda ' + R.title.replace('Runda ', '') + ' i wyniki ' + CASES.length + ' przypadków', left ? left + ' do wykonania: bez środowiska nie da się ich wykonać' : 'wszystkie wykonane'], ['file-text', 'Nagrania i logi przebiegów agentowych', 'dowody testów']],
      undo: 'Toast „Cofnij” przez 8 s przywraca instancję; później środowisko tworzy się z kandydata w Wydaniach.', confirm: 'Zwolnij', confirmIcon: 'trash',
      onConfirm: function () { ENV.released = D.NOW.slice(0, 10); refreshStrip(); PJ.toast('Zwolniono ' + ENV.title, { icon: 'trash', undo: function () { delete ENV.released; refreshStrip(); } }); } });
  }
  function refreshStrip() { var s = body.querySelector('.p09-strip'); if (!s) return; var fresh = PJ.el(stripHtml()); s.replaceWith(fresh); fresh.querySelectorAll('[data-count]').forEach(function (n) { n.removeAttribute('data-count'); }); PJ.hydrate(fresh); renderModules(); }
  function setResult(rows, res) {
    var before = rows.map(function (r) { return { r: r, res: r.res, by: r.by, at: r.at }; });
    rows.forEach(function (r) { r.res = res; r.by = D.me; r.at = D.NOW; if (table) table.update(r.id); });
    if (table) { table.clearSelection(); table.refresh(); }
    refreshStrip(); refreshCase();
    PJ.toast(rows.length === 1 ? rows[0].id + ': ' + RES[res][1] : rows.length + ' przypadków: ' + RES[res][1], { undo: function () { before.forEach(function (b) { b.r.res = b.res; b.r.by = b.by; b.r.at = b.at; }); if (table) table.refresh(); refreshStrip(); refreshCase(); } });
  }
  var shownCase = null;
  PJ.on('ctx', function (v) { if (!v || !v.p09) shownCase = null; });
  function refreshCase() { if (shownCase) caseCtx(shownCase, { open: false }); }

  // ----- case in the context panel: steps, result, screenshot, history; report a bug -----
  function stepsOf(c) {
    return [['Zaloguj się na ' + ENV.title + ' kontem ' + (c.pre === 'UPR' ? 'test.admin' : c.pre === 'API' ? 'test.audytor' : 'test.operator'), 'Pulpit ' + PRODUCT + ' ' + ENV.version + ' widoczny'],
      ['Przejdź do modułu ' + c.module, 'Moduł otwiera się bez błędów'], [c.title, 'Zachowanie zgodne ze specyfikacją ' + SPEC_V], ['Sprawdź dziennik zdarzeń', 'Brak błędów i ostrzeżeń dla operacji']];
  }
  function caseCtx(id, o) {
    var c = caseById[id];
    if (!c) return;
    shownCase = id;
    var steps = stepsOf(c), failAt = c.res === 'failed' ? 2 : c.res === 'blocked' ? 0 : -1;
    var v = { p09: true, type: 'Przypadek testowy · ' + c.module, icon: 'flask', key: c.id, title: c.title, sub: PJ.prio(c.prio) + PJ.st(RES[c.res][0], RES[c.res][1]) + (c.task ? '<button class="pj-key" type="button" data-open-tab="task:' + c.task + '">' + c.task + '</button>' : ''),
      menu: function () { return caseMenu(id); },
      tabs: [
        { id: 'kroki', label: 'Kroki', n: steps.length, render: function () {
          return '<ol class="p09-steps">' + steps.map(function (s, i) { var st = c.res === 'todo' || c.res === 'retest' ? '' : i < failAt || failAt < 0 ? 'ok' : i === failAt ? (c.res === 'blocked' ? 'warn' : 'bad') : ''; return '<li class="' + (st ? 'is-' + st : '') + '"><span class="p09-step-n">' + (i + 1) + '</span><span class="cell-2"><span class="cell-title p09-small">' + esc(s[0]) + '</span><span class="cell-sub">Oczekiwane: ' + esc(s[1]) + '</span></span>' + (st ? icon(st === 'ok' ? 'check' : st === 'warn' ? 'pause' : 'x', 'icon-sm') : '') + '</li>'; }).join('') + '</ol>' + resultActions(c);
        } },
        { id: 'wynik', label: 'Wynik', render: function () {
          var out = '<dl class="pj-props"><dt>Wynik</dt><dd>' + PJ.st(RES[c.res][0], RES[c.res][1]) + '</dd><dt>Wykonał</dt><dd>' + (c.by ? PJ.who(c.by, { size: 'sm' }) : '-') + '</dd><dt>Kiedy</dt><dd>' + (c.at ? F.dt(c.at) : '-') + '</dd><dt>Środowisko</dt><dd><span class="pj-key">' + esc(ENV.title) + '</span></dd>' + (c.why ? '<dt>Powód</dt><dd>' + esc(c.why) + '</dd>' : '') + '</dl>';
          if (c.res === 'failed') out += '<section><div class="pj-sec-title">' + icon('image') + 'Zrzut</div><div class="p09-shot"><span class="p09-shot-bar">' + esc(c.module) + '</span><span class="p09-shot-err">' + icon('alert') + esc(c.title) + '</span><span class="p09-shot-line"></span><span class="p09-shot-line is-short"></span></div></section>';
          out += '<div class="pj-muted p09-small">' + (c.task ? 'Ten sam wynik widać na karcie zadania <button class="pj-key" type="button" data-open-tab="task:' + c.task + '">' + c.task + '</button> w sekcji „Testy”, razem z nagraniem.' : 'Wynik trafia do rundy ' + esc(R.title.replace('Runda ', '')) + ' i do dowodów zgodności; zadanie powstaje po zgłoszeniu błędu.') + ' Powtarzalne przebiegi agentów prowadzisz w <a class="pj-link" href="p23-testy.html">Agenci</a>.</div>';
          return out + resultActions(c);
        } },
        { id: 'historia', label: 'Historia', render: function () {
          return '<div class="p09-hist"><div class="pj-row" style="cursor:default"><span class="cell-ico">' + icon('flask') + '</span><span class="cell-2"><span class="cell-title p09-small">Runda 2.5.0-rc.2</span><span class="cell-sub">' + (c.at ? F.dt(c.at) : 'nie wykonano') + '</span></span><span class="pj-row-meta">' + PJ.st(RES[c.res][0], RES[c.res][1]) + '</span></div>' +
            '<div class="pj-row" style="cursor:default"><span class="cell-ico">' + icon('flask') + '</span><span class="cell-2"><span class="cell-title p09-small">' + (TF ? 'Runda 0.4.0-beta.1' : 'Runda 2.5.0-rc.1') + '</span><span class="cell-sub">24.11</span></span><span class="pj-row-meta">' + (c.rc1 ? PJ.st(RES[c.rc1][0], RES[c.rc1][1]) : PJ.st('muted', 'nowy w rc.2')) + '</span></div></div>' +
            '<div class="pj-muted p09-small">Śledzenie: wymaganie ze specyfikacji ' + SPEC_V + ' → przypadek ' + c.id + ' → wynik dla wersji (dowód do dokumentacji CRA).</div>';
        } }
      ] };
    PJ.ctx(v, o);
  }
  function resultActions(c) {
    return '<div class="pj-actions p09-res-acts"><button class="btn btn-sm" type="button" data-p09-set="passed" data-id="' + c.id + '">' + icon('check') + 'Zdany</button><button class="btn btn-sm" type="button" data-p09-set="failed" data-id="' + c.id + '">' + icon('x') + 'Niezdany</button><button class="btn btn-sm" type="button" data-p09-set="blocked" data-id="' + c.id + '">' + icon('pause') + 'Zablokowany</button>' +
      (c.task ? '' : '<button class="btn btn-sm btn-primary" type="button" data-p09-report="' + c.id + '">' + icon('bug') + 'Zgłoś błąd</button>') + '</div>';
  }
  function caseMenu(id) {
    var c = caseById[id];
    return [{ label: 'Pokaż przypadek', icon: 'panel-right', run: function () { caseCtx(id); } }, { sep: true }].concat(['passed', 'failed', 'blocked'].map(function (k) { return { label: 'Oznacz: ' + RES[k][1], icon: k === 'passed' ? 'check' : k === 'failed' ? 'x' : 'pause', run: function () { setResult([c], k); } }; }))
      .concat([{ label: 'Zgłoś błąd…', icon: 'bug', run: function () { bugWindow(id); } }, { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/nextapp/testy/' + id, 'Link skopiowany'); } }]);
  }
  PJ.registerMenu('p09-case', function (anchor, ref) { return caseMenu(ref); });
  doc.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var b;
    if ((b = e.target.closest('[data-p09-set]'))) { setResult([caseById[b.getAttribute('data-id')]], b.getAttribute('data-p09-set')); return; }
    if ((b = e.target.closest('[data-p09-report]'))) { bugWindow(b.getAttribute('data-p09-report')); return; }
    if ((b = e.target.closest('[data-p09-case]'))) { var c = caseById[b.getAttribute('data-p09-case')]; if (table) table.activate(c.id, { open: false }); caseCtx(c.id); return; }
    if ((b = e.target.closest('[data-p09-mod]'))) { var mv = b.getAttribute('data-p09-mod'); setChip('modul', mv || undefined); return; }
    if ((b = e.target.closest('[data-p09-res]'))) { var rv = b.getAttribute('data-p09-res'); setChip('wynik', filters.wynik === rv ? undefined : rv); return; }
    if (e.target.closest('[data-p09-secret]')) { PJ.copy('********', 'Hasło do ' + ENV.title + ' skopiowane z sejfu; schowek wyczyści się za 30 s'); }
  });
  function setChip(key, value) {
    var all = PJ.ui.get('filters', {}), cur = all.przypadki || {};
    if (value === undefined) delete cur[key]; else cur[key] = value;
    all.przypadki = cur; PJ.ui.set('filters', all);
    toolbar(); applyFilter(); renderModules();
  }

  // ----- "Zgłoś błąd": creates a task linked to the case -----
  var seq = TF ? 149 : 237;
  function bugWindow(caseId) {
    var c = caseId ? caseById[caseId] : null;
    var w = PJ.window({ title: 'Zgłoś błąd', icon: 'bug', body: '<div class="pj-form"><label>Tytuł</label><input class="input" name="t" autofocus value="' + esc(c ? c.title : '') + '" placeholder="Co nie działa?"><label>Moduł</label><select class="select" name="m">' + MODS.map(function (m) { return '<option' + (c && c.module === m[0] ? ' selected' : '') + '>' + esc(m[0]) + '</option>'; }).join('') + '</select>' +
      '<label>Waga</label><select class="select" name="s"><option>krytyczny</option><option selected>istotny</option><option>mało istotny</option></select>' +
      '<label>Kroki</label><textarea class="textarea" name="d" rows="4">' + esc(c ? stepsOf(c).map(function (s, i) { return (i + 1) + '. ' + s[0]; }).join('\n') : '') + '</textarea>' +
      '<label>Środowisko</label><span><span class="pj-key">' + esc(ENV.title) + '</span> · ' + esc(ENV.version) + '</span>' + (c ? '<label>Przypadek</label><span><span class="pj-key">' + c.id + '</span> zostanie powiązany</span>' : '') + '</div>' +
      '<div class="pj-form-hint" style="margin-top:10px">Procedura: Obsługa błędu v4. Triage zrobi PM; zrzut i log z przebiegu dołączą się same.</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-bug-ok>' + icon('bug') + 'Utwórz zadanie</button>',
      onOpen: function (bd) { bd.querySelector('[data-bug-ok]').addEventListener('click', function () {
        var t = bd.querySelector('[name="t"]').value.trim();
        if (!t) { PJ.toast('Wpisz tytuł', { tone: 'warn' }); bd.querySelector('[name="t"]').focus(); return; }
        var key = (TF ? 'TF-' : 'NA-') + (seq++); w.close();
        if (c) { var prev = { task: c.task, res: c.res }; c.task = key; c.res = 'failed'; if (table) table.refresh(); refreshStrip(); refreshCase(); }
        PJ.toast('Utworzono ' + key + ': ' + t + (c ? ' (powiązane z ' + c.id + ')' : ''), { undo: function () { if (c) { c.task = prev.task; c.res = prev.res; if (table) table.refresh(); refreshStrip(); refreshCase(); } } });
      }); } });
  }

  // =============================================================================
  // "Do weryfikacji": queue from automata and the explorer agent
  // =============================================================================
  // the queue of the automata belongs to the NextApp round; the TentaFlow round has nothing waiting
  var queue = TF ? [] : D.verifyQueue.slice(), current = queue[0] ? queue[0].id : null;
  var LOG = ['10:12:41.207 INFO  POST /api/settings/system  user=test.admin  req=7f3a', '10:12:41.209 INFO  POST /api/settings/system  user=test.admin  req=7f3b', '10:12:41.388 ERROR SystemSettingsService.Save: DbUpdateConcurrencyException',
    '   at NextApp.Settings.SystemSettingsService.SaveAsync(SettingsDto dto) in SystemSettingsService.cs:line 88', '   at NextApp.Api.Controllers.SettingsController.Post(SettingsDto dto) in SettingsController.cs:line 41', '10:12:41.390 WARN  response 500 req=7f3b (1 z 2 żądań)'];
  var OCC = [['03.12 07:12', 'test-2.5.0-rc2', 'test.admin', 'Ustawienia systemowe → SMTP'], ['03.12 06:58', 'test-2.5.0-rc2', 'test.admin', 'Ustawienia systemowe → Retencja'], ['02.12 22:40', 'review-na-228', 'review.admin', 'Ustawienia systemowe → SMTP']];
  function verifyItem(id) { return queue.filter(function (v) { return v.id === id; })[0]; }
  function renderVerify() {
    if (!queue.length) { body.innerHTML = '<div class="pj-empty p09-vempty">' + icon('check-circle') + '<b>Kolejka pusta</b><span>Automaty nie zgłosiły nic nowego do weryfikacji.</span></div>'; return; }
    if (!verifyItem(current)) current = queue[0].id;
    var list = '<section class="pj-panel p09-vlist"><header class="pj-panel-head">' + icon('bot') + '<span class="pj-panel-title">Do weryfikacji</span><span class="pj-panel-count">' + queue.length + '</span></header><div class="pj-panel-body">' + queue.map(function (v) {
      var t = v.task && D.task(v.task);
      return '<button class="pj-row' + (v.id === current ? ' is-active' : '') + '" type="button" data-p09-v="' + v.id + '"><span class="pj-av is-agent">' + icon(v.source === 'test wydajności nocny' ? 'activity' : 'bot') + '</span><span class="cell-2"><span class="cell-title">' + esc(t ? t.title : v.title) + '</span><span class="cell-sub">' + (t ? '<span class="pj-key">' + t.key + '</span> · ' : '') + esc(v.source) + '</span></span><span class="pj-row-meta"><span class="p09-occ">' + v.occurrences + '×</span><span>' + F.timeOrDt(v.at) + '</span></span></button>';
    }).join('') + '</div><div class="pj-panel-note">Agent deduplikuje zgłoszenia przed kolejką: to samo miejsce i ten sam stos błędu łączą się w jedno z licznikiem wystąpień.</div></section>';
    body.innerHTML = '<div class="p09-verify">' + list + '<section class="p09-vdetail" data-p09="vdetail">' + detailHtml(verifyItem(current)) + '</section></div>';
    PJ.hydrate(body);
  }
  function detailHtml(v) {
    var t = v.task && D.task(v.task), agent = v.source === 'Agent eksplorator' ? 'ag-explore' : v.source === 'Agent testujący' ? 'ag-test' : null;
    var head = '<header class="p09-vhead"><div class="p09-vkick">' + (agent ? PJ.who(agent, { size: 'sm' }) : '<span class="pj-who"><span class="pj-av is-agent is-sm">' + icon('activity') + '</span><span>' + esc(v.source) + '</span></span>') + '<span class="pj-muted">' + F.dt(v.at) + '</span>' + (t ? '<button class="pj-key" type="button" data-open-tab="task:' + t.key + '">' + t.key + '</button>' : '') + '</div>' +
      '<h2 class="p09-vtitle">' + esc(t ? t.title : v.title) + '</h2><div class="p09-vmeta">' + (t ? PJ.typeBadge('bug') + '<span>waga ' + esc(t.sev) + ' (propozycja agenta)</span><span>' + esc(t.module) + '</span>' : '') + '<span class="p09-occ">' + v.occurrences + ' ' + PJ.plural(v.occurrences, 'wystąpienie', 'wystąpienia', 'wystąpień') + '</span></div></header>';
    var acts = '<div class="p09-vacts"><button class="btn" type="button" data-p09-vok>' + icon('check') + 'Potwierdź</button><button class="btn" type="button" data-p09-vdup aria-haspopup="menu">' + icon('merge') + 'Duplikat</button><button class="btn btn-ghost" type="button" data-p09-vno>' + icon('x') + 'Odrzuć</button><span class="pj-spacer"></span><span class="pj-muted p09-small">Potwierdzenie przenosi zadanie do triage (PM)</span></div>';
    if (v.id !== 'v-1') {
      return head + '<div class="p09-vbody"><div class="pj-box"><div class="pj-box-title">' + icon('info') + 'Opis</div><div class="pj-box-text">' + (v.similar ? 'W filtrze urządzeń brakuje etykiety pola „Strefa” (czytnik ekranu ogłasza pole bez nazwy). Wykryte przy przebiegu dostępności na ' + esc(ENV.title) + '.' : 'Nocny test wydajności: p95 czasu odpowiedzi /api/v3/reports wzrósł z 1,1 s (rc.1) do 2,4 s przy 50 równoległych użytkownikach; 4 przebiegi z rzędu.') + '</div></div>' +
        (v.similar ? '<section><div class="pj-sec-title">' + icon('link') + 'Podobne zadania</div>' + PJ.rowHtml('task:' + v.similar, { why: 'to samo miejsce: filtr urządzeń po strefie zasilania' }) + '</section>' : '<section><div class="pj-sec-title">' + icon('chart') + 'Pomiary</div><div class="p09-bars">' + [1.1, 1.2, 2.3, 2.4, 2.4, 2.5].map(function (x, i) { return '<span style="--h:' + (x / 2.6) + '" data-tip="' + ['24.11', '25.11', '30.11', '01.12', '02.12', '03.12'][i] + ': p95 ' + String(x).replace('.', ',') + ' s"><i></i></span>'; }).join('') + '</div></section>') + '</div>' + acts;
    }
    return head + '<div class="p09-vbody"><div class="p09-evid">' +
      '<section><div class="pj-sec-title">' + icon('image') + 'Zrzut</div><button class="p09-shot is-500" type="button" data-p09-zoom><span class="p09-shot-bar">Ustawienia systemowe · test-2.5.0-rc2</span><span class="p09-shot-err">' + icon('alert') + 'Wystąpił błąd serwera (500). Spróbuj ponownie.</span><span class="p09-shot-line"></span><span class="p09-shot-line is-short"></span><span class="p09-shot-btn">Zapisz</span><span class="p09-shot-click" aria-hidden="true"></span></button></section>' +
      '<section><div class="pj-sec-title">' + icon('play') + 'Nagranie</div><div class="p09-rec"><button class="pj-icon-btn" type="button" data-p09-play aria-label="Odtwórz nagranie" data-tip="Odtwórz">' + icon('play') + '</button><span class="p09-rec-bar"><i style="--p:.62"></i><b style="left:58%" data-tip="0:14 drugie kliknięcie Zapisz"></b></span><span class="pj-key">0:23</span></div><div class="pj-muted p09-small">Agent kliknął Zapisz dwa razy w odstępie 180 ms; drugie żądanie kończy się 500.</div></section>' +
      '<section class="p09-wide"><div class="pj-sec-title">' + icon('terminal') + 'Log<span class="pj-spacer"></span><button class="pj-link" type="button" data-copy="' + esc(LOG.join('\n')) + '" data-copy-label="Log skopiowany">' + icon('copy', 'icon-sm') + ' Kopiuj</button></div><pre class="p09-log">' + LOG.map(function (l) { return '<span class="' + (/ERROR/.test(l) ? 'is-err' : /WARN/.test(l) ? 'is-warn' : '') + '">' + esc(l) + '</span>'; }).join('\n') + '</pre></section>' +
      '<section class="p09-wide"><div class="pj-sec-title">' + icon('history') + 'Wystąpienia<span class="n">' + v.occurrences + '</span></div><table class="pj-matrix"><thead><tr><th>Kiedy</th><th>Środowisko</th><th>Konto</th><th>Miejsce</th></tr></thead><tbody>' + OCC.map(function (o) { return '<tr><td>' + o[0] + '</td><td class="pj-key">' + o[1] + '</td><td class="pj-key">' + o[2] + '</td><td>' + esc(o[3]) + '</td></tr>'; }).join('') + '</tbody></table></section>' +
      '<section class="p09-wide"><div class="pj-sec-title">' + icon('link') + 'Podobne zadania</div>' + PJ.rowHtml('task:NA-216', { why: 'podobieństwo 41% · Procedury zmiany: walidacja przy zapisie' }) +
      '<div class="pj-row" style="cursor:default"><span class="cell-ico">' + icon('archive') + '</span><span class="cell-2"><span class="cell-title">Podwójne wysłanie formularza urządzenia tworzy duplikat</span><span class="cell-sub"><span class="pj-key">NA-187</span> · zamknięte w 2.4.1 · podobieństwo 78%</span></span><span class="pj-row-meta">' + PJ.st('muted', 'zamknięte') + '</span></div></section>' +
      '</div></div>' + acts;
  }
  function resolveCurrent(text, extra) {
    var v = verifyItem(current), at = queue.indexOf(v);
    queue.splice(at, 1);
    var next = queue[Math.min(at, queue.length - 1)];
    current = next ? next.id : null;
    renderVerify(); updateCount();
    PJ.toast(text, { undo: function () { queue.splice(at, 0, v); current = v.id; renderVerify(); updateCount(); }, action: extra });
  }
  function updateCount() { var n = bar.querySelector('[data-p09="vcount"]'); if (n) n.textContent = queue.length; }
  body.addEventListener('click', function (e) {
    var b;
    if ((b = e.target.closest('[data-p09-v]'))) { current = b.getAttribute('data-p09-v'); renderVerify(); return; }
    if (e.target.closest('[data-p09-vok]')) { var v = verifyItem(current); resolveCurrent((v.task || 'Zgłoszenie') + ' potwierdzone: zadanie trafia do triage (Anna Kowalska)'); return; }
    if ((b = e.target.closest('[data-p09-vdup]'))) {
      PJ.menu(b, [{ header: 'Duplikat którego zadania?' }, { label: 'NA-216 · Procedury zmiany: brak walidacji daty końca', icon: 'bug', run: function () { resolveCurrent('Oznaczono jako duplikat NA-216; wystąpienia dopisane do zadania'); } },
        { label: 'NA-229 · Filtr urządzeń po strefie zasilania', icon: 'zap', run: function () { resolveCurrent('Oznaczono jako duplikat NA-229; wystąpienia dopisane do zadania'); } },
        { label: 'Wskaż inne zadanie…', icon: 'search', run: function () { PJ.palette('NA-'); } }]);
      return;
    }
    if (e.target.closest('[data-p09-vno]')) { rejectWindow(); return; }
    if (e.target.closest('[data-p09-play]')) { PJ.toast('Odtwarzanie nagrania agenta (0:23)', { tone: 'info', icon: 'play' }); return; }
    if (e.target.closest('[data-p09-zoom]')) { var sh = e.target.closest('[data-p09-zoom]'); PJ.window({ title: 'Zrzut agenta eksploratora', icon: 'image', size: 'lg', body: '<div class="p09-shot is-500 is-big">' + sh.innerHTML + '</div>' }); }
  });
  function rejectWindow() {
    var w = PJ.window({ title: 'Odrzuć zgłoszenie automatu', icon: 'x', size: 'sm', body: '<div class="pj-form"><label>Powód</label><select class="select" name="r"><option>Zachowanie zgodne ze specyfikacją</option><option>Błąd środowiska testowego</option><option>Nie da się odtworzyć</option></select><label>Komentarz</label><textarea class="textarea" name="c" placeholder="Dla agenta: czego nie zgłaszać w przyszłości"></textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-rej-ok>Odrzuć</button>',
      onOpen: function (bd) { bd.querySelector('[data-rej-ok]').addEventListener('click', function () { var r = bd.querySelector('[name="r"]').value; w.close(); resolveCurrent('Odrzucono: ' + r.toLowerCase() + '. Agent dostanie tę decyzję jako przykład.'); }); } });
  }

  // =============================================================================
  // Start
  // =============================================================================
  function render() { table = null; if (view === 'verify') renderVerify(); else renderCases(); }
  toolbar();
  markScene();
  render();
})();
