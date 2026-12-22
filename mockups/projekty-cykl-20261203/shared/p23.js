// ===== File: p23.js - P23 Testy agentowe: plans of free-form GUI tests run by an agent, live run, results with evidence, screen coverage =====
// A plan says in plain words what to try, where (modules and screens of NextApp), on which environment and accounts (the
// environment of P09, test-2.5.0-rc2), what not to touch, time and step limits and the local model. A run shows the agent
// clicking through the application (last screenshot, path of steps, counters); problems it finds carry a recording, a
// screenshot, the console log and reproduction steps and go to the "Do weryfikacji" queue of P09 after deduplication.
// The release round stays in P09 (linked). Scenes: domyslna | nowy-plan | przebieg | wyniki.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);

  PJ.setMe('ew');

  var bar = doc.querySelector('[data-p23="toolbar"]'), body = doc.querySelector('[data-p23="body"]');
  // the project of the panel: its plans (and those of its subprojects) on its test environment
  var PID = PJ.project().id, FAMILY = D.familyOf(PID);
  var ENV_OF = { nextapp: 'test-2.5.0-rc2', tentaflow: 'tf-beta', en: 'test-wd-dcim', wd: 'test-wd-dcim' };
  var ENV = D.entity('env:' + (ENV_OF[PID] || 'test-2.5.0-rc2')), ROUND = D.entity('round:tr-250rc2');
  var NOW = D.time.now();

  // =============================================================================
  // Data: screens of NextApp, plans, runs, findings (only this screen uses them; derived from PJ_DATA where it can)
  // =============================================================================
  // [screen id, name, path] per product module; the coverage map and the live preview use them
  var SCREENS = {
    'Uprawnienia i hasła': [['upr-users', 'Użytkownicy', '/admin/users'], ['upr-roles', 'Role i uprawnienia', '/admin/roles'], ['upr-groups', 'Grupy z katalogu', '/admin/groups'], ['upr-pass', 'Polityka haseł', '/admin/password-policy'], ['upr-sys', 'Ustawienia systemowe', '/admin/settings'], ['upr-audit', 'Dziennik audytu', '/admin/audit']],
    'OMS / Widok szafy': [['oms-list', 'Lista szaf', '/oms/racks'], ['oms-rack', 'Widok szafy', '/oms/racks/R-B12'], ['oms-top', 'Nakładka Góra szafy', '/oms/racks/R-B12/top'], ['oms-hist', 'Historia zmian', '/oms/history'], ['oms-print', 'Wydruk szafy', '/oms/racks/R-B12/print']],
    'Import OPC': [['opc-new', 'Nowy import', '/import/opc/new'], ['opc-map', 'Mapowanie pól', '/import/opc/map'], ['opc-prog', 'Postęp importu', '/import/opc/1184'], ['opc-err', 'Raport błędów importu', '/import/opc/1184/errors'], ['opc-sched', 'Harmonogram importu', '/import/opc/schedule']],
    'Procedury zmiany': [['pzm-list', 'Lista procedur', '/changes'], ['pzm-new', 'Nowa procedura', '/changes/new'], ['pzm-appr', 'Zatwierdzanie', '/changes/approvals'], ['pzm-cal', 'Kalendarz okien', '/changes/calendar']],
    'Integracja SDP': [['sdp-conf', 'Konfiguracja SDP', '/integrations/sdp'], ['sdp-map', 'Mapowanie kategorii', '/integrations/sdp/map'], ['sdp-log', 'Dziennik synchronizacji', '/integrations/sdp/log']],
    'Dashboard EMI': [['emi-dash', 'Pulpit EMI', '/emi'], ['emi-power', 'Wykres mocy', '/emi/power'], ['emi-alarm', 'Alarmy progów', '/emi/alarms'], ['emi-export', 'Eksport pomiarów', '/emi/export']],
    'API raportów': [['api-rep', 'Raporty', '/reports'], ['api-exp', 'Eksport raportu', '/reports/export'], ['api-tok', 'Tokeny API', '/reports/tokens']]
  };
  if (PID === 'tentaflow') SCREENS = D.agentTests.screens;
  var SCREEN = {}, MODS = (PID === 'tentaflow' ? Object.keys(SCREENS) : D.productModules).filter(function (m) { return SCREENS[m]; });
  MODS.forEach(function (m) { SCREENS[m].forEach(function (s) { SCREEN[s[0]] = { id: s[0], name: s[1], path: s[2], module: m }; }); });
  var ALL_SCREENS = Object.keys(SCREEN);
  function screensOf(mods) { var out = []; mods.forEach(function (m) { (SCREENS[m] || []).forEach(function (s) { out.push(s[0]); }); }); return out; }

  // plans and runs of the agent tests are PJ_DATA.agentTests (mods: null = every module of the product but modsExcept)
  var AVOID = D.agentTests.avoid;
  var PLANS = D.agentTests.plans.filter(function (p) { return FAMILY.indexOf(p.project || 'nextapp') >= 0; }).map(function (p) { var x = {}; for (var k in p) x[k] = p[k]; if (!x.mods) x.mods = MODS.filter(function (m) { return (p.modsExcept || []).indexOf(m) < 0; }); return x; });
  var planById = {};
  PLANS.forEach(function (p) { planById[p.id] = p; });

  // runs: state live | done | stopped | error; cover = screen ids visited
  function cover(mods, skip) { return screensOf(mods).filter(function (s) { return (skip || []).indexOf(s) < 0; }); }
  var RUNS = D.agentTests.runs.filter(function (r) { return D.agentTests.plans.some(function (p) { return p.id === r.plan && FAMILY.indexOf(p.project || 'nextapp') >= 0; }); }).map(function (r) { var x = {}; for (var k in r) x[k] = r[k]; if (!x.cover) x.cover = cover(r.coverMods, r.skip); return x; });
  var runById = {};
  RUNS.forEach(function (r) { runById[r.id] = r; });
  function lastRun(planId) { return RUNS.filter(function (r) { return r.plan === planId; })[0]; }

  // findings of run #41 and #40 lead to the "Do weryfikacji" queue of P09 (v-1 = NA-233, v-2 = field without a label)
  var NA233 = D.task('NA-233'), V1 = D.entity('verify:v-1'), V2 = D.entity('verify:v-2');
  var FINDINGS = [
    { id: 'fd-1', run: 'r-41', screen: 'upr-sys', account: 'admin', title: NA233.title, sev: 'istotny', occ: 2, occAll: V1.occurrences, state: 'kolejka', verify: 'v-1', task: 'NA-233', target: 'Zapisz',
      repro: ['Zaloguj się jako test.admin', 'Otwórz Ustawienia systemowe → Poczta', 'Zmień „Adres nadawcy” na noreply-test@nextapp.solutio.pl', 'Kliknij „Zapisz” dwa razy w odstępie ok. 300 ms', 'Drugie żądanie zwraca 500, a formularz pokazuje pusty komunikat błędu'],
      console: [['10:02:14.881', 'info', 'POST /api/v3/settings/system 200 (142 ms)'], ['10:02:15.190', 'error', 'POST /api/v3/settings/system 500 (88 ms)'], ['10:02:15.192', 'error', 'Uncaught (in promise) ApiError: DbUpdateConcurrencyException: expected 1 row, 0 affected'], ['10:02:15.204', 'warn', 'toast.show(undefined): empty message']],
      rec: '0:42', dedup: 'Ten sam odcisk (POST /api/v3/settings/system 500, DbUpdateConcurrencyException) w przebiegach #41 (2 razy: Poczta, Kopie zapasowe) i #39. Agent założył jedno zgłoszenie NA-233 z 3 wystąpieniami.' },
    { id: 'fd-2', run: 'r-41', screen: 'pzm-new', account: 'operator', title: 'Literówka „Zatwierdż” na przycisku okna Procedury zmiany', sev: 'mało istotny', occ: 1, occAll: 1, state: 'duplikat', task: 'NA-215', target: 'Zatwierdż',
      repro: ['Zaloguj się jako test.operator', 'Otwórz Procedury zmiany → Nowa procedura', 'Spójrz na przycisk w stopce okna'], console: [], rec: '0:11',
      dedup: 'Pasuje do istniejącego zadania NA-215 „Literówka w oknie Procedury zmiany”. Dołączono jako wystąpienie; do kolejki nie trafia.' },
    { id: 'fd-3', run: 'r-41', screen: 'upr-audit', account: 'audytor', title: 'Ostrzeżenie w konsoli: przestarzałe zdarzenie „unload” w bibliotece wykresów', sev: 'szum', occ: 6, occAll: 6, state: 'szum', target: 'Konsola', repro: ['Otwórz Dziennik audytu jako test.audytor'], console: [['06:51:02.114', 'warn', '[Deprecation] Listener added for a synchronous "unload" DOM Mutation Event']], rec: '-',
      dedup: 'Agent oznaczył jako szum: ostrzeżenie biblioteki zewnętrznej bez wpływu na działanie; reguła szumu projektu „ostrzeżenia Deprecation z vendor/*”.' },
    { id: 'fd-4', run: 'r-40', screen: 'oms-list', account: 'operator', title: V2.title, sev: 'mało istotny', occ: V2.occurrences, occAll: V2.occurrences, state: 'kolejka', verify: 'v-2', similar: V2.similar, target: 'Pole bez etykiety',
      repro: ['Zaloguj się jako test.operator', 'Otwórz Lista szaf', 'Rozwiń „Filtry” i przejdź klawiszem Tab do trzeciego pola', 'Czytnik ekranu odczytuje „pole edycyjne” bez nazwy'], console: [], rec: '0:19',
      dedup: 'Nowy odcisk. Podobne zadanie NA-229 „Filtr urządzeń po strefie zasilania” (w toku) - tester zdecyduje, czy to ten sam problem.' }
  ];
  function findingsOf(runId) { return FINDINGS.filter(function (f) { return f.run === runId; }); }
  var FSTATE = { kolejka: ['warn', 'w kolejce Do weryfikacji'], duplikat: ['muted', 'duplikat'], szum: ['muted', 'szum'], nowe: ['info', 'nowe'] };
  var RSTATE = { live: ['info busy', 'na żywo'], queued: ['muted', 'w kolejce'], done: ['ok', 'zakończony'], stopped: ['warn', 'zatrzymany'], error: ['bad', 'błąd'] };

  // =============================================================================
  // Helpers
  // =============================================================================
  function agentName(id) { var a = D.person(id); return a ? a.name : id; }
  function agentModel(id) { var a = D.person(id); return a ? a.model : ''; }
  function dur(a, b) { return F.dur(D.time.toMin(b) - D.time.toMin(a)); }
  function whenText(iso) { return F.timeOrDt(iso); }
  function plStr(n, a, b, c) { return n + ' ' + PJ.plural(n, a, b, c); }
  function coverText(list) { return list.length + ' z ' + ALL_SCREENS.length + ' ' + PJ.plural(ALL_SCREENS.length, 'ekranu', 'ekranów', 'ekranów'); }
  function stHtml(map, k) { return PJ.st(map[k][0], map[k][1]); }
  function toast(t, o) { return PJ.toast(t, o); }
  function urlOf(path) { return ENV.url.replace('https://', '') + path; }
  // the verification queue of P09 belongs to NextApp; another project counts what its own runs found
  var verifyCount = PID === 'nextapp' ? D.verifyQueue.length : RUNS.reduce(function (n, r) { return n + (r.found || 0); }, 0);

  // =============================================================================
  // Views and toolbar
  // =============================================================================
  var VIEWS = [['plany', 'Plany', 'target'], ['przebiegi', 'Przebiegi', 'history'], ['pokrycie', 'Pokrycie ekranów', 'layers']];
  var view = sc.scene === 'przebieg' || sc.scene === 'wyniki' ? 'run' : 'plany', runShown = null, hosts = {}, tables = {};
  function segHtml(active) {
    return '<div class="segmented p23-seg" role="group" aria-label="Widok">' + VIEWS.map(function (v) {
      return '<button type="button" data-p23-view="' + v[0] + '"' + (active === v[0] ? ' class="active"' : '') + ' aria-label="' + v[1] + '">' + icon(v[2]) + '<span class="p23-seg-l">' + v[1] + '</span></button>';
    }).join('') + '</div>';
  }
  function toolbar() {
    if (view === 'run') {
      var r = runById[runShown], p = planById[r.plan], live = r.state === 'live', queued = r.state === 'queued';
      bar.innerHTML = '<button class="btn btn-ghost btn-sm" type="button" data-p23-view="przebiegi">' + icon('arrow-l') + '<span class="pj-btn-text">Przebiegi</span></button>' +
        '<span class="pj-toolbar-title">Przebieg #' + r.n + '</span><span class="pj-toolbar-meta">' + esc(p.name) + ' · ' + esc(agentName(p.agent)) + ' · ' + esc(ENV.title) + '</span><span class="pj-toolbar-spacer"></span>' +
        (queued ? '<button class="btn btn-primary" type="button" data-p23-dequeue="' + r.id + '">' + icon('x') + '<span class="pj-btn-text">Usuń z kolejki</span></button>' : live ? '<button class="btn btn-ghost btn-sm" type="button" data-p23-pause>' + icon('pause') + '<span class="pj-btn-text">Wstrzymaj</span></button><button class="btn btn-primary" type="button" data-p23-stop>' + icon('stop') + '<span class="pj-btn-text">Zatrzymaj przebieg</span></button>'
          : '<a class="btn btn-ghost btn-sm" href="p09-testy.html?scene=weryfikacja">' + icon('bot') + '<span class="pj-btn-text">Do weryfikacji (P09)</span></a><button class="btn btn-primary" type="button" data-p23-rerun="' + r.plan + '">' + icon('play') + '<span class="pj-btn-text">Uruchom ponownie</span></button>');
      return;
    }
    var ACT = 'p23';
    bar.innerHTML = '<div class="segmented p-tsplit" role="group" aria-label="Dział testów"><button type="button" data-testy-go="p23-testy.html"' + (ACT === 'p23' ? ' class="active"' : '') + ' data-tip="Plany, przebiegi i pokrycie ekranów agentów testujących">' + icon('bot') + 'Agenci</button><button type="button" data-testy-go="p09-testy.html"' + (ACT === 'p09' ? ' class="active"' : '') + ' data-tip="Runda testów kandydata wydania: kryteria wyjścia, retesty, kolejka Do weryfikacji">' + icon('flask') + 'Runda <span class="p-tsplit-l">wydania</span></button></div><span class="p-tsplit-sep"></span>' + segHtml(view) +
      (view !== 'pokrycie' ? '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p23-search placeholder="' + (view === 'plany' ? 'Szukaj planu' : 'Szukaj przebiegu') + '" aria-label="Szukaj" autocomplete="off" spellcheck="false"></label>' : '<span class="pj-toolbar-meta">ostatnie 7 dni · ' + plStr(RUNS.length, 'przebieg', 'przebiegi', 'przebiegów') + '</span>') +
      '<span class="pj-toolbar-spacer"></span><button class="btn btn-primary" type="button" data-p23-new>' + icon('plus') + '<span class="pj-btn-text">Nowy plan</span></button>';
  }
  function setView(v, runId, sceneName) {
    stopLive();
    view = v;
    if (runId) runShown = runId;
    var scene = sceneName || (v === 'run' ? (runById[runShown].state === 'live' ? 'przebieg' : 'wyniki') : 'domyslna');
    try { history.replaceState(null, '', location.pathname.split('/').pop() + '?scene=' + scene + (v === 'run' ? '&przebieg=' + runById[runShown].n : '')); } catch (e) { /* file:// without history */ }
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === scene); });
    toolbar();
    Object.keys(hosts).forEach(function (k) { hosts[k].hidden = true; });
    if (v === 'run') renderRun();
    else {
      if (!hosts[v]) build(v);
      hosts[v].hidden = false;
      if (tables[v]) tables[v].fit();
    }
    PJ.ctx(null);
  }
  function host(name) { var h = doc.createElement('div'); h.className = 'p23-view p23-' + name; body.appendChild(h); hosts[name] = h; return h; }
  function build(v) { if (v === 'plany') buildPlans(); else if (v === 'przebiegi') buildRuns(); else if (v === 'pokrycie') buildCoverage(); }

  // =============================================================================
  // Plans: one table, every row shows its last run
  // =============================================================================
  function planLast(p) {
    var r = lastRun(p.id);
    if (!r) return '<span class="pj-muted">nie uruchomiono</span>';
    return '<span class="cell-2"><span class="cell-title p23-small">' + stHtml(RSTATE, r.state) + ' <button class="pj-link" type="button" data-p23-run="' + r.id + '">#' + r.n + '</button></span><span class="cell-sub">' + whenText(r.start) + (r.state === 'live' ? ' · krok ' + r.stepsDone : r.state === 'queued' || r.state === 'error' ? '' : ' · ' + plStr(r.found, 'problem', 'problemy', 'problemów')) + '</span></span>';
  }
  function recentHtml() {
    return '<div class="pj-panel-head">' + icon('history') + '<span class="pj-panel-title">Ostatnie przebiegi</span><span class="pj-panel-count">' + RUNS.length + '</span><button class="pj-link p23-small" type="button" data-p23-view="przebiegi">Wszystkie przebiegi</button></div><div class="p23-recent-list">' +
      RUNS.slice(0, 6).map(function (r) { var p = planById[r.plan], f = findingsOf(r.id).filter(function (x) { return x.state === 'kolejka'; }).length; return '<button class="pj-row" type="button" data-p23-run="' + r.id + '"><span class="cell-ico p23-ico">' + icon(r.state === 'live' ? 'eye' : 'history') + '</span><span class="cell-2"><span class="cell-title">#' + r.n + ' · ' + esc(p.name) + '</span><span class="cell-sub">' + whenText(r.start) + ' · ' + r.stepsDone + ' kroków · ' + coverText(r.cover) + (r.note ? ' · ' + esc(r.note) : '') + '</span></span><span class="pj-row-meta">' + stHtml(RSTATE, r.state) + '<span>' + (r.state === 'live' ? 'trwa' : r.state === 'queued' ? 'czeka na środowisko' : plStr(r.found, 'problem', 'problemy', 'problemów') + (f ? ', ' + f + ' w kolejce' : '')) + '</span></span></button>'; }).join('') + '</div>';
  }
  function sizePlans() { var t = hosts.plany && hosts.plany.querySelector('.p23-plans-t'); if (t) t.style.setProperty('--n', tables.plany ? tables.plany.all().length : PLANS.length); }
  function buildPlans() {
    var h = host('plany');
    h.innerHTML = '<div class="p23-plans-t"></div><section class="pj-panel p23-recent" data-p23="recent"></section>';
    h.querySelector('[data-p23="recent"]').innerHTML = recentHtml();
    tables.plany = PJ.table(h.querySelector('.p23-plans-t'), {
      name: 'p23-plany', label: 'Plany testów agentowych', rows: planRows(), selectable: false,
      columns: [
        { key: 'name', label: 'Plan', flex: 220, ideal: 320, grow: 3, priority: 1, sort: function (p) { return p.name; }, render: function (p) { return '<span class="cell-ico p23-ico">' + icon('target') + '</span><span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">' + esc(p.goal) + '</span></span>'; } },
        { key: 'scope', label: 'Zakres', width: 170, priority: 3, sort: function (p) { return p.mods.length; }, render: function (p) { return '<span class="cell-2"><span class="cell-title p23-small">' + (p.mods.length > 2 ? plStr(p.mods.length, 'moduł', 'moduły', 'modułów') : esc(p.mods.join(', '))) + '</span><span class="cell-sub">' + plStr(screensOf(p.mods).length, 'ekran', 'ekrany', 'ekranów') + ' · ' + plStr(p.accounts.length, 'konto', 'konta', 'kont') + '</span></span>'; } },
        { key: 'agent', label: 'Agent', width: 168, priority: 2, sort: function (p) { return p.agent; }, render: function (p) { return PJ.who(p.agent, { size: 'sm', noModel: true }); } },
        { key: 'trigger', label: 'Uruchamianie', width: 150, priority: 4, sort: function (p) { return p.trigger; }, render: function (p) { return '<span class="p23-small">' + esc(p.trigger) + '</span>'; } },
        { key: 'last', label: 'Ostatni przebieg', width: 150, priority: 1, sort: function (p) { var r = lastRun(p.id); return r ? r.start : ''; }, render: planLast },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (p) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p23-plan" data-ref="' + p.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      rowHeight: 52,
      search: function (p) { return p.name + ' ' + p.goal + ' ' + p.mods.join(' '); },
      onOpen: function (p) { planCtx(p.id); },
      foot: function (v, all) {
        var nArch = PLANS.filter(function (p) { return p.archived; }).length;
        if (showArch) return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'plan zarchiwizowany', 'plany zarchiwizowane', 'planów zarchiwizowanych') + '</span><span class="pj-spacer"></span><button class="pj-link p23-foot-link" type="button" data-p23-arch>' + icon('arrow-l', 'icon-sm') + 'Wróć do planów</button>';
        return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'plan', 'plany', 'planów') + '</span>' + (nArch ? '<span class="pj-sep-dot"></span><button class="pj-link p23-foot-link" type="button" data-p23-arch>' + icon('archive', 'icon-sm') + 'Zarchiwizowane: ' + nArch + '</button>' : '') + '<span class="pj-sep-dot"></span><span>' + plStr(RUNS.length, 'przebieg', 'przebiegi', 'przebiegów') + ' w 7 dni</span><span class="pj-sep-dot"></span><span>model lokalny we wszystkich</span><span class="pj-spacer"></span>' +
          (PID === 'nextapp' ? '<a class="pj-link p23-foot-link" href="p09-testy.html?scene=weryfikacja">' + icon('bot', 'icon-sm') + 'Do weryfikacji: <b data-p23="vcount">' + verifyCount + '</b></a>' : '<button class="pj-link p23-foot-link" type="button" data-p23-results>' + icon('bot', 'icon-sm') + 'Do weryfikacji: <b data-p23="vcount">' + verifyCount + '</b></button>') + (PID === 'nextapp' ? '<span class="pj-sep-dot"></span><a class="pj-link p23-foot-link" href="p09-testy.html">' + icon('flask', 'icon-sm') + esc(ROUND.title) + ': <b><span data-bind="testRound.progress">' + D.facts.testRound.progress + '</span>%</b></a>' : '');
      },
      empty: function () { return '<div class="pj-empty">' + icon('target') + '<b>Nic nie pasuje</b><span>Zmień wyszukiwanie albo utwórz plan.</span><div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p23-new>' + icon('plus') + 'Nowy plan</button></div></div>'; }
    });
    sizePlans();
  }
  function refreshRecent() { var r = hosts.plany && hosts.plany.querySelector('[data-p23="recent"]'); if (r) r.innerHTML = recentHtml(); sizePlans(); }
  function planCtx(id, o) {
    var p = planById[id];
    if (!p) return;
    var runs = RUNS.filter(function (r) { return r.plan === id; }), env = ENV;
    PJ.ctx({ type: 'Plan testu agentowego', icon: 'target', key: '', title: p.name, sub: PJ.who(p.agent, { size: 'sm' }) + '<span class="pj-muted">· ' + esc(p.trigger) + '</span>', menu: function () { return planMenu(id); },
      tabs: [
        { id: 'plan', label: 'Plan', render: function () {
          return '<section><div class="pj-sec-title">' + icon('target') + 'Cel</div><p class="p23-goal">' + esc(p.goal) + '</p></section>' +
            '<dl class="pj-props"><dt>Zakres</dt><dd>' + p.mods.map(function (m) { return '<span class="pj-label">' + esc(m) + '</span>'; }).join('') + '</dd>' +
            '<dt>Środowisko</dt><dd><button class="pj-link" type="button" data-entity="env:' + env.id + '">' + esc(env.title) + '</button><span class="pj-muted">' + esc(env.version) + '</span></dd>' +
            '<dt>Konta</dt><dd>' + p.accounts.map(function (a) { var acc = env.accounts.filter(function (x) { return x[0] === a; })[0]; return '<button class="pj-key p23-acc" type="button" data-copy="' + esc(acc[1]) + '" data-copy-label="Login ' + esc(acc[1]) + ' skopiowany" data-tip="' + esc(a) + ': kopiuj login">' + esc(acc[1]) + '</button>'; }).join('') + '</dd>' +
            '<dt>Nie dotykaj</dt><dd><ul class="p23-avoid">' + p.avoid.map(function (i) { return '<li>' + icon('minus-circle', 'icon-sm') + esc(AVOID[i]) + '</li>'; }).join('') + '</ul></dd>' +
            '<dt>Limity</dt><dd>' + p.min + ' min · ' + plStr(p.steps, 'krok', 'kroki', 'kroków') + '</dd>' +
            '<dt>Model</dt><dd>' + esc(agentModel(p.agent)) + ' ' + PJ.st('agent', 'lokalny · atlas') + '</dd><dt>Autor</dt><dd>' + PJ.who(p.owner, { size: 'sm' }) + '<span class="pj-muted">' + F.date(p.created) + '</span></dd></dl>' +
            '<div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p23-start="' + p.id + '">' + icon('play') + 'Uruchom teraz</button><button class="btn btn-sm" type="button" data-p23-edit="' + p.id + '">' + icon('edit') + 'Edytuj plan</button></div>';
        } },
        { id: 'przebiegi', label: 'Przebiegi', n: runs.length, render: function () {
          return runs.map(function (r) { return '<button class="pj-row" type="button" data-p23-run="' + r.id + '"><span class="cell-ico p23-ico">' + icon('history') + '</span><span class="cell-2"><span class="cell-title">#' + r.n + ' · ' + whenText(r.start) + '</span><span class="cell-sub">' + r.stepsDone + ' kroków · ' + coverText(r.cover) + '</span></span><span class="pj-row-meta">' + stHtml(RSTATE, r.state) + '<span>' + (r.state === 'live' ? 'trwa' : r.state === 'queued' ? 'w kolejce' : plStr(r.found, 'problem', 'problemy', 'problemów')) + '</span></span></button>'; }).join('') || '<div class="pj-muted">Plan nie był jeszcze uruchomiony.</div>';
        } },
        { id: 'pokrycie', label: 'Pokrycie', render: function () { var seen = {}; runs.forEach(function (r) { r.cover.forEach(function (s) { seen[s] = (seen[s] || 0) + 1; }); }); return '<div class="pj-muted p23-small">Ekrany zakresu planu odwiedzone w ostatnich przebiegach.</div>' + mapHtml(p.mods, seen, true); } }
      ] }, o);
  }
  function planMenu(id) {
    var p = planById[id];
    return [{ label: 'Uruchom teraz', icon: 'play', run: function () { startRun(id); } }, { label: 'Edytuj plan…', icon: 'edit', run: function () { planWindow(p); } },
      { label: 'Duplikuj', icon: 'copy', run: function () { var copy = JSON.parse(JSON.stringify(p)); copy.id = 'pl-' + Date.now().toString(36); copy.name = p.name + ' (kopia)'; copy.trigger = 'na żądanie'; copy.owner = D.me; copy.created = '2026-12-03'; addPlan(copy, 'Zduplikowano plan: ' + p.name); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/' + PID + '/testy/plany/' + id, 'Link skopiowany'); } }, { sep: true },
      p.archived ? { label: 'Przywróć plan', icon: 'restore', run: function () { archivePlan(p, false); } } : { label: 'Archiwizuj', icon: 'archive', run: function () { archivePlan(p, true); } }];
  }
  // an archived plan leaves the list (its runs and evidence stay); the view "Zarchiwizowane" lists it and restores it
  var showArch = false;
  function planRows() { return PLANS.filter(function (p) { return showArch ? p.archived : !p.archived; }); }
  function archivePlan(p, on) {
    if (on) p.archived = { at: D.NOW, by: D.me }; else delete p.archived;
    if (showArch && !PLANS.some(function (x) { return x.archived; })) showArch = false;
    tables.plany.setRows(planRows()); PJ.ctx(null);
    toast((on ? 'Zarchiwizowano plan: ' + p.name + '. Przebiegi i dowody zostają' : 'Przywrócono plan: ' + p.name), { icon: on ? 'archive' : 'restore', undo: function () { archivePlan(p, !on); } });
  }
  PJ.registerMenu('p23-plan', function (a, id) { return planMenu(id); });
  function addPlan(p, text) {
    PLANS.push(p); planById[p.id] = p;
    if (!tables.plany) build('plany');
    tables.plany.addRows([p], { top: true, flash: true });
    sizePlans();
    toast(text, { undo: function () { tables.plany.setRows(tables.plany.all().filter(function (x) { return x.id !== p.id; })); } });
  }

  // =============================================================================
  // New plan / edit plan (scene nowy-plan)
  // =============================================================================
  function planWindow(p) {
    var isNew = !p;
    p = p || { name: 'Raporty i eksport: operator klienta', agent: 'ag-explore', mods: ['API raportów', 'Dashboard EMI'], accounts: ['operator klienta', 'audytor'], avoid: [0, 1, 2],
      goal: 'Sprawdź jako operator klienta i audytor, czy eksport raportów działa tylko w dozwolonym zakresie i czy po wygaśnięciu sesji nie da się pobrać pliku z zapamiętanego linku.', min: 30, steps: 120, trigger: 'na żądanie' };
    var mods = MODS.map(function (m) { return '<label class="p23-check"><input type="checkbox" name="mod" value="' + esc(m) + '"' + (p.mods.indexOf(m) >= 0 ? ' checked' : '') + '><span>' + esc(m) + '<small>' + SCREENS[m].length + ' ' + PJ.plural(SCREENS[m].length, 'ekran', 'ekrany', 'ekranów') + '</small></span></label>'; }).join('');
    var accs = ENV.accounts.map(function (a) { return '<label class="p23-check"><input type="checkbox" name="acc" value="' + a[0] + '"' + (p.accounts.indexOf(a[0]) >= 0 ? ' checked' : '') + '><span>' + esc(a[0]) + '<small class="pj-key">' + esc(a[1]) + '</small></span></label>'; }).join('');
    var avoid = AVOID.map(function (t, i) { return '<label class="p23-check is-wide"><input type="checkbox" name="avoid" value="' + i + '"' + (p.avoid.indexOf(i) >= 0 ? ' checked' : '') + '><span>' + esc(t) + '</span></label>'; }).join('');
    var agents = ['ag-explore', 'ag-test'].map(function (id) { var a = D.person(id); return '<label class="pj-option"><input type="radio" name="agent" value="' + id + '"' + (p.agent === id ? ' checked' : '') + '><span><b>' + esc(a.name) + ' · ' + esc(a.model) + '</b><span>' + (id === 'ag-explore' ? 'Patrzy na zrzuty ekranu i klika jak człowiek. Najlepszy do eksploracji.' : 'Czyta drzewo dostępności zamiast zrzutów. Szybszy, wyłapuje braki etykiet.') + '</span></span></label>'; }).join('');
    var w = PJ.window({ title: isNew ? 'Nowy plan testu agentowego' : 'Edytuj plan: ' + p.name, icon: 'target', size: 'lg',
      body: '<div class="p23-plan-form">' +
        '<div class="p23-col"><label class="p23-lbl" for="p23-name">Nazwa</label><input class="input" id="p23-name" name="name" value="' + esc(p.name) + '">' +
        '<label class="p23-lbl" for="p23-goal">Cel po ludzku</label><textarea class="textarea" id="p23-goal" name="goal" rows="4">' + esc(p.goal) + '</textarea><span class="pj-form-hint p23-hint">Pisz tak, jak tłumaczysz zadanie nowej osobie w zespole. Agent sam wybierze ścieżki.</span>' +
        '<div class="p23-lbl">Zakres: moduły NextApp</div><div class="p23-checks">' + mods + '</div>' +
        '<div class="p23-lbl">Czego nie dotykać</div><div class="p23-checks is-col">' + avoid + '</div><input class="input" name="avoidMore" placeholder="Dopisz własne ograniczenie, np. „nie zmieniaj strefy czasowej serwera”"></div>' +
        '<div class="p23-col"><div class="p23-lbl">Środowisko (z rundy P09)</div><div class="pj-box p23-envbox"><div class="pj-box-title">' + icon('server') + esc(ENV.title) + '<span class="pj-spacer"></span>' + PJ.st('ok', 'publiczne, zatwierdzone') + '</div><div class="pj-box-text"><span class="pj-key">' + esc(ENV.url.replace('https://', '')) + '</span> · ' + esc(ENV.version) + '</div></div>' +
        '<div class="p23-lbl">Konta testowe</div><div class="p23-checks">' + accs + '</div><span class="pj-form-hint p23-hint">Hasła agent bierze z sejfu projektu w chwili logowania; nie trafiają do logu ani do nagrania.</span>' +
        '<div class="p23-lbl">Agent</div><div class="pj-options p23-opts">' + agents + '</div>' +
        '<div class="p23-limits"><label class="p23-lbl" for="p23-min">Limit czasu</label><span class="p23-unit"><input class="input" id="p23-min" name="min" type="number" min="5" max="240" value="' + p.min + '"> min</span><label class="p23-lbl" for="p23-steps">Limit kroków</label><span class="p23-unit"><input class="input" id="p23-steps" name="steps" type="number" min="10" max="500" value="' + p.steps + '"> kroków</span>' +
        '<label class="p23-lbl" for="p23-trig">Uruchamianie</label><select class="select" id="p23-trig" name="trigger">' + ['na żądanie', 'codziennie 06:30', 'przy nowym kandydacie', 'w poniedziałki 07:00'].map(function (t) { return '<option' + (t === p.trigger ? ' selected' : '') + '>' + t + '</option>'; }).join('') + '</select></div>' +
        '<div class="p23-model"><span class="p23-lbl">Model</span><span class="p23-model-opt is-on">' + icon('cpu') + '<span><b>lokalny</b> · atlas (RTX 4090)</span></span><span class="p23-model-opt" aria-disabled="true" data-tip="Zrzuty i nagrania środowiska testowego zawierają dane z kopii produkcji klientów. Agent testujący GUI działa tylko na modelu lokalnym (ustawienie w Agentach projektu)">' + icon('cloud-off') + '<span>zewnętrzny</span>' + icon('lock', 'icon-sm') + '</span></div></div>' +
        '</div>',
      foot: '<span class="pj-form-hint p23-foot-hint">' + icon('bot', 'icon-sm') + 'Problemy trafią do kolejki „Do weryfikacji” w P09; decyzję podejmuje tester.</span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn" type="button" data-plan-save>' + (isNew ? 'Zapisz plan' : 'Zapisz zmiany') + '</button>' + (isNew ? '<button class="btn btn-primary" type="button" data-plan-run>' + icon('play') + 'Zapisz i uruchom</button>' : ''),
      onOpen: function (bd) {
        function read() {
          var q = function (n) { return bd.querySelector('[name="' + n + '"]'); }, all = function (n) { return Array.prototype.slice.call(bd.querySelectorAll('[name="' + n + '"]:checked')).map(function (x) { return x.value; }); };
          return { name: q('name').value.trim(), goal: q('goal').value.trim(), mods: all('mod'), accounts: all('acc'), avoid: all('avoid').map(Number), agent: (bd.querySelector('[name="agent"]:checked') || {}).value || 'ag-explore', min: +q('min').value || 30, steps: +q('steps').value || 100, trigger: q('trigger').value };
        }
        function save(run) {
          var v = read();
          if (!v.name || !v.goal) { toast('Podaj nazwę i cel planu', { tone: 'warn' }); return; }
          if (!v.mods.length || !v.accounts.length) { toast('Wybierz co najmniej jeden moduł i jedno konto', { tone: 'warn' }); return; }
          w.close();
          if (isNew) {
            v.id = 'pl-' + Date.now().toString(36); v.owner = D.me; v.created = '2026-12-03';
            addPlan(v, 'Zapisano plan: ' + v.name);
            if (run) startRun(v.id);
          } else {
            var before = JSON.parse(JSON.stringify(p));
            Object.keys(v).forEach(function (k) { p[k] = v[k]; });
            if (tables.plany) tables.plany.update(p.id);
            planCtx(p.id, { open: false });
            toast('Zapisano plan: ' + p.name + '. Następny przebieg użyje nowej wersji', { undo: function () { Object.keys(before).forEach(function (k) { p[k] = before[k]; }); if (tables.plany) tables.plany.update(p.id); } });
          }
        }
        bd.querySelector('[data-plan-save]').addEventListener('click', function () { save(false); });
        var r = bd.querySelector('[data-plan-run]');
        if (r) r.addEventListener('click', function () { save(true); });
      } });
  }

  // =============================================================================
  // Runs: table of runs (history)
  // =============================================================================
  function buildRuns() {
    var h = host('przebiegi');
    tables.przebiegi = PJ.table(h, {
      name: 'p23-przebiegi', label: 'Przebiegi testów agentowych', rows: RUNS, rowHeight: 48,
      columns: [
        { key: 'n', label: 'Przebieg', flex: 200, ideal: 280, grow: 3, priority: 1, sort: function (r) { return r.start; }, render: function (r) { var p = planById[r.plan]; return '<span class="cell-ico p23-ico">' + icon('history') + '</span><span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub"><span class="pj-key">#' + r.n + '</span> · ' + (r.by === 'auto' ? 'harmonogram' : 'uruchomił(a) ' + esc(D.person(r.by).first)) + (r.note ? ' · ' + esc(r.note) : '') + '</span></span>'; } },
        { key: 'state', label: 'Stan', width: 118, priority: 1, sort: function (r) { return r.state; }, render: function (r) { return stHtml(RSTATE, r.state); } },
        { key: 'start', label: 'Start', width: 110, priority: 2, sort: function (r) { return r.start; }, render: function (r) { return '<span class="cell-2"><span class="cell-title p23-small">' + whenText(r.start) + '</span><span class="cell-sub">' + (r.end ? dur(r.start, r.end) : 'trwa') + '</span></span>'; } },
        { key: 'steps', label: 'Kroki', width: 72, priority: 4, align: 'end', sort: function (r) { return r.stepsDone; }, render: function (r) { return '<span class="p23-small" data-p23-steps="' + r.id + '">' + r.stepsDone + '</span>'; } },
        { key: 'cover', label: 'Ekrany', width: 84, priority: 3, align: 'end', sort: function (r) { return r.cover.length; }, render: function (r) { return '<span class="p23-small">' + r.cover.length + '</span>'; } },
        { key: 'found', label: 'Problemy', width: 128, priority: 1, sort: function (r) { return r.found; }, render: function (r) { var f = findingsOf(r.id), q = f.filter(function (x) { return x.state === 'kolejka'; }).length; return r.state === 'live' || r.state === 'queued' ? '<span class="pj-muted p23-small">' + (r.state === 'live' ? 'w toku' : 'czeka') + '</span>' : r.found ? '<span class="cell-2"><span class="cell-title p23-small">' + r.found + '</span><span class="cell-sub">' + (q ? q + ' w kolejce' : 'bez nowych') + '</span></span>' : '<span class="pj-muted p23-small">0</span>'; } },
        { key: 'agent', label: 'Agent', width: 150, priority: 5, sort: function (r) { return planById[r.plan].agent; }, render: function (r) { return PJ.who(planById[r.plan].agent, { size: 'sm', noModel: true }); } },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p23-run" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { return '#' + r.n + ' ' + planById[r.plan].name + ' ' + (r.note || ''); },
      onOpen: function (r) { runCtx(r.id); }, onEnter: function (r) { setView('run', r.id); },
      foot: function (v, all) { var f = all.reduce(function (s, r) { return s + r.found; }, 0); return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'przebieg', 'przebiegi', 'przebiegów') + ' w 7 dni</span><span class="pj-sep-dot"></span><span>' + plStr(f, 'problem', 'problemy', 'problemów') + '</span><span class="pj-sep-dot"></span><span>' + FINDINGS.filter(function (x) { return x.state === 'kolejka'; }).length + ' w kolejce Do weryfikacji</span><span class="pj-spacer"></span><span>Enter otwiera przebieg</span>'; }
    });
  }
  function runCtx(id, o) {
    var r = runById[id], p = planById[r.plan], f = findingsOf(id);
    PJ.ctx({ type: 'Przebieg testu agentowego', icon: 'history', key: '#' + r.n, title: p.name, sub: stHtml(RSTATE, r.state) + '<span class="pj-muted">' + whenText(r.start) + (r.end ? ' - ' + r.end.split('T')[1] : '') + '</span>', menu: function () { return runMenu(id); },
      tabs: [{ id: 'podsumowanie', label: 'Podsumowanie', render: function () {
        return '<dl class="pj-props"><dt>Agent</dt><dd>' + PJ.who(p.agent, { size: 'sm' }) + '</dd><dt>Środowisko</dt><dd><span class="pj-key">' + esc(ENV.title) + '</span></dd><dt>Kroki</dt><dd>' + r.stepsDone + ' z ' + p.steps + '</dd><dt>Pokrycie</dt><dd>' + coverText(r.cover) + '</dd>' + (r.note ? '<dt>Uwagi</dt><dd>' + esc(r.note) + '</dd>' : '') + '</dl>' +
          '<section><div class="pj-sec-title">' + icon('bug') + 'Problemy<span class="n">' + f.length + '</span></div>' + (f.map(function (x) { return '<div class="pj-row" data-p23-finding="' + x.id + '"><span class="cell-2"><span class="cell-title">' + esc(x.title) + '</span><span class="cell-sub">' + esc(SCREEN[x.screen].name) + ' · ' + esc(x.account) + '</span></span><span class="pj-row-meta">' + stHtml(FSTATE, x.state) + '</span></div>'; }).join('') || '<div class="pj-muted p23-small">' + (r.state === 'live' ? 'Przebieg trwa.' : 'Brak problemów.') + '</div>') + '</section>' +
          '<div class="pj-actions"><button class="btn btn-primary btn-sm" type="button" data-p23-open-run="' + id + '">' + icon(r.state === 'live' || r.state === 'queued' ? 'eye' : 'external') + (r.state === 'live' ? 'Podgląd na żywo' : r.state === 'queued' ? 'Pokaż kolejkę' : 'Otwórz wyniki') + '</button></div>';
      } }] }, o);
  }
  function runMenu(id) {
    var r = runById[id];
    return [{ label: r.state === 'live' ? 'Podgląd na żywo' : r.state === 'queued' ? 'Pokaż kolejkę' : 'Otwórz wyniki', icon: 'external', run: function () { setView('run', id); } }, { label: 'Uruchom plan ponownie', icon: 'play', run: function () { startRun(r.plan); } },
      { label: 'Pobierz nagranie i log (ZIP)', icon: 'download', disabled: r.state === 'live' || r.state === 'queued' ? 'Nagranie będzie gotowe po zakończeniu przebiegu' : undefined, run: function () { toast('Pobieranie: przebieg-' + r.n + '.zip (nagranie, zrzuty, log konsoli, ścieżka kroków)'); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/nextapp/testy/przebiegi/' + r.n, 'Link skopiowany'); } }];
  }
  PJ.registerMenu('p23-run', function (a, id) { return runMenu(id); });

  // =============================================================================
  // Coverage map: which screens the agent visited (7 days), per module
  // =============================================================================
  function visitsAll() { var seen = {}; RUNS.forEach(function (r) { r.cover.forEach(function (s) { seen[s] = (seen[s] || 0) + 1; }); }); return seen; }
  function findCount(sid) { return FINDINGS.filter(function (f) { return f.screen === sid && f.state !== 'szum'; }).length; }
  function mapHtml(mods, seen, compact) {
    var max = 1;
    Object.keys(seen).forEach(function (k) { max = Math.max(max, seen[k]); });
    return '<div class="p23-map' + (compact ? ' is-compact' : '') + '">' + mods.map(function (m) {
      var list = SCREENS[m] || [], vis = list.filter(function (s) { return seen[s[0]]; }).length;
      return '<section class="p23-map-mod"><div class="p23-map-h"><span>' + esc(m) + '</span><span class="pj-muted">' + vis + '/' + list.length + '</span></div><div class="p23-map-tiles">' + list.map(function (s) {
        var n = seen[s[0]] || 0, fc = findCount(s[0]);
        return '<button class="p23-tile' + (n ? '' : ' is-none') + '" type="button" data-p23-screen="' + s[0] + '" style="--v:' + (n / max).toFixed(2) + '" data-tip="' + esc(s[1] + ': ' + (n ? n + ' ' + PJ.plural(n, 'przebieg', 'przebiegi', 'przebiegów') : 'nieodwiedzony') + (fc ? ', ' + fc + ' ' + PJ.plural(fc, 'problem', 'problemy', 'problemów') : '')) + '"><span class="p23-tile-t">' + esc(s[1]) + '</span>' + (compact ? '' : '<span class="p23-tile-n">' + (n ? n + '×' : 'brak') + '</span>') + (fc ? '<span class="p23-tile-f">' + icon('bug', 'icon-sm') + fc + '</span>' : '') + '</button>';
      }).join('') + '</div></section>';
    }).join('') + '</div>';
  }
  function buildCoverage() {
    var h = host('pokrycie'), seen = visitsAll(), vis = ALL_SCREENS.filter(function (s) { return seen[s]; }).length, missing = ALL_SCREENS.filter(function (s) { return !seen[s]; });
    h.innerHTML = '<div class="pj-body-scroll"><div class="p23-cov">' +
      '<div class="p23-cov-head"><div class="p23-cov-big"><span data-count>' + vis + '</span><span class="pj-muted">z ' + ALL_SCREENS.length + ' ' + PJ.plural(ALL_SCREENS.length, 'ekranu', 'ekranów', 'ekranów') + ' ' + esc(PJ.project().name) + ' odwiedzonych w 7 dni</span></div>' +
      '<div class="p23-cov-legend"><span><i class="is-lo"></i>1 przebieg</span><span><i class="is-hi"></i>wiele</span><span><i class="is-none"></i>nieodwiedzony</span><span>' + icon('bug', 'icon-sm') + 'problemy</span></div></div>' +
      (missing.length ? '<div class="pj-box is-warn p23-cov-miss"><div class="pj-box-title">' + icon('alert') + missing.length + ' ' + PJ.plural(missing.length, 'ekran', 'ekrany', 'ekranów') + ' bez wizyty w 7 dni</div><div class="pj-box-text">' + missing.map(function (s) { return esc(SCREEN[s].name); }).join(', ') + '. Integrację SDP plany pomijają (system zewnętrzny klienta). API raportów jest w zakresie trwającego przebiegu #42; pozostałe ekrany są w zakresie planów, ale agent nie dotarł do nich w limicie kroków.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p23-plan-missing>' + icon('plus') + 'Plan dla brakujących ekranów</button></div></div>' : '') +
      mapHtml(MODS, seen, false) + '</div></div>';
    PJ.hydrate(h);
  }
  function screenCtx(sid) {
    var s = SCREEN[sid], runs = RUNS.filter(function (r) { return r.cover.indexOf(sid) >= 0; }), f = FINDINGS.filter(function (x) { return x.screen === sid; });
    PJ.ctx({ type: 'Ekran NextApp · ' + s.module, icon: 'monitor', title: s.name, sub: '<span class="pj-key">' + esc(urlOf(s.path)) + '</span>', tabs: [{ id: 'ekran', label: 'Ekran', render: function () {
      return '<section><div class="pj-sec-title">' + icon('history') + 'Przebiegi z wizytą<span class="n">' + runs.length + '</span></div>' + (runs.map(function (r) { return '<button class="pj-row" type="button" data-p23-run="' + r.id + '"><span class="cell-2"><span class="cell-title">#' + r.n + ' · ' + esc(planById[r.plan].name) + '</span><span class="cell-sub">' + whenText(r.start) + '</span></span><span class="pj-row-meta">' + stHtml(RSTATE, r.state) + '</span></button>'; }).join('') || '<div class="pj-muted p23-small">Żaden przebieg w 7 dni nie odwiedził tego ekranu.</div>') + '</section>' +
        '<section><div class="pj-sec-title">' + icon('bug') + 'Problemy<span class="n">' + f.length + '</span></div>' + (f.map(function (x) { return '<div class="pj-row" data-p23-finding="' + x.id + '"><span class="cell-2"><span class="cell-title">' + esc(x.title) + '</span><span class="cell-sub">#' + runById[x.run].n + ' · ' + esc(x.account) + '</span></span><span class="pj-row-meta">' + stHtml(FSTATE, x.state) + '</span></div>'; }).join('') || '<div class="pj-muted p23-small">Brak.</div>') + '</section>' +
        (runs.length ? '' : '<div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-p23-plan-missing>' + icon('plus') + 'Utwórz plan z tym ekranem</button></div>');
    } }] });
  }

  // =============================================================================
  // One run: live view (przebieg) or results (wyniki)
  // =============================================================================
  // live path of run #42: [step text, screen id, clicked element, x %, y %, finding?]
  var LIVE_DONE = [
    ['Zaloguj się jako test.operator', 'opc-new', 'Zaloguj', 50, 60], ['Otwórz Import OPC → Nowy import', 'opc-new', 'Nowy import', 18, 30], ['Wgraj arkusz serwerownia-B-pomiary.xlsx (124 300 wierszy)', 'opc-new', 'Wybierz plik', 46, 46],
    ['Dopasuj kolumny: NodeId, BrowseName, Wartość, Jednostka', 'opc-map', 'Zastosuj mapowanie', 70, 78], ['Kliknij „Importuj”', 'opc-map', 'Importuj', 84, 86], ['Obserwuj postęp: paczka 1 z 3', 'opc-prog', 'Pasek postępu', 50, 40],
    ['Obserwuj postęp: paczka 3 z 3, import zakończony', 'opc-prog', 'Zakończono', 50, 40], ['Otwórz „Raport błędów” importu #1184', 'opc-err', 'Raport błędów', 72, 24]
  ];
  var LIVE_NEXT = [
    ['Filtruj raport: tylko błędy jednostek (14 wierszy)', 'opc-err', 'Filtr: jednostki', 30, 24], ['Kliknij „Pobierz CSV”', 'opc-err', 'Pobierz CSV', 82, 24],
    ['Czekaj 10 s: brak pobrania, brak komunikatu, brak żądania w sieci', 'opc-err', 'Pobierz CSV', 82, 24, true], ['Zaloguj się jako test.admin i powtórz', 'opc-err', 'Pobierz CSV', 82, 24],
    ['Plik raport-bledow-1184.csv pobrany: problem dotyczy tylko roli operator', 'opc-err', 'Pobrano', 82, 24], ['Otwórz API raportów → Raporty', 'api-rep', 'Raporty', 18, 36], ['Kliknij „Eksport” raportu dziennego', 'api-exp', 'Eksport', 78, 30]
  ];
  var NEW_FINDING = { id: 'fd-5', run: 'r-42', screen: 'opc-err', account: 'operator', title: 'Raport błędów importu: „Pobierz CSV” nie reaguje dla roli operator', sev: 'istotny', occ: 1, occAll: 1, state: 'kolejka', target: 'Pobierz CSV',
    repro: ['Zaloguj się jako test.operator', 'Otwórz Import OPC → import #1184 → Raport błędów', 'Kliknij „Pobierz CSV”', 'Nic się nie dzieje; konto test.admin pobiera plik'], console: [['10:31:12.402', 'error', 'GET /api/v3/imports/1184/errors.csv 403 (Forbidden)'], ['10:31:12.405', 'warn', 'download(): response not ok, ignored']], rec: '0:24',
    dedup: 'Nowy odcisk (GET /api/v3/imports/{id}/errors.csv 403 dla roli operator). Brak podobnych zadań.' };
  // live state survives pause and leaving the view: i = steps of LIVE_NEXT already done, sec = elapsed seconds
  var live = { timer: 0, clock: 0, i: 0, sec: 18 * 60 + 4, start: null };
  function stopLive() { clearInterval(live.timer); clearInterval(live.clock); live.timer = live.clock = 0; }
  function previewHtml(step, account) {
    var s = SCREEN[step[1]], acc = account ? 'test.' + account : /admin/.test(step[0]) ? 'test.admin' : 'test.operator';
    return '<div class="p23-browser"><div class="p23-browser-bar"><i></i><i></i><i></i><span class="p23-url">' + icon('lock', 'icon-sm') + esc(urlOf(s.path)) + '</span><span class="p23-acc-chip">' + icon('user', 'icon-sm') + esc(acc) + '</span></div>' +
      '<div class="p23-page"><div class="p23-page-side">' + MODS.map(function (m) { return '<span' + (m === s.module ? ' class="is-on"' : '') + '>' + esc(m) + '</span>'; }).join('') + '</div><div class="p23-page-main"><div class="p23-page-h">' + esc(s.name) + '</div>' +
      '<div class="p23-page-tools"><i></i><i></i><span class="pj-spacer"></span><i class="is-btn"></i></div><div class="p23-page-rows">' + [0, 1, 2, 3, 4, 5].map(function (i) { return '<div' + (i === 0 ? ' class="is-head"' : '') + '><i></i><i></i><i></i><i></i></div>'; }).join('') + '</div></div>' +
      '<span class="p23-target" style="left:' + step[3] + '%;top:' + step[4] + '%"><b>' + esc(step[2]) + '</b></span><span class="p23-cursor" style="left:' + step[3] + '%;top:' + step[4] + '%"></span></div></div>';
  }
  function stepRow(st, n, on) { return '<li class="' + (on ? 'is-now' : '') + (st[5] ? ' is-bad' : '') + '"><span class="p23-step-n">' + n + '</span><span class="p23-step-t">' + esc(st[0]) + '<small>' + esc(SCREEN[st[1]].name) + '</small></span>' + (st[5] ? icon('bug', 'icon-sm') : '') + '</li>'; }
  function fmtClock(s) { var m = Math.floor(s / 60), x = s % 60; return (m < 10 ? '0' : '') + m + ':' + (x < 10 ? '0' : '') + x; }
  var LIVE_BASE = 23 - LIVE_DONE.length;
  function renderRun() {
    var r = runById[runShown];
    if (!hosts.run) host('run');
    var h = hosts.run;
    h.hidden = false;
    if (r.state === 'queued') { renderQueued(h, r); return; }
    if (r.state !== 'live') { renderResults(h, r); return; }
    var p = planById[r.plan], path = r.id === 'r-42' ? LIVE_DONE.concat(LIVE_NEXT.slice(0, live.i)) : [];
    if (r.id !== 'r-42') { h.innerHTML = '<div class="pj-empty p23-queued">' + icon('play') + '<b>Przebieg #' + r.n + ' startuje</b><span>' + esc(agentName(p.agent)) + ' loguje się kontem ' + esc(ENV.accounts.filter(function (a) { return a[0] === p.accounts[0]; })[0][1]) + ' na ' + esc(ENV.title) + '. Pierwszy zrzut pojawi się za kilka sekund.</span></div>'; return; }
    var cur = path[path.length - 1];
    h.innerHTML = '<div class="p23-live">' +
      '<div class="p23-live-main"><div class="p23-live-head">' + PJ.st('info busy', 'na żywo') + '<span class="p23-live-what" data-p23="what">' + esc(LIVE_NEXT[live.i] ? cur[0] : 'Agent planuje następny krok…') + '</span><span class="pj-spacer"></span><span class="pj-muted p23-small">ostatni zrzut · co 2 s</span></div>' +
      '<div class="p23-live-shot" data-p23="shot">' + previewHtml(cur) + '</div></div>' +
      '<aside class="p23-live-side"><div class="p23-counters"><div><span class="p23-cnt" data-p23="time">' + fmtClock(live.sec) + '</span><span class="pj-muted">z ' + p.min + ' min</span></div><div><span class="p23-cnt" data-p23="steps">' + r.stepsDone + '</span><span class="pj-muted">z ' + p.steps + ' kroków</span></div><div><span class="p23-cnt" data-p23="found">' + r.found + '</span><span class="pj-muted">' + PJ.plural(r.found, 'problem', 'problemy', 'problemów') + '</span></div></div>' +
      '<div class="pj-progress p23-live-prog"><i data-p23="prog" style="--p:' + (r.stepsDone / p.steps).toFixed(3) + '"></i></div>' +
      '<div class="pj-sec-title">' + icon('route') + 'Ścieżka kroków<span class="pj-spacer"></span><span class="pj-muted">' + LIVE_BASE + ' wcześniejszych zwinięto</span></div>' +
      '<ol class="p23-steps" data-p23="path">' + path.map(function (s, i) { return stepRow(s, LIVE_BASE + 1 + i, i === path.length - 1); }).join('') + '</ol>' +
      '<div class="p23-live-found" data-p23="lfound"></div>' +
      '<div class="pj-box p23-live-plan"><div class="pj-box-title">' + icon('target') + 'Cel planu</div><div class="pj-box-text">' + esc(p.goal) + '</div><div class="pj-box-acts"><button class="pj-link p23-small" type="button" data-p23-plan="' + p.id + '">Pokaż plan</button></div></div></aside></div>';
    var pathEl = h.querySelector('[data-p23="path"]');
    pathEl.scrollTop = pathEl.scrollHeight;
    if (r.found) foundLive(h, r, true);
    function tick() {
      var st = LIVE_NEXT[live.i];
      if (!st) { clearInterval(live.timer); live.timer = 0; h.querySelector('[data-p23="what"]').textContent = 'Agent planuje następny krok…'; return; }
      live.i++; r.stepsDone++;
      Array.prototype.forEach.call(pathEl.querySelectorAll('.is-now'), function (x) { x.classList.remove('is-now'); });
      pathEl.insertAdjacentHTML('beforeend', stepRow(st, r.stepsDone, true));
      pathEl.scrollTop = pathEl.scrollHeight;
      h.querySelector('[data-p23="shot"]').innerHTML = previewHtml(st);
      h.querySelector('[data-p23="what"]').textContent = st[0];
      h.querySelector('[data-p23="steps"]').textContent = r.stepsDone;
      h.querySelector('[data-p23="prog"]').style.setProperty('--p', (r.stepsDone / p.steps).toFixed(3));
      if (r.cover.indexOf(st[1]) < 0) r.cover.push(st[1]);
      if (tables.przebiegi) tables.przebiegi.update(r.id);
      if (st[5]) foundLive(h, r);
    }
    live.start = function () {
      stopLive();
      live.clock = setInterval(function () { live.sec++; var t = h.querySelector('[data-p23="time"]'); if (t) t.textContent = fmtClock(live.sec); }, 1000);
      if (reduce) { while (LIVE_NEXT[live.i]) tick(); } else live.timer = setInterval(tick, 1700);
    };
    live.start();
  }
  // a run started from a plan while #42 holds the environment waits in the queue
  function renderQueued(h, r) {
    var p = planById[r.plan], busy = runById['r-42'];
    h.innerHTML = '<div class="pj-empty p23-queued">' + icon('hourglass') + '<b>Przebieg #' + r.n + ' czeka w kolejce</b><span>' + esc(p.name) + '. Na środowisku ' + esc(ENV.title) + ' pracuje teraz przebieg #' + busy.n + '; jeden agent GUI naraz, żeby przebiegi nie zmieniały sobie danych.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p23-open-run="r-42">' + icon('eye') + 'Podgląd #' + busy.n + '</button></div></div>';
  }
  function foundLive(h, r, quiet) {
    if (FINDINGS.indexOf(NEW_FINDING) < 0) { FINDINGS.push(NEW_FINDING); r.found = 1; verifyCount++; }
    h.querySelector('[data-p23="found"]').textContent = '1';
    var vc = doc.querySelector('[data-p23="vcount"]'); if (vc) vc.textContent = verifyCount;
    h.querySelector('[data-p23="lfound"]').innerHTML = '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('bug') + esc(NEW_FINDING.title) + '</div><div class="pj-box-text">Zrzut, nagranie ' + NEW_FINDING.rec + ' i log konsoli dołączone. ' + esc(NEW_FINDING.dedup) + '</div><div class="pj-box-acts"><a class="btn btn-sm" href="p09-testy.html?scene=weryfikacja">' + icon('bot') + 'W kolejce Do weryfikacji</a><button class="btn btn-sm btn-ghost" type="button" data-p23-finding="fd-5">' + icon('panel-right') + 'Dowody</button></div></div>';
    if (quiet) return;
    toast('Agent eksplorator znalazł problem: trafił do kolejki Do weryfikacji (' + verifyCount + ')', { icon: 'bug', tone: 'warn', action: { label: 'Pokaż', run: function () { findingCtx('fd-5'); } } });
  }
  // results of a finished run: summary strip, findings list, evidence of the selected finding, coverage of the run
  var selFinding = null;
  function renderResults(h, r) {
    var p = planById[r.plan], f = findingsOf(r.id), q = f.filter(function (x) { return x.state === 'kolejka'; }).length, noise = f.filter(function (x) { return x.state === 'szum'; }).length, real = f.length - noise;
    selFinding = (f.filter(function (x) { return x.state === 'kolejka'; })[0] || f[0] || {}).id || null;
    var seen = {}; r.cover.forEach(function (s) { seen[s] = 1; });
    h.innerHTML = '<div class="p23-res">' +
      '<div class="p23-res-strip"><div><b>' + (r.end ? dur(r.start, r.end) : '-') + '</b><span>czas · ' + whenText(r.start) + '</span></div><div><b>' + r.stepsDone + '</b><span>kroków z ' + p.steps + '</span></div><div><b>' + r.cover.length + '</b><span>ekranów z ' + screensOf(p.mods).length + ' w zakresie</span></div><div><b>' + (r.accounts || p.accounts.length) + '</b><span>' + PJ.plural(r.accounts || p.accounts.length, 'konto', 'konta', 'kont') + '</span></div>' +
      '<div class="' + (q ? 'is-warn' : '') + '"><b>' + real + '</b><span>' + PJ.plural(real, 'problem', 'problemy', 'problemów') + ' · ' + q + ' do weryfikacji' + (noise ? ' · ' + noise + ' szum' : '') + '</span></div>' + (r.note ? '<div class="is-warn p23-res-note"><span>' + esc(r.note) + '</span></div>' : '') + '</div>' +
      '<div class="p23-res-main"><div class="p23-res-list"><div class="pj-sec-title">' + icon('bug') + 'Problemy po deduplikacji<span class="n">' + f.length + '</span></div>' +
      (f.map(function (x) { return '<button class="p23-fcard' + (x.id === selFinding ? ' is-on' : '') + (x.state === 'szum' ? ' is-noise' : '') + '" type="button" data-p23-pick="' + x.id + '"><span class="p23-fcard-t">' + esc(x.title) + '</span><span class="p23-fcard-m">' + stHtml(FSTATE, x.state) + '<span>' + esc(SCREEN[x.screen].name) + ' · ' + esc(x.account) + '</span>' + (x.occ > 1 ? '<span>' + x.occ + '×</span>' : '') + '</span></button>'; }).join('') || '<div class="pj-empty">' + icon('check-circle') + '<b>Bez problemów</b><span>Agent nie znalazł niczego do zgłoszenia.</span></div>') +
      '<div class="pj-sec-title p23-res-cov">' + icon('layers') + 'Pokrycie przebiegu</div>' + mapHtml(p.mods, seen, true) + '</div>' +
      '<div class="p23-res-ev" data-p23="ev"></div></div></div>';
    renderEvidence(h);
  }
  function evidenceHtml(x) {
    var r = runById[x.run];
    var state = x.state === 'kolejka' ? '<div class="pj-box is-agent"><div class="pj-box-title">' + icon('bot') + 'W kolejce „Do weryfikacji” (P09)' + (x.task ? ' · <button class="pj-key" type="button" data-open-tab="task:' + x.task + '">' + x.task + '</button>' : '') + '</div><div class="pj-box-text">' + esc(x.dedup) + '</div><div class="pj-box-acts"><a class="btn btn-sm" href="p09-testy.html?scene=weryfikacja">' + icon('external') + 'Otwórz w kolejce</a><button class="btn btn-sm" type="button" data-p23-noise="' + x.id + '">' + icon('eye-off') + 'Oznacz jako szum</button></div></div>'
      : x.state === 'duplikat' ? '<div class="pj-box"><div class="pj-box-title">' + icon('merge') + 'Duplikat <button class="pj-key" type="button" data-open-tab="task:' + x.task + '">' + x.task + '</button></div><div class="pj-box-text">' + esc(x.dedup) + '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p23-unmerge="' + x.id + '">' + icon('undo') + 'To nie duplikat: wyślij do weryfikacji</button></div></div>'
      : '<div class="pj-box"><div class="pj-box-title">' + icon('eye-off') + 'Szum</div><div class="pj-box-text">' + esc(x.dedup) + '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p23-unmerge="' + x.id + '">' + icon('undo') + 'Jednak wyślij do weryfikacji</button></div></div>';
    return '<div class="p23-ev-head"><h3>' + esc(x.title) + '</h3><span class="pj-muted p23-small">#' + r.n + ' · ' + esc(SCREEN[x.screen].name) + ' · konto ' + esc(x.account) + ' · ' + x.occAll + ' ' + PJ.plural(x.occAll, 'wystąpienie', 'wystąpienia', 'wystąpień') + '</span></div>' + state +
      '<div class="p23-ev-grid"><section><div class="pj-sec-title">' + icon('image') + 'Zrzut w chwili błędu</div>' + previewHtml([x.title, x.screen, x.target, 62, 34], x.account) + '</section>' +
      '<section><div class="pj-sec-title">' + icon('play') + 'Nagranie<span class="pj-spacer"></span><button class="pj-link" type="button" data-p23-dl="' + x.id + '">Pobierz</button></div><div class="p23-player"><button class="pj-icon-btn" type="button" data-p23-play aria-label="Odtwórz nagranie" data-tip="Odtwórz">' + icon('play') + '</button><span class="pj-progress"><i style="--p:.0"></i></span><span class="pj-key">' + esc(x.rec) + '</span></div>' +
      '<div class="pj-sec-title p23-mt">' + icon('list-ordered') + 'Kroki odtworzenia<span class="pj-spacer"></span><button class="pj-link" type="button" data-copy="' + esc(x.repro.map(function (s, i) { return (i + 1) + '. ' + s; }).join('\n')) + '" data-copy-label="Kroki skopiowane">Kopiuj</button></div><ol class="p23-repro">' + x.repro.map(function (s) { return '<li>' + esc(s) + '</li>'; }).join('') + '</ol></section></div>' +
      '<section><div class="pj-sec-title">' + icon('terminal') + 'Log konsoli<span class="n">' + x.console.length + '</span></div>' + (x.console.length ? '<div class="p23-console">' + x.console.map(function (l) { return '<div class="is-' + l[1] + '"><span>' + esc(l[0]) + '</span><span>' + esc(l[2]) + '</span></div>'; }).join('') + '</div>' : '<div class="pj-muted p23-small">Konsola bez błędów; problem jest widoczny tylko w interfejsie.</div>') + '</section>';
  }
  function renderEvidence(h) {
    var ev = h.querySelector('[data-p23="ev"]');
    if (!ev) return;
    var x = FINDINGS.filter(function (y) { return y.id === selFinding; })[0];
    ev.innerHTML = x ? evidenceHtml(x) : '<div class="pj-empty">' + icon('check-circle') + '<b>Nic do pokazania</b></div>';
    PJ.hydrate(ev);
  }
  function findingCtx(id) {
    var x = FINDINGS.filter(function (y) { return y.id === id; })[0];
    if (!x) return;
    PJ.ctx({ type: 'Problem z testu agentowego', icon: 'bug', key: '#' + runById[x.run].n, title: x.title, sub: stHtml(FSTATE, x.state), tabs: [{ id: 'dowody', label: 'Dowody', render: function () { return evidenceHtml(x); } }] });
  }
  function setFindingState(id, state) {
    var x = FINDINGS.filter(function (y) { return y.id === id; })[0], before = x.state;
    x.state = state;
    var redraw = function () { if (view === 'run' && hosts.run) { selFinding = id; renderResults(hosts.run, runById[runShown]); selFinding = id; hosts.run.querySelectorAll('[data-p23-pick]').forEach(function (b) { b.classList.toggle('is-on', b.getAttribute('data-p23-pick') === id); }); renderEvidence(hosts.run); } if (tables.przebiegi) tables.przebiegi.refresh(); };
    redraw();
    toast(state === 'szum' ? 'Oznaczono jako szum; podobne zdarzenia agent pominie w tym projekcie' : 'Wysłano do kolejki Do weryfikacji (P09)', { undo: function () { x.state = before; redraw(); } });
  }

  // =============================================================================
  // Starting a run
  // =============================================================================
  function startRun(planId) {
    var p = planById[planId], busy = RUNS.filter(function (r) { return r.state === 'live'; })[0], same = RUNS.filter(function (r) { return r.plan === planId && (r.state === 'live' || r.state === 'queued'); })[0];
    if (same) { setView('run', same.id); return; }
    var n = RUNS.reduce(function (m, r) { return Math.max(m, r.n); }, 0) + 1;
    var r = { id: 'r-' + n, n: n, plan: planId, state: busy ? 'queued' : 'live', start: '2026-12-03T10:30', by: D.me, stepsDone: 0, cover: [], found: 0 };
    RUNS.unshift(r); runById[r.id] = r;
    if (tables.przebiegi) tables.przebiegi.addRows([r], { top: true, flash: true });
    if (tables.plany) tables.plany.refresh();
    refreshRecent();
    toast('Uruchomiono przebieg #' + n + ': ' + p.name + (busy ? '. Czeka w kolejce za #' + busy.n + ' (jeden agent GUI naraz na środowisku)' : ''), { icon: 'play', undo: function () { RUNS.splice(RUNS.indexOf(r), 1); if (tables.przebiegi) tables.przebiegi.setRows(RUNS.slice()); if (tables.plany) tables.plany.refresh(); refreshRecent(); } });
  }

  // =============================================================================
  // Events
  // =============================================================================
  bar.addEventListener('input', function (e) { if (e.target.hasAttribute('data-p23-search') && tables[view]) tables[view].setSearch(e.target.value); });
  doc.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var b;
    if ((b = e.target.closest('[data-testy-go]'))) { if (!b.classList.contains('active')) location.href = b.getAttribute('data-testy-go'); return; }
    if ((b = e.target.closest('[data-p23-view]'))) { setView(b.getAttribute('data-p23-view')); return; }
    if (e.target.closest('[data-p23-new]')) { planWindow(null); return; }
    if (e.target.closest('[data-p23-results]')) { setView('run', RUNS[0].id); return; }
    if (e.target.closest('[data-p23-arch]')) { showArch = !showArch; tables.plany.setRows(planRows()); PJ.ctx(null); return; }
    if ((b = e.target.closest('[data-p23-run]'))) { var rid = b.getAttribute('data-p23-run'); if (tables.przebiegi && !hosts.przebiegi.hidden) tables.przebiegi.activate(rid, { open: false }); runCtx(rid); return; }
    if ((b = e.target.closest('[data-p23-open-run]'))) { setView('run', b.getAttribute('data-p23-open-run')); return; }
    if ((b = e.target.closest('[data-p23-start]'))) { startRun(b.getAttribute('data-p23-start')); return; }
    if ((b = e.target.closest('[data-p23-rerun]'))) { startRun(b.getAttribute('data-p23-rerun')); return; }
    if ((b = e.target.closest('[data-p23-edit]'))) { planWindow(planById[b.getAttribute('data-p23-edit')]); return; }
    if ((b = e.target.closest('[data-p23-plan]'))) { planCtx(b.getAttribute('data-p23-plan')); return; }
    if ((b = e.target.closest('[data-p23-screen]'))) { screenCtx(b.getAttribute('data-p23-screen')); return; }
    if ((b = e.target.closest('[data-p23-finding]'))) { findingCtx(b.getAttribute('data-p23-finding')); return; }
    if ((b = e.target.closest('[data-p23-pick]'))) { selFinding = b.getAttribute('data-p23-pick'); hosts.run.querySelectorAll('[data-p23-pick]').forEach(function (x) { x.classList.toggle('is-on', x === b); }); renderEvidence(hosts.run); return; }
    if ((b = e.target.closest('[data-p23-noise]'))) { setFindingState(b.getAttribute('data-p23-noise'), 'szum'); return; }
    if ((b = e.target.closest('[data-p23-unmerge]'))) { setFindingState(b.getAttribute('data-p23-unmerge'), 'kolejka'); return; }
    if ((b = e.target.closest('[data-p23-dl]'))) { toast('Pobieranie nagrania problemu (WebM, ' + FINDINGS.filter(function (y) { return y.id === b.getAttribute('data-p23-dl'); })[0].rec + ')'); return; }
    if ((b = e.target.closest('[data-p23-play]'))) { var bar2 = b.parentNode.querySelector('.pj-progress > i'); bar2.style.setProperty('--p', bar2.style.getPropertyValue('--p') === '1' ? '0' : '1'); b.innerHTML = icon(bar2.style.getPropertyValue('--p') === '1' ? 'pause' : 'play'); return; }
    if (e.target.closest('[data-p23-plan-missing]')) { planWindow(null); return; }
    if ((b = e.target.closest('[data-p23-dequeue]'))) { var qr = runById[b.getAttribute('data-p23-dequeue')], at = RUNS.indexOf(qr); RUNS.splice(at, 1); if (tables.przebiegi) tables.przebiegi.setRows(RUNS.slice()); refreshRecent(); setView('przebiegi'); toast('Usunięto z kolejki przebieg #' + qr.n, { undo: function () { RUNS.splice(at, 0, qr); if (tables.przebiegi) tables.przebiegi.setRows(RUNS.slice()); refreshRecent(); } }); return; }
    if (e.target.closest('[data-p23-stop]')) { var r = runById[runShown]; stopLive(); r.state = 'stopped'; r.end = '2026-12-03T10:31'; r.note = 'zatrzymany ręcznie przez ' + D.me.toUpperCase(); r.cover = ['opc-new', 'opc-map', 'opc-prog', 'opc-err']; toolbar(); renderRun(); if (tables.przebiegi) tables.przebiegi.update(r.id); toast('Zatrzymano przebieg #' + r.n + '. Dowody zebrane do tej chwili zostają'); return; }
    if ((b = e.target.closest('[data-p23-pause]'))) { var paused = !!live.clock; if (paused) stopLive(); else if (live.start) live.start(); b.innerHTML = icon(paused ? 'play' : 'pause') + '<span class="pj-btn-text">' + (paused ? 'Wznów' : 'Wstrzymaj') + '</span>'; toast(paused ? 'Agent wstrzymany po bieżącym kroku' : 'Agent wznawia przebieg'); return; }
  });

  // =============================================================================
  // Scenes
  // =============================================================================
  // the live run and the results are scenes of NextApp; another project opens the results of its latest run
  if (PID !== 'nextapp' && (sc.scene === 'przebieg' || sc.scene === 'wyniki')) setView('run', RUNS[0].id);
  else if (sc.scene === 'przebieg') setView('run', 'r-42');
  else if (sc.scene === 'wyniki') setView('run', 'r-41');
  else {
    setView('plany', null, sc.scene === 'nowy-plan' ? 'nowy-plan' : null);
    if (sc.scene === 'nowy-plan') planWindow(null);
  }
})();
