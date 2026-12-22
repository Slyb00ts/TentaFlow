// ===== File: p10.js - P10 Znaleziska: open findings of NextApp (table after P03), VEX proposal with repository evidence, line matrix, exceptions, runs of our own scanners =====
// Views: Znaleziska (default) | Skany (scene "skany"). Scene "wyjatek" opens the exception window for F-1040.
// Findings, people and tool versions come from PJ_DATA (findingsOf(project), securityServices); scanner runs and evidence live here.
// The project of the panel decides the data: NextApp (7 findings, gate 2.5.0) or TentaFlow (its own scanners, no High open).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  function q(n) { return doc.querySelector('[data-p10="' + n + '"]'); }
  var PROJ = PJ.project().id === 'tentaflow' ? 'tentaflow' : 'nextapp', FINDINGS = D.findingsOf(PROJ), PQ0 = PROJ === 'nextapp' ? '' : '?projekt=' + PROJ;
  var me = D.me, canDecide = function () { return D.me === 'jm'; };

  // ----- tool versions: one source, the security services of the platform -----
  function svc(id) { return D.securityServices.filter(function (s) { return s.id === id; })[0]; }
  function tool(name) { var hit = null; D.securityServices.forEach(function (s) { s.tools.forEach(function (t) { if (t[0] === name) hit = { name: t[0], ver: t[1], svc: s }; }); }); return hit; }
  function tv(name) { var t = tool(name); return t ? t.name + ' ' + t.ver : name; }

  // =============================================================================
  // Finding details of this screen (found at, origin, line matrix); keys and severities come from PJ_DATA.findings
  // =============================================================================
  var META = {
    'SEC-2026-014': { found: '2026-12-02T09:40', origin: 'zgłoszenie SOC Energetyka', kind: 'report', icon: 'mail', st: ['bad', 'sprawa PSIRT'],
      lines: { '2.5': ['ok', 'poprawka scalona', 'w 2.5.0'], '2.4': ['info', 'poprawka w testach', 'w 2.4.4 (10.12)'], '2.3': ['warn', 'poprawka w toku', 'w 2.3.10 (11.12)'] } },
    'F-1042': { found: '2026-11-17T06:10', origin: tv('trivy'), kind: 'scan', svc: 'vuln-scanner', icon: 'shield', st: ['agent', 'propozycja VEX'],
      lines: { '2.5': ['agent', 'not_affected (propozycja)', 'libxml2 2.12.6 w obrazie bazowym'], '2.4': ['agent', 'not_affected (propozycja)', 'libxml2 2.12.6 w obrazie bazowym'], '2.3': ['muted', 'nie dotyczy', 'libxml2 2.9.14, wersja spoza zakresu'] } },
    'F-1039': { found: '2026-10-02T06:05', origin: tv('osv-scanner'), kind: 'scan', svc: 'vuln-scanner', icon: 'package', st: ['warn', 'affected'],
      lines: { '2.5': ['warn', 'affected', 'poprawka NA-220 w 2.5.0'], '2.4': ['warn', 'affected', 'poprawka NA-220 w 2.4.4'], '2.3': ['muted', 'nie dotyczy', 'jquery 3.6.4, inna gałąź podatności'] } },
    'F-1036': { found: '2026-10-17T06:05', origin: tv('osv-scanner'), kind: 'scan', svc: 'vuln-scanner', icon: 'package', st: ['agent', 'propozycja VEX'],
      lines: { '2.5': ['agent', 'not_affected (propozycja)', 'MaxDepth = 64 w JsonSerializerSettings'], '2.4': ['agent', 'not_affected (propozycja)', 'MaxDepth = 64'], '2.3': ['agent', 'not_affected (propozycja)', 'MaxDepth = 64'] } },
    'F-1044': { found: '2026-11-26T22:40', origin: tv('gitleaks') + ' (tryb CI)', kind: 'secret', svc: 'secret-scanner', icon: 'key', st: ['info', 'historia git'],
      lines: { '2.5': ['info', 'token unieważniony', 'zostaje w historii gałęzi main'], '2.4': ['muted', 'nie dotyczy', 'plik nie istnieje w release/2.4'], '2.3': ['muted', 'nie dotyczy', 'plik nie istnieje w release/2.3'] } },
    'F-1040': { found: '2026-10-17T23:00', origin: tv('OWASP ZAP') + ' (tryb CI)', kind: 'dast', svc: 'dast-scanner', icon: 'globe', st: ['muted', 'do zrobienia'],
      lines: { '2.5': ['warn', 'affected', 'test-2.5.0-rc2'], '2.4': ['warn', 'affected', 'konfiguracja serwera 2.4'], '2.3': ['muted', 'nie badano', 'brak środowiska testowego 2.3'] } },
    'F-1031': { found: '2026-08-03T23:00', origin: tv('OWASP ZAP') + ' (tryb CI)', kind: 'dast', svc: 'dast-scanner', icon: 'globe', st: ['muted', 'wyjątek'],
      lines: { '2.5': ['muted', 'wyjątek', 'do 29.01.2027'], '2.4': ['muted', 'wyjątek', 'do 29.01.2027'], '2.3': ['muted', 'wyjątek', 'do 29.01.2027'] } },
    'F-1028': { found: '2026-09-14T06:05', origin: tv('osv-scanner'), kind: 'scan', svc: 'vuln-scanner', icon: 'package',
      lines: { '2.5': ['ok', 'naprawione', 'SharpZipLib 1.4.2 w gałęzi 2.5'], '2.4': ['ok', 'naprawione', 'w 2.4.3 (22.10)'], '2.3': ['muted', 'nie dotyczy', 'import ZIP od 2.4'] } }
  };
  var SEV_TONE = { Critical: 'bad', High: 'bad', Medium: 'warn', Low: 'muted' };
  var SEV_ORDER = { Critical: 0, High: 1, Medium: 2, Low: 3 };
  var SOURCE_KIND = { report: 'Zgłoszenie', scan: 'Skaner podatności', secret: 'Skaner sekretów', dast: 'Skaner aplikacji' };
  var rows = FINDINGS.map(function (f) { var m = META[f.key] || {}; return { id: f.key, f: f, m: m, state: f.closed ? ['muted', 'zamknięte'] : m.st ? m.st.slice() : ['muted', f.state] }; });
  function dueClock(r) {
    var f = r.f;
    if (f.exception) return '<span class="p10-exc" data-tip="' + esc('Wyjątek zatwierdzony przez ' + D.person(f.exception.approver).name + ', wnioskował ' + D.person(f.exception.requester).name) + '">' + icon('hourglass') + 'do ' + F.date(f.exception.until) + '</span>';
    if (r.excPending) return '<span class="p10-exc is-pending">' + icon('hourglass') + 'wyjątek czeka na zatwierdzenie</span>';
    if (!f.due) return '<span class="pj-muted">-</span>';
    return PJ.clock({ label: 'Termin naprawy', due: f.due + 'T23:59', cal: '24/7', start: r.m.found });
  }

  // =============================================================================
  // KPI strip: the numbers that decide (bound to PJ_DATA.facts)
  // =============================================================================
  function renderKpis() {
    if (PROJ === 'tentaflow') { renderKpisTf(); return; }
    var s = D.facts.security, sec = D.finding('SEC-2026-014'), open = FINDINGS.filter(function (f) { return !f.closed; }), sev = function (v) { return open.filter(function (f) { return f.sev === v; }).length; };
    var bound = open.length === s.open;
    if (!bound) s = { open: open.length, critical: sev('Critical'), high: sev('High'), medium: sev('Medium'), low: sev('Low'), vexPending: s.vexPending, gateBlocker: s.gateBlocker };
    q('kpis').innerHTML =
      '<div class="p10-kpi"><span class="p10-kpi-l">Otwarte</span><span class="p10-kpi-v" ' + (bound ? 'data-bind="security.open"' : '') + ' data-count>' + s.open + '</span><span class="p10-kpi-s">Critical <b ' + (bound ? 'data-bind="security.critical"' : '') + '>' + s.critical + '</b> · High <b class="is-bad" ' + (bound ? 'data-bind="security.high"' : '') + '>' + s.high + '</b> · Medium <b ' + (bound ? 'data-bind="security.medium"' : '') + '>' + s.medium + '</b> · Low <b ' + (bound ? 'data-bind="security.low"' : '') + '>' + s.low + '</b></span></div>' +
      '<button class="p10-kpi is-warn" type="button" data-p10-act="gate"><span class="p10-kpi-l">' + icon('rocket') + 'Bramka 2.5.0</span><span class="p10-kpi-v">czeka</span><span class="p10-kpi-s">1 High bez decyzji · <span class="pj-key">' + s.gateBlocker + '</span></span></button>' +
      '<button class="p10-kpi" type="button" data-p10-act="vex"><span class="p10-kpi-l">' + icon('bot') + 'Propozycje VEX</span><span class="p10-kpi-v" data-bind="security.vexPending">' + s.vexPending + '</span><span class="p10-kpi-s">decyzja należy do funkcji Security</span></button>' +
      '<button class="p10-kpi is-bad" type="button" data-entity="finding:SEC-2026-014"><span class="p10-kpi-l">' + icon('shield-alert') + 'Najbliższy termin</span><span class="p10-kpi-v">' + F.date(sec.due) + '</span><span class="p10-kpi-s">SEC-2026-014 · aktywnie wykorzystywana</span></button>';
    PJ.hydrate(q('kpis'));
  }

  // TentaFlow: counts from its own findings (the facts of PJ_DATA describe NextApp)
  function renderKpisTf() {
    var open = FINDINGS.filter(function (f) { return !f.exception && !f.closed; }), by = function (sv) { return FINDINGS.filter(function (f) { return f.sev === sv && !f.closed; }).length; };
    var next = FINDINGS.filter(function (f) { return f.due; }).sort(function (a, b) { return a.due < b.due ? -1 : 1; })[0], rel = D.release('0.4.0-beta.2');
    q('kpis').innerHTML =
      '<div class="p10-kpi"><span class="p10-kpi-l">Otwarte</span><span class="p10-kpi-v" data-count>' + open.length + '</span><span class="p10-kpi-s">Critical <b>' + by('Critical') + '</b> · High <b>' + by('High') + '</b> · Medium <b>' + by('Medium') + '</b> · Low <b>' + by('Low') + '</b></span></div>' +
      '<button class="p10-kpi is-ok" type="button" data-entity="release:' + rel.v + '"><span class="p10-kpi-l">' + icon('rocket') + 'Bramka ' + esc(rel.v) + '</span><span class="p10-kpi-v">spełniona</span><span class="p10-kpi-s">brak High; F-2016 z wyjątkiem</span></button>' +
      '<div class="p10-kpi"><span class="p10-kpi-l">' + icon('bot') + 'Propozycje VEX</span><span class="p10-kpi-v">0</span><span class="p10-kpi-s">nic nie czeka na decyzję</span></div>' +
      (next ? '<button class="p10-kpi is-warn" type="button" data-entity="finding:' + next.key + '"><span class="p10-kpi-l">' + icon('timer') + 'Najbliższy termin</span><span class="p10-kpi-v">' + F.date(next.due) + '</span><span class="p10-kpi-s">' + esc(next.key) + ' · ' + esc(next.sev) + '</span></button>' : '');
    PJ.hydrate(q('kpis'));
  }

  // =============================================================================
  // Findings table (the P03 pattern: PJ.table, chips, panel on click, bulk actions, row menus)
  // =============================================================================
  function titleCell(r) {
    var f = r.f;
    return '<span class="cell-ico" data-t="security">' + icon(r.m.icon || 'shield') + '</span><span class="cell-2"><span class="cell-title" data-peek="finding:' + f.key + '">' + esc(f.title) + (f.conf ? ' ' + icon('lock', 'p10-lock') : '') + '</span>' +
      '<span class="cell-sub"><span class="pj-key">' + f.key + '</span> · ' + esc(f.component) + (f.cve ? ' · ' + esc(f.cve) : '') + '</span></span>';
  }
  function sourceCell(r) { return '<span class="cell-2"><span class="cell-title p10-small">' + esc(r.m.origin || r.f.source) + '</span><span class="cell-sub">' + esc(SOURCE_KIND[r.m.kind] || '') + '</span></span>'; }
  function sevCell(r) {
    var f = r.f;
    return '<span class="cell-2"><span>' + PJ.st(SEV_TONE[f.sev], f.sev + ' ' + String(f.cvss).replace('.', ',')) + '</span><span class="cell-sub">' + (f.exploited ? '<span class="p10-kev">aktywnie wykorzystywana</span>' : (f.epss ? 'EPSS ' + f.epss + ' · nie w KEV' : r.m.kind === 'secret' || r.m.kind === 'dast' ? 'bez CVE' : 'nie w KEV')) + '</span></span>';
  }
  function linesCell(r) { return (r.f.lines || []).map(function (l) { return '<span class="pj-label">' + l + '</span>'; }).join(''); }
  // a short state chip; the full state of the finding is in the tip (nothing cut at 1280)
  function stateCell(r) { return '<span class="cell-2" data-tip-wide data-tip="' + esc(r.state[1] + ': ' + (r.stateNote || r.f.state)) + '"><span>' + PJ.st(r.state[0], r.state[1], r.state[0] === 'agent' ? 'bot' : null) + '</span><span class="cell-sub p10-state-sub">' + esc(r.stateNote || r.f.state) + '</span></span>'; }
  var columns = [
    { key: 'title', label: 'Znalezisko i komponent', flex: 240, ideal: 320, grow: 3, pri: 1, sort: function (r) { return r.f.title; }, render: titleCell },
    { key: 'source', label: 'Źródło', width: 150, pri: 4, sort: function (r) { return r.m.origin || r.f.source; }, render: sourceCell },
    { key: 'sev', label: 'Ważność', width: 132, pri: 1, sort: function (r) { return SEV_ORDER[r.f.sev] * 100 - r.f.cvss; }, render: sevCell },
    { key: 'lines', label: 'Linie', width: 104, pri: 5, sort: function (r) { return (r.f.lines || []).length; }, render: linesCell },
    { key: 'due', label: 'Termin naprawy', width: 140, pri: 2, sort: function (r) { return r.f.exception ? '9' : r.f.due || '9'; }, render: dueClock },
    { key: 'state', label: 'Stan', width: 132, pri: 2, sort: function (r) { return r.state[1]; }, render: stateCell },
    { key: 'more', label: '', width: 40, pri: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p10-row" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
  ];
  function foot(view, all) {
    // the footer counts open findings (as the card "Otwarte"); closed ones stay as evidence under the filter "Stan: zamknięte"
    var c = { High: 0, Medium: 0, Low: 0, Critical: 0 }, closedN = all.filter(function (r) { return r.f.closed; }).length;
    all = all.filter(function (r) { return !r.f.closed; });
    all.forEach(function (r) { c[r.f.sev]++; });
    return (view.length !== all.length ? '<span>Pokazano <b>' + view.length + '</b></span><span class="pj-sep-dot"></span>' : '') +
      '<span><b>' + all.length + '</b> ' + PJ.plural(all.length, 'otwarte znalezisko', 'otwarte znaleziska', 'otwartych znalezisk') + '</span><span class="pj-sep-dot"></span><span>Critical ' + c.Critical + '</span><span class="pj-sep-dot"></span><span class="p10-err">High ' + c.High + '</span><span class="pj-sep-dot"></span><span>Medium ' + c.Medium + '</span><span class="pj-sep-dot"></span><span>Low ' + c.Low + '</span>' +
      (closedN ? '<span class="pj-sep-dot"></span><span class="pj-muted">' + closedN + ' ' + PJ.plural(closedN, 'zamknięte', 'zamknięte', 'zamkniętych') + ' w filtrze Stan</span>' : '') +
      '<span class="pj-spacer"></span><span class="pj-muted p10-foot-src">' + icon('shield-check', 'icon-sm') + ' tylko własne skanery, pentest i zgłoszenia; alerty dostawców git nie są źródłem</span>';
  }
  var t = PJ.table(q('findings'), {
    name: 'znaleziska', label: 'Otwarte znaleziska', rows: rows, columns: columns, selectable: true, foot: foot, rowHeight: 52,
    search: function (r) { return r.f.key + ' ' + r.f.title + ' ' + r.f.component + ' ' + (r.f.cve || '') + ' ' + (r.m.origin || ''); },
    onOpen: function (r) { showFinding(r.id); },
    onEnter: function (r) { PJ.openTab({ ref: 'finding:' + r.id }); },
    empty: function () { return '<div class="pj-empty">' + icon('shield-check') + '<b>Nic nie pasuje do filtrów</b><span>Zmień filtry albo wyszukiwanie.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p10-act="clear">Wyczyść filtry</button></div></div>'; },
    bulk: [
      { id: 'assign', label: 'Przypisz', icon: 'user-plus', menu: function (sel) { return [{ header: 'Przypisz ' + sel.length + ' ' + PJ.plural(sel.length, 'znalezisko', 'znaleziska', 'znalezisk') }].concat(['jm', 'ps', 'mn', 'jw'].map(function (id) { var p = D.person(id); return { label: p.name, end: p.fn, run: function () { PJ.toast('Przypisano ' + sel.length + ' do: ' + p.name, { undo: function () {} }); t.clearSelection(); } }; })); } },
      { id: 'task', label: 'Utwórz zadania', icon: 'board', run: function (sel) { bulkTasks(sel); t.clearSelection(); } },
      { id: 'vex', label: 'Eksport VEX', icon: 'download', run: function (sel) { PJ.toast('Eksport VEX (CSAF VEX i CycloneDX VEX): ' + sel.length + ' ' + PJ.plural(sel.length, 'znalezisko', 'znaleziska', 'znalezisk') + '; propozycje bez decyzji pominięte', { tone: 'info' }); } }
    ]
  });

  // ----- filter chips: Ważność and Źródło pinned; Linia, Stan VEX under "+ Filtr" -----
  function cnt(fn) { return rows.filter(fn).length; }
  var chips = PJ.filterChips(q('chips'), {
    name: 'znaleziska',
    defs: [
      { key: 'stan', label: 'Stan', icon: 'check-circle', pinned: true, options: [{ v: 'zamkniete', label: 'Zamknięte', count: cnt(function (r) { return r.f.closed; }) }, { v: 'wszystkie', label: 'Otwarte i zamknięte', count: rows.length }] },
      { key: 'waznosc', label: 'Ważność', icon: 'alert', pinned: true, options: ['High', 'Medium', 'Low'].map(function (s) { return { v: s, label: s, count: cnt(function (r) { return r.f.sev === s; }) }; }) },
      { key: 'zrodlo', label: 'Źródło', icon: 'search', pinned: true, options: Object.keys(SOURCE_KIND).map(function (k) { return { v: k, label: SOURCE_KIND[k], count: cnt(function (r) { return r.m.kind === k; }) }; }) },
      { key: 'linia', label: 'Linia', icon: 'git-branch', options: ['2.5', '2.4', '2.3'].map(function (l) { return { v: l, label: 'Linia ' + l, count: cnt(function (r) { return (r.f.lines || []).indexOf(l) >= 0; }) }; }) },
      { key: 'vex', label: 'VEX', icon: 'bot', options: [{ v: 'prop', label: 'Propozycja agenta', count: cnt(function (r) { return r.f.vex && r.f.vex.by; }) }, { v: 'affected', label: 'affected', count: cnt(function (r) { return r.f.vex && r.f.vex.status === 'affected'; }) }, { v: 'none', label: 'Bez VEX', count: cnt(function (r) { return !r.f.vex; }) }] }
    ],
    onChange: function (v) { t.setFilter(filterFn(v)); }
  });
  function filterFn(v) {
    return function (r) {
      // by default the table shows open findings; "Stan" shows the closed ones (evidence) or both
      if (v.stan === 'zamkniete' ? !r.f.closed : v.stan !== 'wszystkie' && r.f.closed) return false;
      if (v.waznosc && r.f.sev !== v.waznosc) return false;
      if (v.zrodlo && r.m.kind !== v.zrodlo) return false;
      if (v.linia && (r.f.lines || []).indexOf(v.linia) < 0) return false;
      if (v.vex === 'prop' && !(r.f.vex && r.f.vex.by)) return false;
      if (v.vex === 'affected' && !(r.f.vex && r.f.vex.status === 'affected')) return false;
      if (v.vex === 'none' && r.f.vex) return false;
      return true;
    };
  }
  t.setFilter(filterFn(chips.values()));
  q('search').addEventListener('input', function (e) { if (view === 'skany') st2.setSearch(e.target.value); else t.setSearch(e.target.value); });

  // =============================================================================
  // Context panel of a finding
  // =============================================================================
  var EVIDENCE = {
    'F-1042': {
      when: '03.12 06:20', scope: 'main @ a3f9c1e, release/2.4 @ 7d2c915, obraz 2.5.0-rc.2', confidence: 'wysoka: 4 z 4 sprawdzeń zgodne',
      items: [
        { icon: 'search', title: 'Wywołania API libxml2 w kodzie', cmd: 'rg -n "xmlReadMemory|xmlParse|xmlCtxtRead|xmlSAX" src/', result: '0 trafień w 3 412 plikach', ok: true },
        { icon: 'terminal', title: 'Biblioteka w procesie aplikacji', cmd: 'grep libxml2 /proc/<pid>/maps (NextApp.Api, testy e2e rundy rc.2)', result: 'libxml2.so.2 nie jest ładowana; System.Xml to kod zarządzany .NET', ok: true },
        { icon: 'package', title: 'Pakiety zależne w obrazie', cmd: 'apt-cache rdepends --installed libxml2', result: 'brak; pakiet pochodzi z obrazu bazowego debian:bookworm-slim', ok: true },
        { icon: 'file-code', title: 'Przetwarzanie DTD (warunek podatności)', cmd: 'rg -n "DtdProcessing" src/', result: '3 trafienia, wszystkie DtdProcessing.Prohibit', ok: true,
          hits: [['src/NextApp.Import.Opc/OpcFieldMap.cs', 42], ['src/NextApp.Api/Reports/ReportTemplateLoader.cs', 18], ['src/NextApp.Api/Program.cs', 131]] }
      ],
      csaf: 'known_not_affected', just: 'vulnerable_code_not_in_execute_path', cdx: ['not_affected', 'code_not_reachable'],
      next: 'Aktualizacja obrazu bazowego usunie libxml2 2.12.6 z 2.5.1 i 2.4.5.'
    },
    'F-1036': {
      when: '02.12 06:15', scope: 'main @ a3f9c1e', confidence: 'średnia: limit działa dla serializacji API, import XLSX nie używa Newtonsoft.Json',
      items: [
        { icon: 'file-code', title: 'Limit zagnieżdżenia w ustawieniach', cmd: 'rg -n "MaxDepth" src/', result: '2 trafienia: MaxDepth = 64', ok: true, hits: [['src/NextApp.Api/Program.cs', 96], ['src/NextApp.Api/Serialization/JsonDefaults.cs', 12]] },
        { icon: 'search', title: 'Deserializacja poza ustawieniami domyślnymi', cmd: 'rg -n "JsonConvert.DeserializeObject\\(" src/ | grep -v JsonDefaults', result: '1 trafienie w kodzie testów, 0 w kodzie produkcyjnym', ok: true }
      ],
      csaf: 'known_not_affected', just: 'inline_mitigations_already_exist', cdx: ['not_affected', 'protected_by_mitigating_control'],
      next: 'Przejście na System.Text.Json jest w backlogu 2.6.'
    }
  };
  function matrixHtml(r) {
    var lines = ['2.5', '2.4', '2.3'];
    return '<table class="pj-matrix p10-matrix"><thead><tr><th>Linia</th><th>Wersje u klientów</th><th>Stan</th></tr></thead><tbody>' + lines.map(function (l) {
      var m = (r.m.lines || {})[l] || ['muted', '-', ''], inst = D.installs.filter(function (i) { return i.version.indexOf(l + '.') === 0; });
      return '<tr><td class="pj-key">' + l + '</td><td>' + (inst.length ? inst.map(function (i) { return '<button class="pj-link" type="button" data-entity="install:' + i.id + '">' + esc(D.client(i.client).short) + ' ' + esc(i.version) + '</button>'; }).join('<br>') : '<span class="pj-muted">-</span>') + '</td>' +
        '<td>' + PJ.st(m[0], m[1], m[0] === 'agent' ? 'bot' : null) + '<div class="p10-mx-sub">' + esc(m[2]) + '</div></td></tr>';
    }).join('') + '</tbody></table>';
  }
  function vexHtml(f) {
    var ev = EVIDENCE[f.key];
    if (!f.vex || !f.vex.by || !ev) return '';
    var decided = f.vex.decision;
    var acts = decided ? '<div class="pj-box-acts">' + PJ.st(decided === 'accepted' ? 'ok' : 'muted', decided === 'accepted' ? 'przyjęta przez JM' : 'odrzucona') + '</div>'
      : '<div class="pj-box-acts">' + (canDecide()
        ? '<button class="btn btn-sm" type="button" data-p10-vex="accept" data-ref="' + f.key + '">' + icon('check') + 'Przyjmij</button><button class="btn btn-sm" type="button" data-p10-vex="reject" data-ref="' + f.key + '">' + icon('x') + 'Odrzuć</button>'
        : '<button class="btn btn-sm" type="button" aria-disabled="true" data-tip="Wymaga funkcji Security (Joanna Mazur). Przyjęcie zapisze VEX dla linii i zwolni bramkę.">' + icon('check') + 'Przyjmij</button><button class="btn btn-sm" type="button" aria-disabled="true" data-tip="Wymaga funkcji Security (Joanna Mazur)">' + icon('x') + 'Odrzuć</button>' +
          '<button class="btn btn-sm btn-ghost" type="button" data-p10-act="ask-jm" data-ref="' + f.key + '">' + icon('forward') + 'Poproś o decyzję</button>') + '</div>';
    return '<div class="pj-box is-agent p10-vex"><div class="pj-box-title">' + icon('bot') + 'Propozycja VEX: <span class="pj-key">' + esc(f.vex.status) + '</span></div>' +
      '<div class="pj-box-text">' + PJ.who(f.vex.by, { size: 'sm' }) + ' · ' + esc(ev.when) + ' · model lokalny. Pewność: ' + esc(ev.confidence) + '.</div>' +
      '<dl class="pj-props p10-vex-props"><dt>CSAF VEX</dt><dd><span class="pj-key">' + ev.csaf + '</span> · <span class="pj-key">' + ev.just + '</span></dd><dt>CycloneDX VEX</dt><dd><span class="pj-key">' + ev.cdx[0] + '</span> · <span class="pj-key">' + ev.cdx[1] + '</span></dd><dt>Decyduje</dt><dd>' + PJ.who(f.vex.decider, { size: 'sm' }) + '</dd></dl>' + acts + '</div>' +
      '<section><div class="pj-sec-title">' + icon('search') + 'Dowód z repozytorium<span class="n">' + ev.items.length + '</span></div><div class="p10-ev-scope">' + esc(ev.scope) + '</div>' +
      ev.items.map(function (it) {
        return '<div class="p10-ev"><div class="p10-ev-head">' + icon(it.icon) + '<b>' + esc(it.title) + '</b>' + icon(it.ok ? 'check-circle' : 'alert', 'p10-ev-ok') + '</div><code class="p10-ev-cmd">' + esc(it.cmd) + '</code><div class="p10-ev-res">' + esc(it.result) + '</div>' +
          (it.hits ? '<div class="p10-ev-hits">' + it.hits.map(function (h) { return '<button class="p10-ev-hit" type="button" data-open-tab="item:d-repo" data-tip="Otwórz repozytorium nextapp w karcie">' + icon('file-code', 'icon-sm') + '<span>' + esc(h[0]) + '</span><span class="pj-key">:' + h[1] + '</span></button>'; }).join('') + '</div>' : '') + '</div>';
      }).join('') + '</section>' +
      '<div class="pj-box"><div class="pj-box-title">' + icon('info') + 'Po decyzji</div><div class="pj-box-text">Status trafi do osobnego dokumentu VEX (CSAF VEX i CycloneDX VEX) dla każdej linii; SBOM wydania nie zawiera informacji o podatnościach. ' + esc(ev.next) + '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p10-act="task" data-ref="' + f.key + '">' + icon('board') + 'Utwórz zadanie</button></div></div>';
  }
  function detailsHtml(r) {
    var f = r.f, out = '';
    out += '<dl class="pj-props"><dt>Komponent</dt><dd>' + esc(f.component) + '</dd><dt>Źródło</dt><dd>' + esc(r.m.origin || f.source) + (r.m.svc ? ' · <a class="pj-link" href="p20-uslugi-bezpieczenstwa.html">' + esc((svc(r.m.svc) || {}).label || r.m.svc) + '</a>' : ' · wpis ręczny') + '</dd>' + (f.cve ? '<dt>CVE</dt><dd>' + esc(f.cve + ' (' + f.cveNote + ')') + '</dd>' : '') +
      '<dt>CVSS</dt><dd>' + String(f.cvss).replace('.', ',') + ' (' + f.sev + ')</dd><dt>EPSS</dt><dd>' + esc(f.epss || 'brak danych') + '</dd><dt>KEV</dt><dd>' + (f.exploited ? '<span class="p10-kev">aktywnie wykorzystywana (zgłoszenie SOC)</span>' : f.kev === false ? 'nie' : 'brak danych') + '</dd>' +
      '<dt>Wykryte</dt><dd>' + (r.m.found ? F.dt(r.m.found) : '-') + '</dd><dt>Termin naprawy</dt><dd>' + (f.due ? F.date(f.due) + ' <span class="pj-muted">najkrótszy z polityki i umów klientów</span>' : '-') + '</dd><dt>Stan</dt><dd>' + esc(f.state) + '</dd></dl>';
    if (f.closed) out += '<div class="pj-box"><div class="pj-box-title">' + icon('check-circle') + 'Zamknięte ' + F.dt(f.closed.at) + ' · ' + esc(f.closed.reason) + '</div><div class="pj-box-text">' + esc(f.closed.note) + ' Zamknął(a): ' + esc(D.person(f.closed.by).name) + '. Znalezisko zostaje jako dowód; „Otwórz ponownie” w menu.</div></div>';
    if (f.due && !f.exception && !f.closed) out += '<div class="p10-clock">' + dueClock(r) + '</div>';
    if (f.blocksGate) out += '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Blokuje bramkę bezpieczeństwa ' + esc(f.blocksGate) + '</div><div class="pj-box-text">Bramka czeka: 1 High bez decyzji. Wyjątek dla High wymaga formalnej decyzji PSO.</div><div class="pj-box-acts"><a class="btn btn-sm" href="p08-wydania.html' + PQ0 + '">' + icon('rocket') + 'Wydanie 2.5.0</a></div></div>';
    if (f.psirt) out += '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('shield-alert') + 'Sprawa PSIRT ' + esc(f.psirt) + ' (poufna)</div><div class="pj-box-text">Aktywnie wykorzystywana: zgłoszenie 72 h do ENISA SRP, termin 05.12 09:40. Poprawka per linia w NA-219.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-open-tab="psirt:' + esc(f.psirt) + '">' + icon('external') + 'Otwórz sprawę</button></div></div>' +
      PJ.procHtml({ proc: 'podatnosc', step: 'zgloszenie-72h', who: 'jm', due: '2026-12-05', note: 'zgłoszenie 72 h' });
    if (f.fix) out += '<section><div class="pj-sec-title">' + icon('link') + 'Poprawka</div>' + PJ.rowHtml('task:' + f.fix) + '</section>';
    out += '<div class="pj-muted p10-small">Obsługa tego znaleziska (decyzja VEX, poprawka, wydanie) jest dowodem w <a class="pj-link" href="p16-zgodnosc.html?scene=zalacznik' + (PQ0 ? '&' + PQ0.slice(1) : '') + '">Zgodności CRA, Załączniku I</a>; poprawka trafia do <a class="pj-link" href="p08-wydania.html' + PQ0 + '">Wydań</a>.</div>';
    if (f.exception) out += '<div class="pj-box"><div class="pj-box-title">' + icon('hourglass') + 'Wyjątek do ' + F.date(f.exception.until) + '</div><div class="pj-box-text">Wnioskował ' + esc(D.person(f.exception.requester).name) + ', zatwierdziła ' + esc(D.person(f.exception.approver).name) + '. Środek kompensujący: nagłówek Server usuwany na odwrotnym proxy klientów. Po wygaśnięciu znalezisko wraca do bramki.</div></div>';
    if (f.key === 'F-1044') out += '<div class="pj-box"><div class="pj-box-title">' + icon('key') + 'Token unieważniony 27.11</div><div class="pj-box-text">Zostało usunięcie pliku z historii repozytorium (git filter-repo) i wymuszenie push na gałęziach chronionych; wymaga okna serwisowego GitLab.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p10-act="task" data-ref="F-1044">' + icon('board') + 'Utwórz zadanie</button></div></div>';
    if (!f.exception && !f.psirt && f.sev !== 'High') out += '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p10-act="exception" data-ref="' + f.key + '">' + icon('hourglass') + 'Wniosek o wyjątek</button><button class="btn btn-sm" type="button" data-p10-act="task" data-ref="' + f.key + '">' + icon('board') + 'Utwórz zadanie</button></div>';
    return out;
  }
  function historyHtml(r) {
    var f = r.f, ev = r.m.found ? [[r.m.found, 'wykryte: ' + (r.m.origin || f.source), null]] : [];
    if (f.closed) ev.push([f.closed.at, 'zamknięte: ' + f.closed.reason, f.closed.by]);
    if (f.reopened) ev.push([f.reopened.at, 'otwarte ponownie: ' + f.reopened.note, f.reopened.by]);
    if (f.key === 'F-1042') ev.push(['2026-11-17T06:11', 'deduplikacja: ' + tv('grype') + ' zgłosił ten sam odcisk', null], ['2026-12-03T06:12', 'ponowny skan kandydata 2.5.0-rc.2: nadal obecne', null], ['2026-12-03T06:20', 'propozycja VEX not_affected z dowodem z repozytorium', 'ag-sec'], ['2026-12-03T06:21', 'przypisane do decyzji: Joanna Mazur', 'jm']);
    if (f.key === 'F-1036') ev.push(['2026-12-02T06:15', 'propozycja VEX not_affected (limit MaxDepth)', 'ag-sec']);
    if (f.key === 'F-1039') ev.push(['2026-11-20T10:00', 'zadanie NA-220 utworzone', 'mn']);
    if (f.key === 'F-1044') ev.push(['2026-11-27T09:10', 'token unieważniony', 'jw']);
    if (f.key === 'F-1031') ev.push(['2026-08-05T12:00', 'wyjątek zatwierdzony do 29.01.2027', 'mk']);
    if (f.key === 'SEC-2026-014') ev.push(['2026-12-02T16:05', 'wczesne ostrzeżenie wysłane do ENISA (SRP-26-PL-00871)', 'jm'], ['2026-12-02T18:30', 'środek zaradczy: reguła WAF udostępniona klientom', 'jw']);
    return '<div class="p10-hist">' + ev.map(function (x) { return '<div class="p10-hist-row">' + PJ.avatar(x[2], { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(x[1]) + '</span><span class="cell-sub">' + F.dt(x[0]) + (x[2] ? ' · ' + esc(D.person(x[2]).name) : ' · automat') + '</span></span></div>'; }).join('') + '</div>';
  }
  function showFinding(key, o) {
    var r = t.row(key);
    if (!r) return;
    var f = r.f, tabs = [];
    if (EVIDENCE[key] && f.vex && f.vex.by) tabs.push({ id: 'vex', label: 'VEX', render: function () { return vexHtml(f); } });
    tabs.push({ id: 'szczegoly', label: 'Szczegóły', render: function () { return detailsHtml(r); } }, { id: 'linie', label: 'Linie', n: (f.lines || []).length, render: function () { return matrixHtml(r) + '<div class="pj-actions p10-mx-acts"><button class="btn btn-sm" type="button" data-p10-act="task" data-ref="' + key + '">' + icon('board') + 'Utwórz zadanie</button></div>'; } },
      { id: 'historia', label: 'Historia', render: function () { return historyHtml(r); } });
    t.activate(key, { open: false });
    PJ.ctx({ type: 'Znalezisko', icon: 'shield', key: key, title: f.title, conf: f.conf, ref: 'finding:' + key, menu: function () { return rowMenu(key); },
      sub: PJ.st(SEV_TONE[f.sev], f.sev + ' · CVSS ' + String(f.cvss).replace('.', ',')) + (f.exploited ? PJ.st('bad', 'aktywnie wykorzystywana') : '') + PJ.st(r.state[0], r.state[1]), tabs: tabs }, { tab: (o && o.tab) || tabs[0].id, open: o && o.open });
  }
  PJ.on('ctx', function (v) { if (!v) doc.querySelectorAll('.pj-tr.is-active').forEach(function (n) { n.classList.remove('is-active'); }); });

  // ----- menus -----
  function rowMenu(key) {
    var r = t.row(key), base = PJ.itemMenu('finding:' + key);
    var own = [{ label: 'Utwórz zadanie…', icon: 'board', run: function () { taskWindow(key); } },
      r.f.sev === 'High' || r.f.sev === 'Critical' ? { label: 'Wniosek o wyjątek…', icon: 'hourglass', disabled: 'Wyjątek dla High i Critical wymaga formalnej decyzji PSO (Joanna Mazur)' } : { label: r.f.exception ? 'Przedłuż wyjątek…' : 'Wniosek o wyjątek…', icon: 'hourglass', run: function () { exceptionWindow(key); } },
      { label: 'Pokaż macierz linii', icon: 'git-branch', run: function () { showFinding(key, { tab: 'linie' }); } }];
    return base.slice(0, 2).concat(own, [{ sep: true }], base.slice(2));
  }
  PJ.registerMenu('p10-row', function (a, key) { return rowMenu(key); });
  PJ.on('action', function (d) {
    if (!d.ref || d.ref.indexOf('finding:') !== 0) return;
    var key = d.ref.slice(8);
    if (d.action === 'archive' || d.action === 'delete') { stash[key] = t.all().slice(); t.setRows(t.all().filter(function (x) { return x.id !== key; })); if (t.active() === key) PJ.ctx(null); }
    else if ((d.action === 'archive-undo' || d.action === 'delete-undo') && stash[key]) { t.setRows(stash[key]); delete stash[key]; }
    else if (d.action === 'close' || d.action === 'reopen' || d.action === 'edit') {
      var r = t.row(key);
      if (!r) return;
      r.state = r.f.closed ? ['muted', 'zamknięte'] : (r.m.st ? r.m.st.slice() : ['muted', r.f.reopened ? 'otwarte ponownie' : r.f.state]);
      t.update(key); t.setFilter(filterFn(chips.values())); renderKpis();
      if (t.active() === key) showFinding(key);
    }
  });
  var stash = {};
  // a task made for a finding becomes its fix: the finding shows it under "Poprawka"
  var taskFor = null;
  function linkFix(key, taskKey) {
    var f = D.finding(key);
    if (!f) return null;
    var before = f.fix, stateBefore = f.state;
    f.fix = taskKey;
    f.state = /poprawka NA-\d+/.test(f.state) ? f.state.replace(/poprawka NA-\d+/, 'poprawka ' + taskKey) : f.state + ', poprawka ' + taskKey;
    t.update(key);
    if (t.active() === key) showFinding(key);
    return function () { f.fix = before; f.state = stateBefore; t.update(key); if (t.active() === key) showFinding(key); };
  }
  PJ.on('created', function (d) { if (d.kind === 'task' && taskFor) { linkFix(taskFor, d.key); taskFor = null; } });
  function bulkTasks(sel) {
    var made = sel.map(function (r) {
      var f = r.f, pr = PJ.procOfType('security');
      var task = D.addTask({ key: D.nextTaskKey('nextapp'), project: 'nextapp', createdBy: D.me, type: 'security', title: 'Poprawka - ' + f.key + ': ' + f.title, prio: f.sev === 'High' || f.sev === 'Critical' ? 'P1' : f.sev === 'Medium' ? 'P2' : 'P3',
        proc: pr ? pr.id : null, step: pr ? pr.steps[0].id : null, finding: f.key, desc: 'Znalezisko ' + f.key + ' (' + f.sev + ', ' + f.component + '), źródło: ' + (r.m.origin || f.source) + '.' });
      return { task: task, undo: linkFix(f.key, task.key) };
    });
    PJ.toast('Utworzono ' + made.length + ' ' + PJ.plural(made.length, 'zadanie', 'zadania', 'zadań') + ': ' + made.map(function (m) { return m.task.key; }).join(', '), { undo: function () { made.forEach(function (m) { if (m.undo) m.undo(); D.removeTask(m.task.key); }); } });
  }
  function taskWindow(key) {
    var f = D.finding(key);
    taskFor = key;
    PJ.newItem('task', { type: 'security', title: f && f.conf ? 'Poprawka bezpieczeństwa (poufne) - ' + key : (key === 'F-1042' ? 'Aktualizacja obrazu bazowego (libxml2) - ' : key === 'F-1044' ? 'Usunięcie tokenu z historii repozytorium - ' : 'Poprawka - ') + key });
  }

  // ----- exception window (scene "wyjatek") -----
  function exceptionWindow(key) {
    var r = t.row(key), f = r.f;
    var maxDays = f.sev === 'Low' ? 180 : 90;
    var approvers = [['mk', 'Magdalena Kamińska · Dyrektor Działu Realizacji'], ['jm', 'Joanna Mazur · Security / PSO'], ['ak', 'Anna Kowalska · PM (wnioskodawca)']];
    var w = PJ.window({ title: 'Wniosek o wyjątek: ' + key, icon: 'hourglass',
      body: '<div class="p10-exw"><div class="p10-exw-risk">' + PJ.st(SEV_TONE[f.sev], f.sev + ' · CVSS ' + String(f.cvss).replace('.', ',')) + '<b>' + esc(f.title) + '</b><span class="pj-muted">' + esc(f.component) + ' · linie ' + (f.lines || []).join(', ') + '</span></div>' +
        '<div class="pj-form"><label>Uzasadnienie</label><textarea class="textarea" name="why">Nagłówek Permissions-Policy wymaga zmiany konfiguracji serwera u każdego klienta; w 2.5.0 nie zdążymy z testami. Funkcje przeglądarki, których dotyczy nagłówek (kamera, mikrofon, geolokalizacja), nie są używane przez NextApp.</textarea>' +
        '<label>Wygasa</label><input class="input" type="date" name="until" value="2027-02-28" min="2026-12-04" max="' + isoPlus(maxDays) + '"><span class="pj-form-hint">Polityka: wyjątek dla ' + f.sev + ' najwyżej ' + maxDays + ' dni (do ' + F.date(isoPlus(maxDays)) + '). Po wygaśnięciu znalezisko wraca do bramki bezpieczeństwa.</span>' +
        '<label>Środki kompensujące</label><div class="p10-exw-checks">' +
        [['Nagłówek ustawiany na odwrotnym proxy klientów (instrukcja dla administratorów)', true], ['Content-Security-Policy z frame-ancestors już obowiązuje', true], ['Kontrola w skanie ZAP przy każdym kandydacie', true], ['Reguła WAF u klientów z dostępem z internetu', false]].map(function (c, i) { return '<label class="p10-cb"><input type="checkbox" name="m' + i + '"' + (c[1] ? ' checked' : '') + '><span>' + esc(c[0]) + '</span></label>'; }).join('') + '</div>' +
        '<label>Zatwierdzający</label><select class="select" name="approver">' + approvers.map(function (a) { return '<option value="' + a[0] + '"' + (a[0] === 'mk' ? ' selected' : '') + '>' + esc(a[1]) + '</option>'; }).join('') + '</select>' +
        '<span class="pj-form-hint" data-exw-hint>Zatwierdzający musi być inną osobą niż wnioskodawca. Wnioskuje: ' + esc(D.person(me).name) + '.</span></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('send') + 'Wyślij do zatwierdzenia</button>',
      onOpen: function (bd) {
        var sel = bd.querySelector('[name="approver"]'), hint = bd.querySelector('[data-exw-hint]'), ok = bd.querySelector('[data-ok]');
        function check() { var self = sel.value === me; hint.classList.toggle('is-bad', self); hint.textContent = self ? 'Nie możesz zatwierdzić własnego wniosku: wybierz inną osobę.' : 'Zatwierdzający musi być inną osobą niż wnioskodawca. Wnioskuje: ' + D.person(me).name + '.'; ok.disabled = self; }
        sel.addEventListener('change', check);
        ok.addEventListener('click', function () {
          if (sel.value === me) return;
          var until = bd.querySelector('[name="until"]').value, who = D.person(sel.value).name, before = { st: r.state.slice(), note: r.stateNote, pend: r.excPending };
          w.close();
          r.state = ['info', 'wyjątek: czeka']; r.stateNote = 'wniosek do ' + F.date(until) + ', zatwierdza ' + who; r.excPending = true;
          t.update(key); if (t.active() === key) showFinding(key, { tab: 'szczegoly' });
          PJ.toast('Wniosek o wyjątek ' + key + ' wysłany do: ' + who, { undo: function () { r.state = before.st; r.stateNote = before.note; r.excPending = before.pend; t.update(key); } });
        });
      } });
  }
  function isoPlus(days) { var d = new Date((D.time.toMin(D.NOW.slice(0, 10)) + days * 1440) * 60000); return d.toISOString().slice(0, 10); }

  // =============================================================================
  // Scans view: runs of OUR scanners (TentaFlow services or CI mode with the same tool versions)
  // =============================================================================
  var SCANS_TF = [
    { id: 's-tf-osv', project: 'tentaflow', svc: 'vuln-scanner', tool: 'osv-scanner', target: 'Repozytorium tentaflow', ref: 'main @ 7be20d4 · Cargo.lock i package-lock.json', mode: 'svc', at: '2026-12-03T09:20', dur: '58 s', keys: ['F-2014'], dedup: '1 znany odcisk', fmt: 'SARIF', cmd: 'osv-scanner scan source --recursive --format sarif .' },
    { id: 's-tf-opengrep', project: 'tentaflow', svc: 'sast-scanner', tool: 'opengrep', target: 'Repozytorium tentaflow', ref: 'main @ 7be20d4 · reguły organizacji (własne), przypięte', mode: 'ci', at: '2026-12-02T21:10', dur: '4 min 02 s', keys: ['F-2015'], dedup: '1 znany odcisk', fmt: 'SARIF', cmd: 'opengrep scan --config org-rules/ --sarif --output opengrep.sarif .' },
    { id: 's-tf-gitleaks', project: 'tentaflow', svc: 'secret-scanner', tool: 'gitleaks', target: 'Push do main (PR #87)', ref: 'tentaflow/tentaflow', mode: 'ci', at: '2026-12-01T14:05', dur: '6 s', keys: ['F-2016'], dedup: 'wyjątek z uzasadnieniem', fmt: 'SARIF', cmd: 'gitleaks git --report-format sarif --report-path gitleaks.sarif' },
    { id: 's-tf-sbom', project: 'tentaflow', svc: 'sbom-generator', tool: 'syft', also: 'cosign', target: 'SBOM 0.4.0-beta.1', ref: 'paczki wydania tentaflow 0.4.0-beta.1', mode: 'svc', at: '2026-12-02T18:02', dur: '48 s', keys: [], sbom: true, dedup: '-', fmt: 'CycloneDX 1.6', cmd: 'syft dir:./target/release -o cyclonedx-json@1.6 && cosign attest --type cyclonedx' }
  ];
  var SCANS = [
    { id: 's-0310-osv', svc: 'vuln-scanner', tool: 'osv-scanner', target: 'Repozytorium nextapp', ref: 'main @ a3f9c1e · 4 pliki blokad zależności', mode: 'svc', at: '2026-12-03T10:05', dur: '41 s', keys: ['F-1039', 'F-1036'], dedup: '2 znane odciski', fmt: 'SARIF', cmd: 'osv-scanner scan source --recursive --format sarif .' },
    { id: 's-0310-sbom', svc: 'sbom-generator', tool: 'syft', also: 'cosign', target: 'SBOM 2.5.0-rc.2', ref: 'obraz registry.solutio.pl/dcim/nextapp:2.5.0-rc.2', mode: 'svc', at: '2026-12-03T09:48', dur: '1 min 06 s', keys: [], sbom: true, dedup: '-', fmt: 'CycloneDX 1.6, SPDX 3.0.1', cmd: 'syft registry.solutio.pl/dcim/nextapp:2.5.0-rc.2 -o cyclonedx-json@1.6 && cosign attest --type cyclonedx' },
    { id: 's-0306-trivy-243', svc: 'vuln-scanner', tool: 'trivy', target: 'Obraz 2.4.3 (produkcja klientów)', ref: 'codzienne sprawdzanie wydanych wersji', mode: 'svc', at: '2026-12-03T06:20', dur: '1 min 31 s', keys: ['F-1042'], dedup: 'ten sam odcisk co w 2.5.0-rc.2', fmt: 'SARIF', cmd: 'trivy image --format sarif registry.solutio.pl/dcim/nextapp:2.4.3' },
    { id: 's-0306-grype', svc: 'vuln-scanner', tool: 'grype', target: 'SBOM 2.5.0-rc.2', ref: 'CycloneDX 1.6 z generatora SBOM', mode: 'svc', at: '2026-12-03T06:13', dur: '38 s', keys: ['F-1042'], dedup: 'duplikat F-1042 (CVE, pakiet, wersja)', fmt: 'SARIF', cmd: 'grype sbom:nextapp-2.5.0-rc.2.cdx.json -o sarif' },
    { id: 's-0306-trivy', svc: 'vuln-scanner', tool: 'trivy', target: 'Obraz 2.5.0-rc.2', ref: 'sha256:9f2c41d0…e41a', mode: 'svc', at: '2026-12-03T06:12', dur: '1 min 52 s', keys: ['F-1042'], dedup: '1 znany odcisk', fmt: 'SARIF', cmd: 'trivy image --format sarif registry.solutio.pl/dcim/nextapp:2.5.0-rc.2' },
    { id: 's-0222-gitleaks', svc: 'secret-scanner', tool: 'gitleaks', target: 'Repozytorium nextapp, pełna historia', ref: '18 204 commity', mode: 'ci', at: '2026-12-02T22:40', dur: '3 min 10 s', keys: ['F-1044'], dedup: '1 znany odcisk', fmt: 'SARIF', cmd: 'gitleaks git --report-format sarif --log-opts="--all"' },
    { id: 's-0222-opengrep', svc: 'sast-scanner', tool: 'opengrep', target: 'Repozytorium nextapp', ref: 'main @ a3f9c1e · reguły organizacji (własne), przypięte', mode: 'ci', at: '2026-12-02T22:31', dur: '2 min 44 s', keys: [], dedup: '-', fmt: 'SARIF', cmd: 'opengrep scan --config rules/nextapp-2026-11 --sarif' },
    { id: 's-0123-zap', svc: 'dast-scanner', tool: 'OWASP ZAP', target: 'Środowisko test-2.5.0-rc2', ref: 'baseline i OpenAPI (48 endpointów)', mode: 'ci', at: '2026-12-01T23:00', dur: '18 min', keys: ['F-1040', 'F-1031'], dedup: '2 znane odciski', fmt: 'SARIF', cmd: 'zap-api-scan.py -t openapi.yaml -f openapi -r report.sarif' }
  ];
  function servicesHtml() {
    return '<div class="p10-svcs">' + D.securityServices.map(function (s) {
      var on = s.state === 'dziala', node = on ? s.node + ' · ' + (s.variant === 'docker' ? 'Docker' : 'natywnie') : s.optional ? 'opcjonalna · tryb CI' : 'brak usługi · tryb CI';
      return '<div class="p10-svc' + (on ? ' is-on' : '') + '">' + icon(s.icon) + '<span class="cell-2"><span class="cell-title">' + esc(s.label) + '</span><span class="cell-sub">' + esc(s.tools.map(function (x) { return x[0] + ' ' + x[1]; }).join(', ')) + '</span><span class="cell-sub">' + esc(node) + (s.db ? ' · baza ' + F.dt(s.db) : '') + '</span></span></div>';
    }).join('') + '<a class="btn btn-sm p10-svc-add" href="p20-uslugi-bezpieczenstwa.html">' + icon('plus') + 'Zainstaluj brakujące</a></div>' +
      '<div class="p10-svc-note">' + icon('info', 'icon-sm') + ' Znaleziska pochodzą tylko z naszych skanerów: usług TentaFlow albo trybu CI z tymi samymi wersjami narzędzi. Funkcji bezpieczeństwa GitLaba i GitHuba nie używamy; od dostawcy git bierzemy kod, zdarzenia i stan MR.</div>';
  }
  function scanTool(s) { return tv(s.tool) + (s.also ? ' + ' + tv(s.also) : ''); }
  function scanWhere(s) { var x = svc(s.svc); return s.mode === 'svc' ? x.label + ' · ' + x.node + ' · ' + (x.variant === 'docker' ? 'Docker' : 'natywnie') : (s.project === 'tentaflow' ? 'tryb CI · GitHub Actions, token projektu' : 'tryb CI · GitLab, token projektu'); }
  var scanCols = [
    { key: 'tool', label: 'Narzędzie', flex: 170, ideal: 210, grow: 1, pri: 1, sort: function (s) { return s.tool; }, render: function (s) { return '<span class="cell-ico">' + icon(svc(s.svc).icon) + '</span><span class="cell-2"><span class="cell-title p10-small">' + esc(scanTool(s)) + '</span><span class="cell-sub">' + esc(svc(s.svc).label) + '</span></span>'; } },
    { key: 'target', label: 'Cel', flex: 200, ideal: 260, grow: 2, pri: 1, sort: function (s) { return s.target; }, render: function (s) { return '<span class="cell-2"><span class="cell-title p10-small">' + esc(s.target) + '</span><span class="cell-sub">' + esc(s.ref) + '</span></span>'; } },
    { key: 'where', label: 'Gdzie', width: 236, pri: 4, sort: function (s) { return s.mode; }, render: function (s) { return '<span class="p10-where is-' + s.mode + '">' + icon(s.mode === 'svc' ? 'server' : 'pipeline', 'icon-sm') + esc(scanWhere(s)) + '</span>'; } },
    { key: 'at', label: 'Kiedy', width: 104, pri: 2, sort: function (s) { return s.at; }, render: function (s) { return '<span class="cell-2"><span class="cell-title p10-small">' + F.timeOrDt(s.at) + '</span><span class="cell-sub">' + esc(s.dur) + '</span></span>'; } },
    { key: 'result', label: 'Wynik', width: 176, pri: 1, sort: function (s) { return s.keys.length; }, render: function (s) {
      if (s.running) return '<span class="pj-cell-state">' + PJ.st('info busy', 'w toku') + '<span class="pj-progress"><i style="--p:' + (s.p || 0) + '"></i></span></span>';
      if (s.sbom) return PJ.st('ok', D.facts.sbom.total + ' · podpisany', 'shield-check');
      return s.keys.length ? '<span class="p10-keys">' + s.keys.map(function (k) { return '<button class="pj-key" type="button" data-p10-find="' + k + '">' + k + '</button>'; }).join('') + '</span><span class="p10-new">0 nowych</span>' : PJ.st('ok', 'bez znalezisk', 'check');
    } },
    { key: 'dedup', label: 'Deduplikacja', width: 200, pri: 5, sort: false, render: function (s) { return '<span class="p10-small p10-muted">' + esc(s.dedup) + '</span>'; } }
  ];
  var st2 = null;
  function buildScans() {
    var host = q('scans');
    host.innerHTML = servicesHtml() + '<div class="p10-scan-table"></div>';
    st2 = PJ.table(host.querySelector('.p10-scan-table'), { name: 'skany', label: 'Przebiegi skanerów', rows: PROJ === 'tentaflow' ? SCANS_TF : SCANS, columns: scanCols, rowHeight: 52,
      search: function (s) { return scanTool(s) + ' ' + s.target + ' ' + s.ref + ' ' + s.keys.join(' '); }, onOpen: function (s) { scanCtx(s); },
      foot: function (v, all) { var runs = all.filter(function (s) { return !s.sbom; }).length; return '<span><b>' + all.length + '</b> przebiegów (ostatnie 3 dni)</span><span class="pj-sep-dot"></span><span>' + runs + ' skanów, 1 SBOM</span><span class="pj-sep-dot"></span><span>0 nowych znalezisk</span><span class="pj-spacer"></span><span class="pj-muted p10-foot-src">wyniki znormalizowane (SARIF, CycloneDX, SPDX), deduplikacja po odcisku</span>'; } });
  }
  // pinned versions of the tools come from the services (PJ_DATA.securityServices)
  function toolVersion(name) {
    var hit = null;
    D.securityServices.forEach(function (x) { x.tools.forEach(function (t) { if (t[0] === name) hit = t[0] + ' ' + t[1]; }); });
    return hit || name;
  }
  function scanCtx(s) {
    var x = svc(s.svc), tl = tool(s.tool);
    st2.activate(s.id, { open: false });
    PJ.ctx({ type: 'Przebieg skanera', icon: x.icon, key: F.timeOrDt(s.at), title: scanTool(s) + ' · ' + s.target, menu: [{ label: 'Uruchom ponownie', icon: 'refresh', run: function () { runScan(s.tool, s.target); } }, { label: 'Pobierz wynik (' + s.fmt + ')', icon: 'download', run: function () { PJ.toast('Pobieranie wyniku ' + s.id + ' (' + s.fmt + ')'); } }, { label: 'Kopiuj polecenie', icon: 'copy', run: function () { PJ.copy(s.cmd, 'Polecenie skopiowane'); } }],
      sub: s.running ? PJ.st('info busy', 'w toku') : PJ.st('ok', 'zakończony'), tabs: [{ id: 'przebieg', label: 'Przebieg', render: function () {
        return '<dl class="pj-props"><dt>Narzędzie</dt><dd>' + esc(scanTool(s)) + '</dd><dt>Wersja</dt><dd>' + esc(toolVersion(s.tool)) + ', przypięta w paczce wydania TentaFlow, suma SHA-256 sprawdzona przy instalacji</dd><dt>Gdzie</dt><dd>' + esc(scanWhere(s)) + '</dd>' +
          '<dt>Cel</dt><dd>' + esc(s.target) + '<span class="pj-muted">' + esc(s.ref) + '</span></dd><dt>Start</dt><dd>' + F.dt(s.at) + ' · ' + esc(s.dur) + '</dd><dt>Wynik</dt><dd>' + esc(s.fmt) + '</dd><dt>Deduplikacja</dt><dd>' + esc(s.dedup) + '</dd></dl>' +
          '<section><div class="pj-sec-title">' + icon('terminal') + 'Polecenie</div><code class="p10-ev-cmd">' + esc(s.cmd) + '</code></section>' +
          (s.keys.length ? '<section><div class="pj-sec-title">' + icon('shield') + 'Znaleziska<span class="n">' + s.keys.length + '</span></div>' + s.keys.map(function (k) { return PJ.rowHtml('finding:' + k); }).join('') + '</section>' : '') +
          '<div class="pj-box"><div class="pj-box-title">' + icon('info') + (s.mode === 'svc' ? 'Usługa TentaFlow' : 'Tryb CI') + '</div><div class="pj-box-text">' + (s.mode === 'svc' ? 'Skan wykonała usługa ' + esc(x.label) + ' na węźle ' + esc(x.node) + '; kod nie opuścił organizacji, kopia usunięta po skanie.' : 'Pipeline GitLab uruchomił ' + esc(tl ? tl.name + ' ' + tl.ver : s.tool) + ' i wysłał wynik tokenem projektu. Usługa ' + esc(x.label) + ' nie jest jeszcze zainstalowana.') + '</div>' +
          (s.mode === 'ci' ? '<div class="pj-box-acts"><a class="btn btn-sm" href="p20-uslugi-bezpieczenstwa.html">' + icon('plus') + 'Zainstaluj usługę</a></div>' : '') + '</div>';
      } }] });
  }
  var running = 0;
  function runScan(toolName, target) {
    if (view !== 'skany') setView('skany');
    var x = tool(toolName), id = 's-run-' + (++running);
    var row = { id: id, svc: x.svc.id, tool: toolName, target: target, ref: 'zlecone z ekranu Znaleziska · ' + D.person(me).name, mode: x.svc.state === 'dziala' ? 'svc' : 'ci', at: D.NOW, dur: 'w toku', keys: [], dedup: '-', fmt: 'SARIF', cmd: toolName + ' (zadanie skanu ' + id + ')', running: true, p: 0 };
    st2.addRows([row], { top: true, flash: true });
    var reduce = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    var timer = setInterval(function () {
      row.p = Math.min(1, row.p + (reduce ? 1 : 0.2));
      if (row.p >= 1) { clearInterval(timer); row.running = false; row.dur = '52 s'; row.dedup = toolName === 'trivy' ? '1 znany odcisk' : '-'; if (toolName === 'trivy') row.keys = ['F-1042']; PJ.toast('Skan zakończony: ' + tv(toolName) + ', 0 nowych znalezisk', { tone: 'info' }); }
      st2.update(id);
    }, reduce ? 50 : 600);
    PJ.toast('Zlecono skan: ' + tv(toolName) + ' · ' + target + (row.mode === 'ci' ? ' (tryb CI: pipeline GitLab)' : ' (usługa ' + x.svc.label + ', ' + x.svc.node + ')'));
  }
  PJ.registerMenu('p10-scan', function () {
    return [{ header: 'Uruchom skan NextApp' }, { label: 'Obraz 2.5.0-rc.2 · trivy', icon: 'shield', end: tool('trivy').ver, run: function () { runScan('trivy', 'Obraz 2.5.0-rc.2'); } },
      { label: 'Zależności main · osv-scanner', icon: 'package', end: tool('osv-scanner').ver, run: function () { runScan('osv-scanner', 'Repozytorium nextapp'); } },
      { label: 'Sekrety, pełna historia · gitleaks', icon: 'key', end: 'tryb CI', run: function () { runScan('gitleaks', 'Repozytorium nextapp, pełna historia'); } },
      { label: 'Analiza kodu · opengrep', icon: 'file-code', end: 'tryb CI', run: function () { runScan('opengrep', 'Repozytorium nextapp'); } },
      { label: 'Aplikacja test-2.5.0-rc2 · ZAP', icon: 'globe', end: 'tryb CI', run: function () { runScan('OWASP ZAP', 'Środowisko test-2.5.0-rc2'); } },
      { sep: true }, { label: 'Dodaj znalezisko ręcznie…', icon: 'plus', run: manualWindow }, { note: 'Skan na produkcji klienta tylko za jego zgodą. Brakujące usługi: Serwisy → Bezpieczeństwo.' }];
  });
  // a finding from a pentest or a report enters by hand: source, component, severity with CVSS, lines and the evidence
  var manualSeq = 1045;
  function manualWindow() {
    var lines = D.linesOf(PROJ).map(function (l) { return l.id; });
    var body = '<div class="pj-form"><label>Tytuł</label><input class="input" name="title" value="Brak limitu prób logowania w API v3 (pentest)" autofocus>' +
      '<label>Źródło</label><select class="select" name="source"><option>Pentest 2.5 (SecureLab)</option><option>Zgłoszenie klienta</option><option>Zgłoszenie badacza (CVD)</option><option>Przegląd kodu</option></select>' +
      '<label>Komponent</label><input class="input" name="component" value="NextApp API logowania">' +
      '<label>Ważność</label><select class="select" name="sev"><option>Critical</option><option>High</option><option selected>Medium</option><option>Low</option></select>' +
      '<label>CVSS 3.1</label><input class="input" name="cvss" value="5,3">' +
      '<label>Linie</label><div class="p10-man-lines">' + lines.map(function (l) { return '<label class="p10-check"><input type="checkbox" name="line" value="' + l + '" checked> ' + l + '</label>'; }).join('') + '</div>' +
      '<label>Dowód</label><textarea class="textarea" name="proof" rows="3">Raport SecureLab, krok 4.2: 500 prób logowania w 60 s bez blokady konta i bez opóźnienia.</textarea>' +
      '<span class="pj-form-hint">Termin naprawy wynika z ważności (polityka). Znalezisko poufne, jeśli dotyczy aktywnie wykorzystywanej podatności: wtedy zakładasz sprawę PSIRT.</span></div>';
    var w = PJ.window({ title: 'Nowe znalezisko', icon: 'shield', body: body, foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p10-man>' + icon('plus') + 'Dodaj znalezisko</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p10-man]').addEventListener('click', function () {
          var v = function (n) { return bd.querySelector('[name="' + n + '"]').value.trim(); };
          var key = 'F-' + (manualSeq++), f = { key: key, kind: 'finding', project: PROJ, title: v('title') || 'Znalezisko', source: v('source'), sev: v('sev'), cvss: parseFloat(v('cvss').replace(',', '.')) || 0, component: v('component'),
            lines: Array.prototype.slice.call(bd.querySelectorAll('[name="line"]:checked')).map(function (x) { return x.value; }), state: 'do triage', proof: v('proof'), due: v('sev') === 'Medium' ? '2027-01-15' : '2026-12-31' };
          w.close();
          FINDINGS.push(f); D.addedFindings.push(f);
          var row = { id: key, f: f, m: { found: D.NOW, origin: f.source + ' (wpis ręczny)', kind: 'manual', icon: 'user' }, state: ['warn', 'do triage'] };
          META[key] = row.m;
          t.setRows([row].concat(t.all())); renderKpis(); showFinding(key);
          PJ.toast('Dodano znalezisko ' + key + ' (' + f.sev + ', ' + f.source + ')', { undo: function () { FINDINGS.splice(FINDINGS.indexOf(f), 1); D.addedFindings.splice(D.addedFindings.indexOf(f), 1); t.setRows(t.all().filter(function (x) { return x.id !== key; })); renderKpis(); PJ.ctx(null); } });
        });
      } });
  }

  // =============================================================================
  // View switch, events
  // =============================================================================
  var view = 'znaleziska';
  function setView(v) {
    view = v;
    q('view').querySelectorAll('[data-view]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === v); });
    q('findings').hidden = v !== 'znaleziska'; q('kpis').hidden = v !== 'znaleziska'; q('chips').hidden = v !== 'znaleziska'; q('cols').hidden = v !== 'znaleziska';
    q('scans').hidden = v !== 'skany';
    q('search').placeholder = v === 'skany' ? 'Szukaj przebiegu' : 'Szukaj znaleziska';
    q('search').value = '';
    if (v === 'skany' && !st2) buildScans();
    (v === 'skany' ? st2 : t).setSearch('');
    (v === 'skany' ? st2 : t).fit();
    PJ.ui.set('view', v);
  }
  doc.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-view], [data-p10-act], [data-p10-vex], [data-p10-find], [data-p10="cols"]');
    if (!b || !doc.querySelector('.app').contains(b)) return;
    if (b.hasAttribute('data-view')) { setView(b.getAttribute('data-view')); return; }
    if (b.getAttribute('data-p10') === 'cols') { t.columnsMenu(b); return; }
    if (b.hasAttribute('data-p10-find')) { setView('znaleziska'); showFinding(b.getAttribute('data-p10-find')); return; }
    var key = b.getAttribute('data-ref'), act = b.getAttribute('data-p10-act');
    if (b.hasAttribute('data-p10-vex')) { decide(key, b.getAttribute('data-p10-vex')); return; }
    if (act === 'gate' || act === 'vex') showFinding('F-1042', { tab: 'vex' });
    else if (act === 'ask-jm') PJ.toast('Prośba o decyzję VEX ' + key + ' wysłana do Joanny Mazur (Security / PSO)', { undo: function () {} });
    else if (act === 'task') taskWindow(key);
    else if (act === 'exception') exceptionWindow(key);
    else if (act === 'clear') { chips.clear(); t.setFilter(filterFn({})); }
  });
  function decide(key, how) {
    var f = D.finding(key), r = t.row(key), before = r.state.slice();
    f.vex.decision = how === 'accept' ? 'accepted' : 'rejected';
    r.state = how === 'accept' ? ['ok', 'not_affected (VEX)'] : ['warn', 'triage'];
    t.update(key); showFinding(key, { tab: 'vex' });
    PJ.toast(how === 'accept' ? 'VEX ' + key + ' przyjęty; bramka bezpieczeństwa 2.5.0 przeliczona' : 'Propozycja odrzucona; ' + key + ' wraca do triage', { undo: function () { f.vex.decision = null; r.state = before; t.update(key); showFinding(key, { tab: 'vex' }); } });
  }


  PJ.on('project', function (p) {
    if (p.id === 'nextapp') { t.setRows(rows); return; }
    t.setRows([]); PJ.ctx(null);
    PJ.toast('Znaleziska projektu ' + p.name + ': brak otwartych w tym zestawie mockupów', { tone: 'info' });
  });

  // =============================================================================
  // Scenes
  // =============================================================================
  renderKpis();
  var wide = PJ.bp() === 'wide';
  if (sc.scene === 'skany') { setView('skany'); scanCtx(PROJ === 'tentaflow' ? SCANS_TF[0] : SCANS[4]); if (!wide) PJ.toggleCtx(false); }
  else {
    setView('znaleziska');
    if (sc.scene === 'wyjatek') { showFinding('F-1040', { tab: 'szczegoly', open: wide }); exceptionWindow('F-1040'); }
    else if (sc.scene === 'reczne') manualWindow();
    else showFinding('F-1042', { tab: 'vex', open: wide });
  }
})();
