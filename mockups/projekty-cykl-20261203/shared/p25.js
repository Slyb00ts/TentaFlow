// ===== File: p25.js - P25 Agenci projektu: agents as members of NextApp with function, model and place of execution, permissions, limits, history of actions with human decisions, on/off =====
// The five agents come from PJ_DATA.agents. An external model is refused for an agent that works in a confidential procedure or on
// screenshots of client data (the AI gateway enforces it; here the option is dimmed with the reason). Final decisions (VEX, weight,
// exception, release, merge) always belong to a person: F-1042's VEX proposal of the security agent waits for Joanna Mazur.
// Scenes: domyslna | dodaj | historia.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();

  PJ.setMe('ak');

  var bar = doc.querySelector('[data-p25="toolbar"]'), body = doc.querySelector('[data-p25="body"]');
  function toast(t, o) { return PJ.toast(t, o); }

  // =============================================================================
  // Models and places of execution (mesh nodes of PJ_DATA) and the agents' project settings
  // =============================================================================
  var MODELS = [
    { id: 'qwen3-coder', label: 'qwen3-coder', node: 'atlas', local: true, note: 'kod i tekst' },
    { id: 'qwen3-vl', label: 'qwen3-vl', node: 'atlas', local: true, note: 'obraz i tekst (zrzuty ekranu)' },
    { id: 'gpt-oss-120b', label: 'gpt-oss-120b', node: 'mac-studio', local: true, note: 'długi kontekst, review' },
    { id: 'claude-sonnet', label: 'claude-sonnet', node: null, local: false, note: 'Anthropic API, dopuszczony przez administratora organizacji' }
  ];
  var modelById = {};
  MODELS.forEach(function (m) { modelById[m.id] = m; });
  function nodeLabel(id) { var n = D.meshNodes.filter(function (x) { return x.id === id; })[0]; return n ? n.label + (n.gpu ? ' (' + n.gpu.replace('NVIDIA ', '') + ')' : '') : id; }
  function placeHtml(m) { return m.local ? PJ.st('agent', 'lokalny · ' + m.node) : PJ.st('warn', 'zewnętrzny'); }

  // steps: [procedure id, step id] the agent executes; lock: why an external model is refused (null = allowed with a warning)
  var CFG = {
    'ag-test': { since: '2026-09-14', by: 'ew', on: true, steps: [['obsluga-bledu', 'testy']], extra: ['Testy agentowe: plan „Widok szafy: filtry i nakładki”'], lock: 'Agent testuje GUI na zrzutach środowiska test-2.5.0-rc2, które zawierają dane z kopii produkcji klientów. Dozwolone tylko modele lokalne.',
      limits: { tokens: 2000, used: 1240, runs: 2, minutes: 45, perHour: 400 }, gpu: '1 h 40 min' },
    'ag-sec': { since: '2026-06-02', by: 'jm', on: true, steps: [['podatnosc', 'ocena']], extra: ['Triage znalezisk ze skanów (trivy, osv-scanner, gitleaks)', 'Propozycje VEX z dowodem z repozytorium'], lock: 'Agent wykonuje krok „Ocena” procedury „Podatność (PSIRT, CRA)”, która jest poufna. Brama AI odrzuci model zewnętrzny, a publikacja procedury z takim krokiem jest blokowana.',
      limits: { tokens: 3000, used: 860, runs: 1, minutes: 30, perHour: 120 }, gpu: '52 min' },
    'ag-review': { since: '2026-07-20', by: 'ak', on: true, steps: [['rozwoj-funkcji', 'code-review'], ['obsluga-bledu', 'code-review']], extra: ['Pierwszy przegląd MR; scala zawsze człowiek'], lock: null,
      limits: { tokens: 4000, used: 2310, runs: 3, minutes: 20, perHour: 200 }, gpu: '2 h 05 min' },
    'ag-dev': { since: '2026-10-05', by: 'ak', on: true, steps: [['obsluga-bledu', 'poprawka']], extra: ['Tylko błędy z etykietą „agent” i wagą mało istotny lub istotny'], lock: null,
      limits: { tokens: 3000, used: 410, runs: 1, minutes: 60, perHour: 150 }, gpu: '35 min' },
    'ag-explore': { since: '2026-11-02', by: 'ew', on: true, steps: [['obsluga-bledu', 'do-weryfikacji']], extra: ['Testy agentowe w GUI (P23): 4 plany'], lock: 'Agent klika po środowisku testowym i zapisuje zrzuty oraz nagrania z danymi z kopii produkcji klientów. Dozwolone tylko modele lokalne.',
      limits: { tokens: 6000, used: 3720, runs: 1, minutes: 60, perHour: 300 }, gpu: '3 h 10 min' },
    'ag-doc': { since: '2026-11-18', by: 'tl', on: true, steps: [['wydanie', 'changelog']], extra: ['Dokumentacja (P21): szkice dokumentów z danych projektu; zatwierdza człowiek'], lock: 'Dokumentacja techniczna CRA i ocena ryzyka są poufne: agent pisze je tylko na modelu lokalnym.',
      limits: { tokens: 4000, used: 1530, runs: 1, minutes: 30, perHour: 120 }, gpu: '1 h 12 min' }
  };
  // agents that are members of the project of the panel (PJ_DATA.projectAgents) and their actions there
  var PID = PJ.project().id, PA = D.projectAgents[PID] || D.projectAgents.nextapp;
  var AGENTS = D.agents.filter(function (a) { return PA.agents.indexOf(a.id) >= 0; }).map(function (a) { var c = CFG[a.id]; return { id: a.id, name: a.name, fn: a.fn, model: a.model, on: c.on, cfg: c }; });
  var removed = [];

  // permissions: area -> [level per agent]; '-' = no access. Locked rows are rules of the organisation.
  var AREAS = [
    ['Dane', { 'ag-test': 'odczyt', 'ag-sec': 'odczyt', 'ag-review': 'odczyt', 'ag-dev': 'odczyt', 'ag-explore': 'odczyt', 'ag-doc': 'odczyt' }, 'poufne elementy tylko z modelem lokalnym'],
    ['Zadania', { 'ag-test': 'komentarz, zgłoszenie', 'ag-sec': 'komentarz', 'ag-review': 'komentarz', 'ag-dev': 'edycja swoich', 'ag-explore': 'zgłoszenie do weryfikacji', 'ag-doc': 'komentarz' }, ''],
    ['Repozytoria', { 'ag-test': 'odczyt', 'ag-sec': 'odczyt', 'ag-review': 'komentarz w MR', 'ag-dev': 'gałęzie agent/*, MR', 'ag-explore': '-', 'ag-doc': 'odczyt' }, 'scalanie zawsze człowiek'],
    ['Testy', { 'ag-test': 'uruchamianie przebiegów', 'ag-sec': '-', 'ag-review': '-', 'ag-dev': 'odczyt', 'ag-explore': 'uruchamianie przebiegów', 'ag-doc': '-' }, ''],
    ['Bezpieczeństwo', { 'ag-test': '-', 'ag-sec': 'propozycje VEX i triage', 'ag-review': 'odczyt', 'ag-dev': '-', 'ag-explore': '-', 'ag-doc': '-' }, 'decyzja VEX: Security / PSO']
  ];
  var LEVELS = ['-', 'odczyt', 'komentarz', 'komentarz, zgłoszenie', 'zgłoszenie do weryfikacji', 'edycja swoich', 'gałęzie agent/*, MR', 'uruchamianie przebiegów', 'propozycje VEX i triage', 'komentarz w MR'];
  var NEVER = ['decyzja VEX i wyjątki od polityki', 'waga błędu i priorytet zgłoszenia klienta', 'scalenie MR / PR', 'zatwierdzenie wydania i bramek', 'wysyłka do klienta i do ENISA'];

  // =============================================================================
  // History of actions with human decisions (newest first)
  // =============================================================================
  var V1 = D.entity('verify:v-1'), V2 = D.entity('verify:v-2'), F42 = D.finding('F-1042'), F36 = D.finding('F-1036');
  var HISTORY = [
    { id: 'h1', at: '2026-12-03T10:12', agent: 'ag-explore', what: 'Przebieg #42 testu agentowego „Import OPC i raporty (operator)”', ref: null, link: 'p23-testy.html?scene=przebieg', res: ['info busy', 'w toku'], dec: null },
    { id: 'h2', at: V1.at, agent: 'ag-explore', what: 'Zgłosił do weryfikacji: ' + D.task(V1.task).title + ' (' + V1.occurrences + ' wystąpienia)', ref: 'task:' + V1.task, link: 'p09-testy.html?scene=weryfikacja', res: ['warn', 'nowy błąd'], dec: { state: 'czeka', who: 'ew', what: 'weryfikacja testerki' } },
    { id: 'h3', at: V2.at, agent: 'ag-test', what: 'Zgłosił do weryfikacji: ' + V2.title, ref: 'task:' + V2.similar, link: 'p09-testy.html?scene=weryfikacja', res: ['warn', 'podejrzenie błędu'], dec: { state: 'czeka', who: 'ew', what: 'weryfikacja testerki' } },
    { id: 'h4', at: '2026-12-02T11:05', agent: 'ag-sec', what: 'Propozycja VEX ' + F42.key + ': ' + F42.vex.status + ' - ' + F42.vex.justification, ref: 'finding:' + F42.key, res: ['agent', 'propozycja z dowodem'], dec: { state: 'czeka', who: F42.vex.decider, what: 'decyzja Security / PSO', blocks: 'bramka bezpieczeństwa ' + F42.blocksGate + ' czeka' },
      evidence: ['Wywołania xmlReadMemory i xmlParseChunk: 0 wyników w repozytorium nextapp (main @ a3f9c1e)', 'libxml2 trafia do obrazu bazowego jako zależność pakietu tzdata; aplikacja .NET nie ładuje biblioteki (ldd, /proc/maps w test-2.5.0-rc2)', 'Ścieżka parsowania XML w aplikacji idzie przez System.Xml (zarządzany kod)'] },
    { id: 'h5', at: '2026-12-02T09:40', agent: 'ag-sec', what: 'Propozycja VEX ' + F36.key + ': ' + F36.vex.status + ' - ' + F36.vex.justification, ref: 'finding:' + F36.key, res: ['agent', 'propozycja z dowodem'], dec: { state: 'czeka', who: F36.vex.decider, what: 'decyzja Security / PSO' },
      evidence: ['JsonSerializerSettings.MaxDepth = 32 ustawione globalnie (Startup.cs, linia 88)', 'Test jednostkowy DeserializeDeepNesting_Throws w repozytorium'] },
    { id: 'h6', at: '2026-12-01T16:20', agent: 'ag-dev', what: 'MR !482: pauza zegara SLA w statusie „Czeka na informacje” (NA-224)', ref: 'mr:mr-482', res: ['ok', 'pipeline zielony'], dec: { state: 'czeka', who: 'mn', what: 'review i scalenie' } },
    { id: 'h7', at: '2026-12-01T14:05', agent: 'ag-review', what: 'Pierwszy przegląd MR !481 (backport NA-231 do 2.4): 2 uwagi', ref: 'mr:mr-481', res: ['ok', '2 uwagi'], dec: { state: 'zmienione', who: 'pz', what: 'przyjął 1 uwagę (rozmiar paczki jako stała), odrzucił 1 (zbędny log)' } },
    { id: 'h8', at: '2026-11-30T18:10', agent: 'ag-review', what: 'Przegląd MR !479 (NA-228): brak testu dla kVA przy zasilaniu trójfazowym', ref: 'mr:mr-479', res: ['ok', '1 uwaga'], dec: { state: 'przyjete', who: 'mn', what: 'dodał test e2e-tablica' } },
    { id: 'h9', at: '2026-11-28T15:30', agent: 'ag-dev', what: 'Poprawka NA-215 (literówka w oknie Procedury zmiany): MR !475', ref: 'task:NA-215', res: ['ok', 'pipeline zielony'], dec: { state: 'odrzucone', who: 'mn', what: 'poprawka w złym pliku zasobów; zrobi człowiek' } },
    { id: 'h10', at: '2026-11-28T08:15', agent: 'ag-sec', what: 'Triage F-1040 (Permissions-Policy, ZAP): Medium, termin wg polityki 15.01.2027', ref: 'finding:F-1040', res: ['ok', 'propozycja wagi'], dec: { state: 'przyjete', who: 'jm', what: 'zatwierdziła wagę i termin' } },
    { id: 'h11', at: '2026-11-27T07:20', agent: 'ag-explore', what: 'Zgłosił: eksport raportu niedostępny dla roli audytor', ref: null, res: ['warn', 'podejrzenie błędu'], dec: { state: 'odrzucone', who: 'ew', what: 'zachowanie zamierzone: audytor bez eksportu (NA-225)' } },
    { id: 'h12', at: '2026-11-26T13:45', agent: 'ag-test', what: 'Retest NA-222 w rundzie 2.5.0-rc.1', ref: 'task:NA-222', res: ['bad', 'niezdany'], dec: { state: 'przyjete', who: 'kd', what: 'zwróciła zadanie do poprawki' } }
  ];
  // another project shows what the agents did there (PJ_DATA.projectAgents[...].history)
  if (PID !== 'nextapp') HISTORY = (PA.history || []).map(function (h) { var x = {}; for (var k in h) x[k] = h[k]; return x; });
  var DEC = { czeka: ['warn', 'czeka'], przyjete: ['ok', 'przyjęte'], odrzucone: ['bad', 'odrzucone'], zmienione: ['info', 'przyjęte ze zmianą'] };
  function pendingOf(id) { return HISTORY.filter(function (h) { return h.agent === id && h.dec && h.dec.state === 'czeka'; }); }
  function lastOf(id) { return HISTORY.filter(function (h) { return h.agent === id; })[0]; }

  // =============================================================================
  // Toolbar and views
  // =============================================================================
  var view = sc.scene === 'historia' ? 'historia' : 'agenci', tables = {}, hosts = {}, histFilter = {};
  function toolbar() {
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok"><button type="button" data-p25-view="agenci"' + (view === 'agenci' ? ' class="active"' : '') + '>' + icon('bot') + 'Agenci <span class="pj-panel-count">' + AGENTS.length + '</span></button><button type="button" data-p25-view="historia"' + (view === 'historia' ? ' class="active"' : '') + '>' + icon('history') + 'Historia działań <span class="pj-panel-count" data-p25="pending">' + HISTORY.filter(function (h) { return h.dec && h.dec.state === 'czeka'; }).length + '</span></button></div>' +
      (view === 'historia' ? '<div class="pj-fchips" data-p25="chips"></div>' : '<span class="pj-toolbar-meta">decyzje końcowe zawsze podejmuje człowiek</span>') +
      (view === 'agenci' ? '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p25-search placeholder="Szukaj agenta" aria-label="Szukaj agenta" autocomplete="off" spellcheck="false"></label>' : '') +
      '<span class="pj-toolbar-spacer"></span><button class="btn btn-primary" type="button" data-p25-add>' + icon('plus') + '<span class="pj-btn-text">Dodaj agenta</span></button>';
    if (view === 'historia') {
      var chips = PJ.filterChips(bar.querySelector('[data-p25="chips"]'), { name: 'p25-historia', defs: [
        { key: 'agent', label: 'Agent', icon: 'bot', pinned: true, options: AGENTS.map(function (a) { return { v: a.id, label: a.name, count: HISTORY.filter(function (h) { return h.agent === a.id; }).length }; }) },
        { key: 'dec', label: 'Decyzja', icon: 'check-square', pinned: true, options: Object.keys(DEC).map(function (k) { return { v: k, label: DEC[k][1], count: HISTORY.filter(function (h) { return h.dec && h.dec.state === k; }).length }; }) }
      ], onChange: function (v) { histFilter = v; applyHist(); } });
      histFilter = chips.values();
    }
  }
  function setView(v, sceneName) {
    view = v;
    var scene = sceneName || (v === 'historia' ? 'historia' : 'domyslna');
    try { history.replaceState(null, '', location.pathname.split('/').pop() + '?scene=' + scene); } catch (e) { /* file:// */ }
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === scene); });
    toolbar();
    Object.keys(hosts).forEach(function (k) { hosts[k].hidden = k !== v; });
    if (!hosts[v]) { hosts[v] = doc.createElement('div'); hosts[v].className = 'p25-view'; body.appendChild(hosts[v]); if (v === 'agenci') buildAgents(); else buildHistory(); }
    if (tables[v]) { tables[v].fit(); if (v === 'historia') applyHist(); }
    PJ.ctx(null);
  }
  bar.addEventListener('input', function (e) { if (e.target.hasAttribute('data-p25-search') && tables[view]) tables[view].setSearch(e.target.value); });

  // =============================================================================
  // Agents table
  // =============================================================================
  function modelCell(a) { var m = modelById[a.model]; return '<span class="cell-2"><span class="cell-title"><span class="pj-model">' + esc(m.label) + '</span></span><span class="cell-sub">' + (m.local ? 'lokalny · ' + esc(nodeLabel(m.node)) : 'zewnętrzny · Anthropic API') + '</span></span>'; }
  function pendingHtml() {
    var list = HISTORY.filter(function (h) { return h.dec && h.dec.state === 'czeka'; });
    return '<div class="pj-panel-head">' + icon('hourglass') + '<span class="pj-panel-title">Czeka na decyzję ludzi</span><span class="pj-panel-count">' + list.length + '</span><button class="pj-link p25-small" type="button" data-p25-view="historia">Historia działań</button></div><div class="p25-pend-list">' + list.map(function (h) {
      return '<button class="pj-row" type="button" data-p25-hist="' + h.id + '">' + PJ.avatar(h.agent, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(h.what) + '</span><span class="cell-sub">' + esc(D.person(h.agent).name) + ' · ' + F.timeOrDt(h.at) + (h.dec.blocks ? ' · <span class="p25-block">' + icon('alert', 'icon-sm') + esc(h.dec.blocks) + '</span>' : '') + '</span></span><span class="pj-row-meta">' + PJ.who(h.dec.who, { size: 'sm', short: true }) + '<span>' + esc(h.dec.what) + '</span></span></button>';
    }).join('') + '</div>';
  }
  // the count in the view switch follows adding, removing and restoring an agent
  function sizeAgents() { var cnt = bar.querySelector('[data-p25-view="agenci"] .pj-panel-count'); if (cnt) cnt.textContent = AGENTS.length; var t = hosts.agenci && hosts.agenci.querySelector('.p25-agents-t'); if (t) t.style.setProperty('--n', AGENTS.length); var pp = hosts.agenci && hosts.agenci.querySelector('[data-p25="pend"]'); if (pp) pp.innerHTML = pendingHtml(); }
  function buildAgents() {
    hosts.agenci.innerHTML = '<div class="p25-agents-t"></div><section class="pj-panel p25-pend" data-p25="pend"></section>';
    tables.agenci = PJ.table(hosts.agenci.querySelector('.p25-agents-t'), {
      name: 'p25-agenci', label: 'Agenci projektu', rows: AGENTS, rowHeight: 56,
      columns: [
        { key: 'name', label: 'Agent', flex: 190, ideal: 220, grow: 2, priority: 1, sort: function (a) { return a.name; }, render: function (a) { return avatarOf(a.id) + '<span class="cell-2"><span class="cell-title">' + esc(a.name) + '</span><span class="cell-sub">funkcja: ' + esc(a.fn) + '</span></span>'; } },
        { key: 'model', label: 'Model i miejsce', width: 190, priority: 1, sort: function (a) { return a.model; }, render: modelCell },
        { key: 'steps', label: 'Kroki procedur', flex: 160, ideal: 200, grow: 2, priority: 3, sort: function (a) { return a.cfg.steps.length; }, render: function (a) { var s = a.cfg.steps[0], p = D.proc(s[0]); return '<span class="cell-2"><span class="cell-title p25-small">' + esc(PJ.stepLabel(s[0], s[1])) + (p.mandatory ? ' ' + icon('lock', 'icon-sm') : '') + '</span><span class="cell-sub">' + esc(p.name) + (a.cfg.extra.length ? ' · +' + a.cfg.extra.length + ' zadania stałe' : '') + '</span></span>'; } },
        { key: 'last', label: 'Ostatnie działanie', flex: 160, ideal: 220, grow: 2, priority: 4, sort: function (a) { var l = lastOf(a.id); return l ? l.at : ''; }, render: function (a) { var l = lastOf(a.id); return l ? '<span class="cell-2"><span class="cell-title p25-small">' + esc(l.what) + '</span><span class="cell-sub">' + F.timeOrDt(l.at) + '</span></span>' : '<span class="pj-muted">-</span>'; } },
        { key: 'wait', label: 'Czeka na ludzi', width: 120, priority: 2, sort: function (a) { return pendingOf(a.id).length; }, render: function (a) { var p = pendingOf(a.id); return p.length ? '<button class="pj-link p25-wait" type="button" data-p25-pending="' + a.id + '">' + p.length + ' ' + PJ.plural(p.length, 'decyzja', 'decyzje', 'decyzji') + '</button>' : '<span class="pj-muted p25-small">brak</span>'; } },
        { key: 'on', label: 'Stan', title: 'Włączony / wyłączony', width: 72, priority: 1, align: 'center', sort: function (a) { return a.on ? 0 : 1; }, render: function (a) { return '<button class="toggle' + (a.on ? ' on' : '') + '" type="button" role="switch" aria-checked="' + a.on + '" data-p25-toggle="' + a.id + '" aria-label="' + (a.on ? 'Wyłącz ' : 'Włącz ') + esc(a.name) + '"></button>'; } },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (a) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p25-agent" data-ref="' + a.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      rowClass: function (a) { return a.on ? '' : 'is-muted'; },
      search: function (a) { return a.name + ' ' + a.fn + ' ' + a.model; },
      onOpen: function (a) { agentCtx(a.id); },
      foot: function (v, all) {
        var on = all.filter(function (a) { return a.on; }).length, ext = all.filter(function (a) { return !modelById[a.model].local; }).length, wait = HISTORY.filter(function (h) { return h.dec && h.dec.state === 'czeka'; }).length;
        return '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'agent', 'agenci', 'agentów') + '</span><span class="pj-sep-dot"></span><span>' + on + ' ' + PJ.plural(on, 'włączony', 'włączone', 'włączonych') + '</span><span class="pj-sep-dot"></span><span>' + (ext ? ext + ' na modelu zewnętrznym' : 'wszystkie na modelach lokalnych') + '</span><span class="pj-sep-dot"></span><span>' + wait + ' decyzji czeka na ludzi</span><span class="pj-spacer"></span>' +
          (removed.length ? '<button class="pj-link p25-small" type="button" data-p25-restore="' + removed[removed.length - 1].a.id + '">' + icon('restore', 'icon-sm') + ' Przywróć: ' + esc(removed[removed.length - 1].a.name) + '</button>' : '');
      }
    });
    sizeAgents();
  }
  function avatarOf(id) { return D.person(id) ? PJ.avatar(id) : '<span class="pj-av is-agent" aria-hidden="true">' + icon('bot') + '</span>'; }
  function refreshAgent(id) { if (tables.agenci) { tables.agenci.update(id); tables.agenci.refresh(); } if (shown === id) agentCtx(id, { open: false }); }

  // =============================================================================
  // Agent in the context panel: Profil / Uprawnienia / Limity / Historia
  // =============================================================================
  var shown = null;
  PJ.on('ctx', function (v) { if (!v || !v.p25) shown = null; });
  function byId(id) { return AGENTS.filter(function (a) { return a.id === id; })[0]; }
  function agentCtx(id, o) {
    var a = byId(id), c = a.cfg, m = modelById[a.model];
    shown = id;
    PJ.ctx({ p25: true, type: 'Agent projektu · ' + a.fn, icon: 'bot', title: a.name, sub: '<span class="pj-model">' + esc(m.label) + '</span>' + placeHtml(m) + (a.on ? PJ.st('ok', 'włączony') : PJ.st('muted', 'wyłączony')), menu: function () { return agentMenu(id); },
      tabs: [
        { id: 'profil', label: 'Profil', render: function () {
          return '<div class="pj-box is-agent"><div class="pj-box-title">' + icon('cpu') + 'Model: ' + esc(m.label) + '<span class="pj-spacer"></span><button class="btn btn-sm" type="button" data-menu="p25-model" data-ref="' + id + '" aria-haspopup="menu">Zmień model' + icon('chevron-d') + '</button></div><div class="pj-box-text">' + (m.local ? 'Wykonanie lokalne na węźle ' + esc(nodeLabel(m.node)) + ' (mesh). Dane projektu nie opuszczają organizacji.' : 'Model zewnętrzny (Anthropic API). Brama AI odrzuca jego użycie w zadaniach i sprawach poufnych; tam krok wraca do człowieka.') + '</div></div>' +
            '<dl class="pj-props"><dt>Funkcja</dt><dd>' + esc(a.fn) + '</dd><dt>W projekcie od</dt><dd>' + F.date(c.since) + ' · dodał(a) ' + PJ.who(c.by, { size: 'sm' }) + '</dd><dt>Decyzje</dt><dd>proponuje; decyduje człowiek</dd></dl>' +
            '<section><div class="pj-sec-title">' + icon('workflow') + 'Kroki procedur</div>' + c.steps.map(function (s) { var p = D.proc(s[0]); return '<button class="pj-row" type="button" data-proc-open="' + s[0] + ':' + s[1] + '"><span class="cell-ico">' + icon('workflow') + '</span><span class="cell-2"><span class="cell-title">' + esc(PJ.stepLabel(s[0], s[1])) + '</span><span class="cell-sub">' + esc(p.name) + ' ' + esc(p.version) + (p.mandatory ? ' · obowiązkowa, poufna' : '') + '</span></span>' + (p.mandatory ? '<span class="pj-row-meta">' + icon('lock', 'icon-sm') + '</span>' : '') + '</button>'; }).join('') +
            c.extra.map(function (x) { return '<div class="pj-row is-static"><span class="cell-ico">' + icon('zap') + '</span><span class="cell-2"><span class="cell-title">' + esc(x) + '</span></span></div>'; }).join('') + '</section>' +
            '<div class="pj-actions"><button class="btn btn-sm' + (a.on ? '' : ' btn-primary') + '" type="button" data-p25-toggle="' + id + '">' + icon(a.on ? 'pause' : 'play') + (a.on ? 'Wyłącz agenta' : 'Włącz agenta') + '</button></div>';
        } },
        { id: 'uprawnienia', label: 'Uprawnienia', render: function () {
          return '<table class="pj-matrix p25-perm"><thead><tr><th>Obszar</th><th>Poziom</th></tr></thead><tbody>' + AREAS.map(function (ar, i) { var lv = ar[1][id] || '-'; return '<tr><td>' + esc(ar[0]) + (ar[2] ? '<div class="pj-muted p25-small">' + esc(ar[2]) + '</div>' : '') + '</td><td><button class="p25-level' + (lv === '-' ? ' is-none' : '') + '" type="button" data-p25-level="' + i + '" data-id="' + id + '">' + esc(lv === '-' ? 'brak' : lv) + icon('chevron-d', 'icon-sm') + '</button></td></tr>'; }).join('') + '</tbody></table>' +
            '<section><div class="pj-sec-title">' + icon('lock') + 'Nigdy agent (zasada organizacji)</div><ul class="p25-never">' + NEVER.map(function (n) { return '<li>' + icon('x-circle', 'icon-sm') + esc(n) + '</li>'; }).join('') + '</ul></section>';
        } },
        { id: 'limity', label: 'Limity', render: function () {
          var L = c.limits;
          return '<div class="p25-lim"><div class="p25-lim-h"><span>Tokeny dziś</span><b>' + F.int(L.used) + ' tys. z ' + F.int(L.tokens) + ' tys.</b></div><div class="pj-progress' + (L.used / L.tokens > .8 ? ' is-warn' : '') + '"><i style="--p:' + (L.used / L.tokens).toFixed(3) + '"></i></div></div>' +
            '<dl class="pj-props"><dt>Równolegle</dt><dd>' + L.runs + ' ' + PJ.plural(L.runs, 'przebieg', 'przebiegi', 'przebiegów') + '</dd><dt>Czas przebiegu</dt><dd>do ' + L.minutes + ' min, potem stop z raportem</dd><dt>Akcje na godzinę</dt><dd>do ' + L.perHour + '</dd><dt>Koszt</dt><dd>' + (m.local ? '0 zł (model lokalny) · GPU dziś: ' + esc(c.gpu) : 'według cennika Anthropic, limit 50 zł dziennie') + '</dd></dl>' +
            '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p25-limits="' + id + '">' + icon('sliders') + 'Zmień limity</button></div>';
        } },
        { id: 'historia', label: 'Historia', n: HISTORY.filter(function (h) { return h.agent === id; }).length, render: function () { return HISTORY.filter(function (h) { return h.agent === id; }).map(histRow).join(''); } }
      ] }, o);
  }
  function histRow(h) { return '<button class="pj-row" type="button" data-p25-hist="' + h.id + '"><span class="cell-2"><span class="cell-title">' + esc(h.what) + '</span><span class="cell-sub">' + F.timeOrDt(h.at) + (h.dec ? ' · ' + esc(D.person(h.dec.who).name) : '') + '</span></span><span class="pj-row-meta">' + (h.dec ? PJ.st(DEC[h.dec.state][0], DEC[h.dec.state][1]) : PJ.st(h.res[0], h.res[1])) + '</span></button>'; }
  function agentMenu(id) {
    var a = byId(id);
    return [{ label: 'Szczegóły', icon: 'panel-right', run: function () { agentCtx(id); } }, { label: 'Zmień model', icon: 'cpu', items: modelItems(id) }, { label: 'Zmień limity…', icon: 'sliders', run: function () { limitsWindow(id); } },
      { label: 'Historia działań', icon: 'history', run: function () { setView('historia'); histFilter = { agent: id }; var all = PJ.ui.get('filters', {}); all['p25-historia'] = { agent: id }; PJ.ui.set('filters', all); toolbar(); applyHist(); } },
      { sep: true }, { label: a.on ? 'Wyłącz' : 'Włącz', icon: a.on ? 'pause' : 'play', run: function () { toggleAgent(id); } },
      { label: 'Usuń z projektu…', icon: 'trash', danger: true, run: function () { removeWindow(id); } }];
  }
  PJ.registerMenu('p25-agent', function (anchor, id) { return agentMenu(id); });

  // ----- model choice: external refused for confidential procedures and client screenshots -----
  function modelItems(id) {
    var a = byId(id);
    return [{ header: 'Model ' + a.name }].concat(MODELS.map(function (m) {
      return { label: m.label, end: m.local ? 'lokalny · ' + m.node : 'zewnętrzny', icon: m.local ? 'cpu' : 'cloud', checked: a.model === m.id, disabled: !m.local && a.cfg.lock ? a.cfg.lock : undefined, run: function () { setModel(id, m.id); } };
    })).concat([{ sep: true }, { note: 'Modele zewnętrzne dopuszcza administrator organizacji; w procedurach poufnych zawsze model lokalny.' }]);
  }
  PJ.registerMenu('p25-model', function (anchor, id) { return modelItems(id); });
  function setModel(id, mid) {
    var a = byId(id), before = a.model, m = modelById[mid];
    if (before === mid) return;
    function apply() { a.model = mid; refreshAgent(id); toast(a.name + ': model ' + m.label + (m.local ? ' (lokalny, ' + m.node + ')' : ' (zewnętrzny)'), { undo: function () { a.model = before; refreshAgent(id); } }); }
    if (m.local) { apply(); return; }
    var conf = D.tasks.filter(function (t) { return t.conf; }).map(function (t) { return t.key; }).concat(D.mrs.filter(function (x) { return x.conf; }).map(function (x) { return 'MR ' + x.num; }));
    var w = PJ.window({ title: 'Model zewnętrzny dla: ' + a.name, icon: 'cloud', size: 'sm',
      body: '<p>Treść zadań, fragmenty kodu i komentarze trafią do Anthropic API. Brama AI odrzuci wywołanie w zadaniach i sprawach poufnych (teraz: ' + esc(conf.join(', ')) + '); tam krok agenta wróci do człowieka.</p><div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Dane poufne nie wyjdą</div><div class="pj-box-text">Elementy danych oznaczone jako poufne są niewidoczne dla agenta na modelu zewnętrznym.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Zostań przy lokalnym</button><button class="btn btn-primary" type="button" data-ok>' + icon('cloud') + 'Przełącz na zewnętrzny</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () { w.close(); apply(); }); } });
  }

  // ----- on / off -----
  var OFF_EFFECT = {
    'ag-test': 'Retesty w kroku „Testy” trafiają do Ewy Wiśniewskiej; plan „Widok szafy” nie uruchomi się jutro o 06:00.',
    'ag-sec': 'Propozycje VEX F-1042 i F-1036 zostają do decyzji Joanny Mazur. Nowe znaleziska ze skanów ocenia człowiek.',
    'ag-review': 'Pierwszy przegląd MR wykonują recenzenci; MR !481 i !482 bez zmian.',
    'ag-dev': 'NA-224 (MR !482 u Marka Nowaka) zostaje. Nowe błędy z etykietą „agent” trafiają do PM.',
    'ag-explore': 'Przebieg #42 dokończy bieżący krok i zatrzyma się z raportem; 4 plany testów agentowych czekają.'
  };
  function toggleAgent(id) {
    var a = byId(id);
    a.on = !a.on;
    refreshAgent(id);
    toast(a.on ? 'Włączono: ' + a.name + '. Przejmie nowe kroki swoich procedur' : 'Wyłączono: ' + a.name + '. ' + (OFF_EFFECT[id] || 'Kroki wracają do ludzi.'), { undo: function () { a.on = !a.on; refreshAgent(id); }, duration: 9000 });
  }

  // ----- remove from the project (reversible: history stays as evidence) -----
  function removeWindow(id) {
    var a = byId(id), pend = pendingOf(id).length;
    var w = PJ.window({ title: 'Usuń z projektu: ' + a.name, icon: 'trash', size: 'sm',
      body: '<div class="p25-del"><div><b>Co się stanie</b><ul><li>Kroki procedur agenta wrócą do ludzi (' + esc(a.cfg.steps.map(function (s) { return PJ.stepLabel(s[0], s[1]); }).join(', ')) + ').</li><li>Uprawnienia i limity agenta w NextApp przestaną działać.</li>' + (pend ? '<li>' + pend + ' ' + PJ.plural(pend, 'propozycja czeka', 'propozycje czekają', 'propozycji czeka') + ' na decyzję ludzi i zostaje.</li>' : '') + '</ul></div><div><b>Co zostaje</b><ul><li>Historia działań i dowody (wymagane w procedurach i dla CRA).</li><li>Agent w katalogu organizacji i w innych projektach.</li></ul></div><div class="pj-muted p25-small">Można przywrócić z tymi samymi ustawieniami.</div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-ok>' + icon('trash') + 'Usuń z projektu</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () {
        var at = AGENTS.indexOf(a);
        AGENTS.splice(at, 1); removed.push({ a: a, at: at }); w.close();
        tables.agenci.setRows(AGENTS.slice()); sizeAgents(); PJ.ctx(null);
        toast('Usunięto z projektu: ' + a.name + '. Historia działań zostaje', { undo: function () { restore(a.id); } });
      }); } });
  }
  function restore(id) {
    var r = removed.filter(function (x) { return x.a.id === id; })[0];
    if (!r) return;
    removed.splice(removed.indexOf(r), 1);
    AGENTS.splice(Math.min(r.at, AGENTS.length), 0, r.a);
    tables.agenci.setRows(AGENTS.slice()); sizeAgents();
    toast('Przywrócono: ' + r.a.name + ' z poprzednimi ustawieniami');
  }

  // ----- limits -----
  function limitsWindow(id) {
    var a = byId(id), L = a.cfg.limits;
    var w = PJ.window({ title: 'Limity: ' + a.name, icon: 'sliders', size: 'sm',
      body: '<div class="pj-form"><label>Tokeny dziennie</label><input class="input" name="tokens" type="number" value="' + L.tokens + '"><span class="pj-form-hint">w tysiącach; po przekroczeniu agent kończy krok i oddaje go człowiekowi</span><label>Równoległe przebiegi</label><input class="input" name="runs" type="number" min="1" max="8" value="' + L.runs + '"><label>Czas przebiegu</label><input class="input" name="minutes" type="number" value="' + L.minutes + '"><span class="pj-form-hint">minuty</span><label>Akcje na godzinę</label><input class="input" name="perHour" type="number" value="' + L.perHour + '"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>Zapisz</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () {
        var before = JSON.parse(JSON.stringify(L));
        ['tokens', 'runs', 'minutes', 'perHour'].forEach(function (k) { var v = +bd.querySelector('[name="' + k + '"]').value; if (v > 0) L[k] = v; });
        w.close(); refreshAgent(id); if (shown === id) PJ.ctxTab('limity');
        toast('Zapisano limity: ' + a.name, { undo: function () { a.cfg.limits = before; refreshAgent(id); } });
      }); } });
  }

  // =============================================================================
  // History table
  // =============================================================================
  function buildHistory() {
    tables.historia = PJ.table(hosts.historia, {
      name: 'p25-historia', label: 'Historia działań agentów', rows: HISTORY, rowHeight: 52,
      columns: [
        { key: 'at', label: 'Kiedy', width: 96, priority: 1, sort: function (h) { return h.at; }, render: function (h) { return '<span class="p25-small">' + F.timeOrDt(h.at) + '</span>'; } },
        { key: 'agent', label: 'Agent', width: 170, priority: 2, sort: function (h) { return h.agent; }, render: function (h) { return PJ.who(h.agent, { size: 'sm', noModel: true }); } },
        { key: 'what', label: 'Działanie', flex: 240, ideal: 380, grow: 3, priority: 1, sort: function (h) { return h.what; }, render: function (h) { var info = h.ref ? PJ.entityInfo(h.ref) : null; return '<span class="cell-2"><span class="cell-title">' + esc(h.what) + '</span><span class="cell-sub">' + PJ.st(h.res[0], h.res[1]) + (info ? ' <button class="pj-key" type="button" data-open-tab="' + h.ref + '">' + esc(info.key || info.title) + '</button>' : '') + '</span></span>'; } },
        { key: 'dec', label: 'Decyzja człowieka', flex: 200, ideal: 280, grow: 2, priority: 1, sort: function (h) { return h.dec ? (h.dec.state === 'czeka' ? 0 : 1) : 2; }, render: function (h) { return h.dec ? '<span class="p25-dec">' + PJ.avatar(h.dec.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + PJ.st(DEC[h.dec.state][0], DEC[h.dec.state][1]) + (h.dec.blocks ? ' <span class="p25-block">' + icon('alert', 'icon-sm') + esc(h.dec.blocks) + '</span>' : '') + '</span><span class="cell-sub">' + esc(D.person(h.dec.who).first + ': ' + h.dec.what) + '</span></span></span>' : '<span class="pj-muted p25-small">bez decyzji (w toku)</span>'; } },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (h) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p25-hist" data-ref="' + h.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      rowClass: function (h) { return h.dec && h.dec.state === 'czeka' && h.dec.blocks ? 'p25-row-block' : ''; },
      search: function (h) { return h.what + ' ' + D.person(h.agent).name + ' ' + (h.dec ? D.person(h.dec.who).name + ' ' + h.dec.what : ''); },
      onOpen: function (h) { histCtx(h.id); },
      foot: function (v, all) { var c = {}; all.forEach(function (h) { if (h.dec) c[h.dec.state] = (c[h.dec.state] || 0) + 1; }); return '<span>Pokazano <b>' + v.length + '</b> z ' + all.length + '</span>' + Object.keys(DEC).map(function (k) { return '<span class="pj-sep-dot"></span><span>' + DEC[k][1] + ' ' + (c[k] || 0) + '</span>'; }).join('') + '<span class="pj-sep-dot"></span><span>pełna historia: Dziennik audytu</span>'; }
    });
  }
  function applyHist() { if (!tables.historia) return; tables.historia.setFilter(function (h) { return (!histFilter.agent || h.agent === histFilter.agent) && (!histFilter.dec || (h.dec && h.dec.state === histFilter.dec)); }); }
  function histCtx(id) {
    var h = HISTORY.filter(function (x) { return x.id === id; })[0], info = h.ref ? PJ.entityInfo(h.ref) : null, d = h.dec, me = PJ.me();
    var decider = d ? D.person(d.who) : null, mine = d && d.who === me.id;
    PJ.ctx({ type: 'Działanie agenta · ' + D.person(h.agent).name, icon: 'bot', key: info ? info.key : '', title: h.what, sub: PJ.st(h.res[0], h.res[1]) + '<span class="pj-muted">' + F.dt(h.at) + '</span>', ref: h.ref || undefined, menu: function () { return histMenu(id); },
      tabs: [{ id: 'decyzja', label: 'Decyzja', render: function () {
        var out = '<dl class="pj-props"><dt>Agent</dt><dd>' + PJ.who(h.agent, { size: 'sm' }) + '</dd><dt>Model</dt><dd>' + esc(byId(h.agent) ? byId(h.agent).model : D.person(h.agent).model) + ' ' + PJ.st('agent', 'lokalny') + '</dd>' + (info ? '<dt>Dotyczy</dt><dd><button class="pj-link" type="button" data-entity="' + h.ref + '">' + esc((info.key ? info.key + ' · ' : '') + info.title) + '</button></dd>' : '') + (h.link ? '<dt>Ekran</dt><dd><a class="pj-link" href="' + h.link + '">' + (h.link.indexOf('p09') === 0 ? 'Do weryfikacji (P09)' : 'Testy agentowe (P23)') + '</a></dd>' : '') + '</dl>';
        if (h.evidence) out += '<section><div class="pj-sec-title">' + icon('search') + 'Dowód agenta</div><ul class="p25-ev">' + h.evidence.map(function (e) { return '<li>' + esc(e) + '</li>'; }).join('') + '</ul></section>';
        if (!d) return out + '<div class="pj-muted p25-small">Działanie trwa; decyzja pojawi się po wyniku.</div>';
        if (d.state !== 'czeka') return out + '<div class="pj-box"><div class="pj-box-title">' + PJ.avatar(d.who, { size: 'sm' }) + esc(decider.name) + ' · ' + DEC[d.state][1] + '</div><div class="pj-box-text">' + esc(d.what) + '</div></div>';
        var vex = h.ref && h.ref.indexOf('finding:') === 0;
        return out + '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('hourglass') + 'Czeka: ' + esc(decider.name) + ' (' + esc(d.what) + ')</div><div class="pj-box-text">' + (d.blocks ? esc(d.blocks.charAt(0).toUpperCase() + d.blocks.slice(1)) + '. ' : '') + 'Agent tylko proponuje; ' + (vex ? 'VEX not_affected zatwierdza osoba z funkcją Security / PSO inna niż autor propozycji.' : 'decyzję podejmuje człowiek.') + '</div>' +
          '<div class="pj-box-acts">' + (vex ? '<button class="btn btn-sm" type="button"' + (mine ? ' data-p25-decide="' + id + ':przyjete"' : ' aria-disabled="true" data-tip="Wymaga funkcji Security / PSO (decyduje ' + esc(decider.name) + ')"') + '>' + icon('check') + 'Przyjmij</button><button class="btn btn-sm" type="button"' + (mine ? ' data-p25-decide="' + id + ':odrzucone"' : ' aria-disabled="true" data-tip="Wymaga funkcji Security / PSO (decyduje ' + esc(decider.name) + ')"') + '>' + icon('x') + 'Odrzuć</button>' : '') +
          '<button class="btn btn-sm" type="button" data-p25-remind="' + id + '">' + icon('bell') + 'Przypomnij: ' + esc(decider.first) + '</button>' + (h.link ? '<a class="btn btn-sm btn-ghost" href="' + h.link + '">' + icon('external') + 'Przejdź</a>' : '') + '</div></div>';
      } }] });
  }
  function histMenu(id) {
    var h = HISTORY.filter(function (x) { return x.id === id; })[0];
    return [{ label: 'Szczegóły i decyzja', icon: 'panel-right', run: function () { histCtx(id); } }].concat(h.ref ? [{ label: 'Otwórz obiekt w karcie', icon: 'external', run: function () { PJ.openTab({ ref: h.ref }); } }] : [])
      .concat([{ label: 'Pokaż agenta', icon: 'bot', run: function () { setView('agenci'); tables.agenci.activate(h.agent, { open: false }); agentCtx(h.agent); } }, { label: 'Kopiuj link do wpisu', icon: 'link', run: function () { PJ.copy('https://tentaflow.solutio.pl/projekty/nextapp/agenci/historia/' + id, 'Link skopiowany'); } }]);
  }
  PJ.registerMenu('p25-hist', function (a, id) { return histMenu(id); });

  // =============================================================================
  // Add an agent (scene dodaj): from the organisation catalogue, function, procedure steps, model with the confidentiality lock
  // =============================================================================
  var CATALOG = [
    { id: 'ag-docs', name: 'Agent dokumentacji', fn: 'Dokumentacja', model: 'gpt-oss-120b', note: 'szkice dokumentów i changelogów z danych projektu' },
    { id: 'ag-triage', name: 'Agent kwalifikacji zgłoszeń', fn: 'Koordynator zgłoszeń', model: 'qwen3-coder', note: 'proponuje priorytet P1-P4 z macierzy umowy' }
  ];
  var STEP_CHOICES = [['wydanie', 'changelog'], ['rozwoj-funkcji', 'wymagania'], ['zgloszenie-sla', 'kwalifikacja'], ['podatnosc', 'powiadomienie']];
  function addWindow(preset) {
    var cat = CATALOG[0];
    var w = PJ.window({ title: 'Dodaj agenta do ' + PJ.project().name, icon: 'bot', size: 'lg',
      body: '<div class="p25-add"><div class="p25-col"><div class="p25-lbl">Agent z katalogu organizacji</div><div class="pj-options">' + CATALOG.map(function (c, i) { return '<label class="pj-option"><input type="radio" name="cat" value="' + c.id + '"' + (i === 0 ? ' checked' : '') + '><span><b>' + esc(c.name) + '</b><span>' + esc(c.note) + '</span></span></label>'; }).join('') + '</div>' +
        '<label class="p25-lbl" for="p25-fn">Funkcja w projekcie</label><select class="select" id="p25-fn" name="fn">' + ['Dokumentacja', 'Koordynator zgłoszeń', 'Tester', 'Review kodu'].map(function (f) { return '<option>' + f + '</option>'; }).join('') + '</select>' +
        '<div class="p25-lbl">Kroki procedur</div><div class="p25-steps">' + STEP_CHOICES.map(function (s, i) { var p = D.proc(s[0]); return '<label class="p25-check"><input type="checkbox" name="step" value="' + s[0] + ':' + s[1] + '"' + (preset && i === 3 || i === 0 ? ' checked' : '') + '><span>' + esc(PJ.stepLabel(s[0], s[1])) + '<small>' + esc(p.name) + (p.mandatory ? ' · poufna' : '') + '</small></span>' + (p.mandatory ? icon('lock', 'icon-sm') : '') + '</label>'; }).join('') + '</div></div>' +
        '<div class="p25-col"><div class="p25-lbl">Model i miejsce wykonania</div><div class="p25-models" data-p25="models"></div><div class="p25-lockmsg" data-p25="lockmsg"></div>' +
        '<div class="p25-lbl">Uprawnienia startowe</div><div class="pj-muted p25-small">Dane: odczyt (bez poufnych) · Zadania: komentarz · Repozytoria: odczyt. Zmienisz je po dodaniu.</div>' +
        '<div class="p25-lbl">Limity</div><div class="pj-muted p25-small">2 mln tokenów dziennie · 1 przebieg naraz · 30 min na przebieg</div>' +
        '<div class="pj-box p25-human"><div class="pj-box-title">' + icon('users') + 'Decyzje zostają przy ludziach</div><div class="pj-box-text">Agent proponuje, człowiek zatwierdza: ' + esc(NEVER.slice(0, 3).join(', ')) + '.</div></div></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('plus') + 'Dodaj do projektu</button>',
      onOpen: function (bd) {
        var models = bd.querySelector('[data-p25="models"]'), lockmsg = bd.querySelector('[data-p25="lockmsg"]'), chosen = cat.model;
        function confSelected() { return Array.prototype.slice.call(bd.querySelectorAll('[name="step"]:checked')).some(function (x) { return D.proc(x.value.split(':')[0]).mandatory; }); }
        function draw() {
          var locked = confSelected();
          if (locked && !modelById[chosen].local) chosen = 'qwen3-coder';
          models.innerHTML = MODELS.map(function (m) { var dis = locked && !m.local; return '<label class="pj-option' + (dis ? ' is-disabled' : '') + '"' + (dis ? ' data-tip="Wybrany krok należy do procedury poufnej: tylko model lokalny"' : '') + '><input type="radio" name="model" value="' + m.id + '"' + (chosen === m.id ? ' checked' : '') + (dis ? ' disabled' : '') + '><span><b>' + esc(m.label) + ' ' + (m.local ? '<span class="pj-muted">lokalny · ' + esc(nodeLabel(m.node)) + '</span>' : '<span class="pj-muted">zewnętrzny</span>' + (dis ? ' ' + icon('lock', 'icon-sm') : '')) + '</b><span>' + esc(m.note) + '</span></span></label>'; }).join('');
          lockmsg.innerHTML = locked ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('lock') + 'Model zewnętrzny zablokowany</div><div class="pj-box-text">Krok „Powiadomienie klientów” należy do procedury „Podatność (PSIRT, CRA)”, która jest poufna. Odznacz go, jeśli agent ma działać na modelu zewnętrznym.</div></div>' : '';
        }
        bd.addEventListener('change', function (e) { if (e.target.name === 'model') chosen = e.target.value; if (e.target.name === 'cat') { cat = CATALOG.filter(function (c) { return c.id === e.target.value; })[0]; chosen = cat.model; bd.querySelector('[name="fn"]').value = cat.fn; } draw(); });
        draw();
        bd.querySelector('[data-ok]').addEventListener('click', function () {
          var steps = Array.prototype.slice.call(bd.querySelectorAll('[name="step"]:checked')).map(function (x) { return x.value.split(':'); });
          if (!steps.length) { toast('Wybierz co najmniej jeden krok procedury', { tone: 'warn' }); return; }
          CFG[cat.id] = { since: '2026-12-03', by: 'ak', on: true, steps: steps, extra: [], lock: steps.some(function (s) { return D.proc(s[0]).mandatory; }) ? 'Agent wykonuje krok procedury poufnej. Dozwolone tylko modele lokalne.' : null, limits: { tokens: 2000, used: 0, runs: 1, minutes: 30, perHour: 100 }, gpu: '0 min' };
          var a = { id: cat.id, name: cat.name, fn: bd.querySelector('[name="fn"]').value, model: chosen, on: true, cfg: CFG[cat.id] };
          if (byId(a.id)) { toast(a.name + ' jest już w projekcie', { tone: 'info' }); w.close(); return; }
          AGENTS.push(a); w.close();
          if (view !== 'agenci') setView('agenci');
          tables.agenci.addRows([a], { flash: true }); sizeAgents();
          toast('Dodano: ' + a.name + ' (' + modelById[chosen].label + '). Przejmie kroki: ' + steps.map(function (s) { return PJ.stepLabel(s[0], s[1]); }).join(', '), { undo: function () { AGENTS.splice(AGENTS.indexOf(a), 1); tables.agenci.setRows(AGENTS.slice()); sizeAgents(); } });
        });
      } });
  }

  // =============================================================================
  // Events and scenes
  // =============================================================================
  doc.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var b;
    if ((b = e.target.closest('[data-p25-view]'))) { setView(b.getAttribute('data-p25-view')); return; }
    if (e.target.closest('[data-p25-add]')) { addWindow(); return; }
    if ((b = e.target.closest('[data-p25-toggle]'))) { toggleAgent(b.getAttribute('data-p25-toggle')); return; }
    if ((b = e.target.closest('[data-p25-pending]'))) { var aid = b.getAttribute('data-p25-pending'); setView('historia'); histFilter = { agent: aid, dec: 'czeka' }; var all = PJ.ui.get('filters', {}); all['p25-historia'] = histFilter; PJ.ui.set('filters', all); toolbar(); applyHist(); return; }
    if ((b = e.target.closest('[data-p25-hist]'))) { histCtx(b.getAttribute('data-p25-hist')); return; }
    if ((b = e.target.closest('[data-p25-limits]'))) { limitsWindow(b.getAttribute('data-p25-limits')); return; }
    if ((b = e.target.closest('[data-p25-restore]'))) { restore(b.getAttribute('data-p25-restore')); return; }
    if ((b = e.target.closest('[data-p25-remind]'))) { var h = HISTORY.filter(function (x) { return x.id === b.getAttribute('data-p25-remind'); })[0]; toast('Przypomnienie wysłane: ' + D.person(h.dec.who).name + ' (powiadomienie i e-mail)'); return; }
    if ((b = e.target.closest('[data-p25-decide]'))) { var parts = b.getAttribute('data-p25-decide').split(':'), hh = HISTORY.filter(function (x) { return x.id === parts[0]; })[0], before = hh.dec.state; hh.dec.state = parts[1]; tables.historia.update(hh.id); histCtx(hh.id); sizeAgents(); toast('Decyzja zapisana', { undo: function () { hh.dec.state = before; tables.historia.update(hh.id); histCtx(hh.id); } }); return; }
    if ((b = e.target.closest('[data-p25-level]'))) {
      var ar = AREAS[+b.getAttribute('data-p25-level')], id = b.getAttribute('data-id');
      PJ.menu(b, [{ header: ar[0] + ': poziom' }].concat(LEVELS.map(function (lv) { return { label: lv === '-' ? 'brak dostępu' : lv, checked: (ar[1][id] || '-') === lv, run: function () { var bf = ar[1][id]; ar[1][id] = lv; agentCtx(id, { tab: 'uprawnienia', open: false }); toast(byId(id).name + ' · ' + ar[0] + ': ' + (lv === '-' ? 'brak dostępu' : lv), { undo: function () { ar[1][id] = bf; agentCtx(id, { tab: 'uprawnienia', open: false }); } }); } }; })));
      return;
    }
  });
  PJ.on('project', function (p) {
    if (p.modules.indexOf('agenci') >= 0) return;
    body.innerHTML = '<div class="pj-empty">' + icon('bot') + '<b>Moduł Agenci jest wyłączony w projekcie ' + esc(p.name) + '</b><span>Agenci są członkami projektu tylko tam, gdzie moduł jest włączony. Włączenie nie nadaje im żadnych kroków.</span><div class="pj-actions"><a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
    bar.innerHTML = '<span class="pj-toolbar-title">Agenci projektu</span><span class="pj-toolbar-meta">moduł wyłączony</span>';
    hosts = {}; tables = {};
  });

  setView(view, sc.scene === 'dodaj' ? 'dodaj' : null);
  if (sc.scene === 'historia') { var h0 = PID === 'nextapp' ? 'h4' : HISTORY[0].id; tables.historia.activate(h0, { open: false }); histCtx(h0); }
  else if (sc.scene === 'dodaj') addWindow(true);
})();
