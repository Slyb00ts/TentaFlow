// ===== File: p08.js - P08 Wydania: support lines of NextApp, the selected release with SSDLC phases and gates, git vs plan, backports, candidate, installations, changelog =====
// Left column: the support lines of the product of the panel (NextApp 2.5 / 2.4 / 2.3; TentaFlow 0.4 on GitHub) with their releases
// and end of support. Right: the selected release (2.5.0 by default,
// 2.4.4 in the scene "lata"). Toolbar view switch: Przegląd | Changelog (scene "changelog"). Story numbers come from PJ_DATA.
// Lifecycle scenes: nowe-wydanie (type, line, scope from git and plan, procedure "Wydanie"), nowa-linia (support date with justification,
// at least 5 years, information at purchase), koniec-wsparcia (line 2.3 in the shared effects window), anuluj (2.4.4 before publication).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  function q(n) { return doc.querySelector('[data-p08="' + n + '"]'); }
  var linesEl = q('lines'), mainEl = q('main'), viewEl = q('view'), searchEl = q('search');
  var NOW_MIN = D.time.toMin(D.NOW.slice(0, 10));
  function daysTo(iso) { return Math.round((D.time.toMin(iso.slice(0, 10)) - NOW_MIN) / 1440); }
  function inDays(iso) { var d = daysTo(iso); return d === 0 ? 'dziś' : d === 1 ? 'jutro' : d > 0 ? 'za ' + d + ' ' + PJ.plural(d, 'dzień', 'dni', 'dni') : d + ' dni temu'; }
  function taskLink(k) { return '<button class="pj-key p08-tk" type="button" data-open-tab="task:' + k + '" data-peek="task:' + k + '">' + k + '</button>'; }

  // =============================================================================
  // Release content of this screen (derived from PJ_DATA where the story has it)
  // =============================================================================
  var round250 = D.testRounds.filter(function (r) { return r.id === 'tr-250rc2'; })[0];
  var executed = Math.floor((round250.passed + round250.failed + round250.blocked) / round250.total * 100);
  var GATE_ST = { ok: ['ok', 'spełniona', 'check-circle'], czeka: ['warn', 'czeka', 'hourglass'], 'w-toku': ['info', 'w toku', 'circle-dot'], szkic: ['muted', 'szkic', 'edit'] };
  var PHASE_ST = { ok: ['ok', 'gotowe'], 'w-toku': ['info', 'w toku'], czeka: ['warn', 'czeka'], trwa: ['accent', 'trwa'] };
  var BACKPORT_ST = { scalone: ['ok', 'scalone'], review: ['info', 'w review'], testy: ['info', 'w testach'], 'w-toku': ['warn', 'w toku'], 'do-zrobienia': ['muted', 'do zrobienia'], wydane: ['ok', 'wydane'], '-': ['muted', 'nie dotyczy'] };
  // NA-222 has no backport map in the story: merged to main and to release/2.4, the 2.3 line is not affected
  var BACKPORT_EXTRA = { 'NA-222': { '2.5': 'scalone', '2.4': 'scalone', '2.3': '-' } };
  function backportOf(k) { var t = D.task(k); return (t && t.backport) || BACKPORT_EXTRA[k] || {}; }

  var REL = {
    '2.5.0': {
      phases: D.cra.ssdlc,
      cand: { tag: '2.5.0-rc.2', built: '2026-11-30T16:40', by: 'jw', commit: 'a3f9c1e', env: 'test-2.5.0-rc2', round: 'tr-250rc2' },
      both: ['NA-231', 'NA-219', 'NA-222', 'NA-225', 'NA-218', 'NA-217', 'NA-216'],
      planOnly: [['NA-228', 'MR !479 otwarte, pipeline czerwony (e2e-tablica)'], ['NA-224', 'MR !482 czeka na review MN'], ['NA-220', 'do zrobienia; zamyka F-1039'], ['NA-227', 'MR !478 czeka na review KD']],
      gitOnly: [{ sha: '5e1d2a7', title: 'Podbicie Chart.js 4.4.0 → 4.4.1', who: 'mn', note: 'commit bez klucza zadania' }, { sha: 'c81f09b', title: 'NA-229: filtr urządzeń po strefie zasilania (część 1)', who: 'ps', key: 'NA-229', note: 'zadanie spoza planu 2.5.0' }],
      backports: ['NA-231', 'NA-219', 'NA-222'],
      installs: [
        ['i-ec-test', '2.5.0', 'w dniu wydania (środowisko testowe klienta)'],
        ['i-ec-prod', '2.5.0', 'w oknie serwisowym przed go-live Wdrożenia DCIM 12.01.2027'],
        ['i-sw-prod', '2.4.4', 'zostaje na linii 2.4 (wsparcie do 30.06.2029); 2.5.0 w ofercie'],
        ['i-wm-prod', '2.3.10', 'linia 2.3 kończy wsparcie 31.12; bezpłatne przejście na 2.4 lub 2.5']
      ]
    },
    '2.4.4': {
      phases: [{ id: 'wymagania', label: 'Wymagania', state: 'ok' }, { id: 'projekt', label: 'Projekt', state: 'ok' }, { id: 'implementacja', label: 'Implementacja', state: 'w-toku', note: 'backport NA-231 w review (MR !481)' },
        { id: 'weryfikacja', label: 'Weryfikacja', state: 'czeka', note: 'runda 2.4.4 od 07.12' }, { id: 'wydanie', label: 'Wydanie', state: 'czeka' }, { id: 'utrzymanie', label: 'Utrzymanie', state: 'trwa' }],
      cand: { tag: '2.4.4-rc.1', built: null, by: 'jw', commit: null, env: 'test-2.4.4', round: 'tr-244', note: 'kandydat po scaleniu MR !481' },
      both: ['NA-222', 'NA-219'],
      planOnly: [['NA-231', 'MR !481 do release/2.4 w review MN, termin wewnętrzny 04.12'], ['NA-220', 'do zrobienia; zamyka F-1039 w linii 2.4']],
      gitOnly: [{ sha: '9b3e4d0', title: 'NA-215: literówka w oknie Procedury zmiany', who: 'mn', key: 'NA-215', note: 'cherry-pick spoza planu 2.4.4' }],
      backports: ['NA-231', 'NA-219', 'NA-222'],
      installs: [
        ['i-ec-prod', '2.4.4', 'po wydaniu 10.12; rozwiązuje EC-118 (import OPC)', 'ticket:EC-118/resolve'],
        ['i-sw-prod', '2.4.4', 'po wydaniu 10.12; poprawka SEC-2026-014 dla linii 2.4']
      ],
      warn: true
    },
    '2.3.10': {
      phases: [{ id: 'wymagania', label: 'Wymagania', state: 'ok' }, { id: 'projekt', label: 'Projekt', state: 'ok' }, { id: 'implementacja', label: 'Implementacja', state: 'w-toku', note: 'backport SEC-2026-014 w toku' },
        { id: 'weryfikacja', label: 'Weryfikacja', state: 'czeka' }, { id: 'wydanie', label: 'Wydanie', state: 'czeka' }, { id: 'utrzymanie', label: 'Utrzymanie', state: 'trwa', note: 'do 31.12.2026' }],
      gates: [{ id: 'regresja', label: 'Testy regresji', state: 'czeka', note: 'po scaleniu backportu' }, { id: 'bezpieczenstwo', label: 'Bezpieczeństwo', state: 'czeka', note: 'poprawka SEC-2026-014 w toku' },
        { id: 'changelog', label: 'Changelog', state: 'szkic', note: 'treść po końcu embargo advisory' }, { id: 'dokumentacja', label: 'Dokumentacja', state: 'ok', note: 'notatka wydania bezpieczeństwa' }, { id: 'zatwierdzenie', label: 'Zatwierdzenie RM', state: 'czeka', note: '' }],
      cand: null,
      both: [],
      planOnly: [['NA-219', 'backport do release/2.3 w toku (PS)'], ['NA-231', 'backport do 2.3 do zrobienia']],
      gitOnly: [],
      backports: ['NA-219', 'NA-231'],
      installs: [['i-wm-prod', '2.3.10', 'aktualizacja bezpieczeństwa do 14.12; potem bezpłatne przejście na 2.4']],
      embargo: true
    }
  };
  // TentaFlow (GitHub, Kanban): line 0.4 in the beta channel; no customer installations are tracked for a self-hosted beta
  REL['0.4.0-beta.2'] = {
    phases: [{ id: 'wymagania', label: 'Wymagania', state: 'ok' }, { id: 'projekt', label: 'Projekt', state: 'ok' }, { id: 'implementacja', label: 'Implementacja', state: 'w-toku', note: 'PR #88 i PR #86 otwarte' },
      { id: 'weryfikacja', label: 'Weryfikacja', state: 'w-toku', note: 'CI GitHub Actions, testy e2e' }, { id: 'wydanie', label: 'Wydanie', state: 'czeka' }, { id: 'utrzymanie', label: 'Utrzymanie', state: 'trwa', note: 'kanał beta' }],
    cand: null, both: ['TF-137'], planOnly: [['TF-142', 'PR #88 czeka na review PS'], ['TF-139', 'PR #86: testy e2e czerwone']], gitOnly: [], backports: [], installs: [], github: true
  };
  function relData(v) { return REL[v] || null; }
  // Lifecycle state kept by this screen: releases and lines created here (scenes nowe-wydanie, nowa-linia), cancelled releases,
  // announced end of support and extended support dates. The story data in PJ_DATA stays untouched.
  var LOCAL_REL = {}, LOCAL_LINES = [], addedRel = {}, cancelled = {}, lineOver = {};
  function rel(v) { return D.release(v) || LOCAL_REL[v] || null; }
  var PRODUCT = PJ.project().id === 'tentaflow' ? 'tentaflow' : 'nextapp';
  function productLines() { return LOCAL_LINES.filter(function (l) { return l.product === PRODUCT; }).concat(D.lines.filter(function (l) { return l.product === PRODUCT; })); }
  function lineById(id) { return productLines().filter(function (l) { return l.id === id; })[0] || D.lines.filter(function (l) { return l.id === id; })[0]; }
  function lineReleases(l) { return l.releases.concat(addedRel[l.id] || []); }
  function supportToOf(l) { return (lineOver[l.id] && lineOver[l.id].supportTo) || l.supportTo; }
  function installsOnLine(id) { return D.installs.filter(function (i) { return i.version.indexOf(id + '.') === 0; }); }
  function contractsOnLine(id) { return D.contracts.filter(function (c) { return c.service && c.service.products.some(function (p) { return p[0] === 'nextapp' && p[1] === id; }); }); }
  function addYears(iso, n) { return (+iso.slice(0, 4) + n) + iso.slice(4); }
  function fullDate(iso) { var p = iso.slice(0, 10).split('-'); return p[2] + '.' + p[1] + '.' + p[0]; }
  function lastDayOfMonth(ym) { var y = +ym.slice(0, 4), m = +ym.slice(5, 7); return ym + '-' + String(new Date(Date.UTC(y, m, 0)).getUTCDate()).padStart(2, '0'); }
  function monthYear(iso) { return iso.slice(5, 7) + '.' + iso.slice(0, 4); }
  function gatesOf(v) { var r = rel(v), x = relData(v); return (x && x.gates) || (r && r.gates) || []; }
  // gate states changed on this screen (approval of the changelog by the PM)
  var gateOverride = {};
  function gateState(v, g) { return gateOverride[v + ':' + g.id] || g.state; }

  // =============================================================================
  // Left column: support lines
  // =============================================================================
  var LINE_ST = { stabilizacja: 'info', wspierana: 'ok', 'koniec wsparcia': 'warn', planowana: 'accent' };
  var DEFAULT_REL = PRODUCT === 'tentaflow' ? '0.4.0-beta.2' : '2.5.0';
  var current = sc.scene === 'lata' ? '2.4.4' : DEFAULT_REL;
  function relRow(v) {
    var r = rel(v), sub, tone;
    if (cancelled[v]) { sub = 'anulowane ' + F.date(cancelled[v].at); tone = 'muted'; }
    else if (r.state === 'wydane') { sub = 'wydane ' + F.date(r.released) + (D.installs.some(function (i) { return i.version === v; }) ? ' · u klientów' : ''); tone = 'ok'; }
    else { sub = (r.candidate ? r.candidate.replace(v + '-', '') + ' · ' : '') + 'planowane ' + F.date(r.planned); tone = r.state === 'stabilizacja' ? 'info' : 'warn'; }
    var waiting = cancelled[v] ? 0 : gatesOf(v).filter(function (g) { return gateState(v, g) === 'czeka'; }).length;
    return '<button class="p08-rel-row' + (v === current ? ' is-active' : '') + (cancelled[v] ? ' is-cancelled' : '') + '" type="button" data-rel="' + v + '">' +
      '<span class="p08-rel-v">' + esc(v) + '</span><span class="p08-rel-txt"><span class="p08-rel-type">' + esc(r.type) + '</span><span class="p08-rel-sub">' + esc(sub) + '</span></span>' +
      (cancelled[v] ? icon('x-circle', 'p08-rel-x') : r.state === 'wydane' ? icon('check', 'p08-rel-ok') : waiting ? '<span class="p08-dot is-' + tone + '" data-tip="' + waiting + ' ' + PJ.plural(waiting, 'bramka czeka', 'bramki czekają', 'bramek czeka') + '"></span>' : '<span class="p08-dot is-' + tone + '"></span>') + '</button>';
  }
  function supportText(l) {
    var to = supportToOf(l);
    if (!to) return 'okres wsparcia ' + esc(l.supportNote || 'nie zadeklarowany');
    return 'wsparcie do ' + (l.local ? monthYear(to) : F.date(to)) + ' · ' + inDays(to).replace('za ', 'jeszcze ').replace(/(\d+) dni$/, function (m, n) { var y = Math.floor(n / 365); return y >= 1 ? 'ok. ' + y + ' ' + PJ.plural(y, 'rok', 'lata', 'lat') : n + ' dni'; }) + (lineOver[l.id] && lineOver[l.id].supportTo ? ' · przedłużone' : '');
  }
  function renderLines() {
    var lines = productLines();
    linesEl.innerHTML = '<div class="p08-lines-head"><span>Linie wsparcia</span><span class="pj-muted">' + lines.length + '</span><span class="pj-spacer"></span>' +
      (PRODUCT === 'nextapp' ? '<button class="pj-icon-btn is-sm" type="button" data-menu="p08-new" aria-label="Nowe wydanie albo linia" data-tip="Nowe wydanie albo linia wsparcia" aria-haspopup="menu">' + icon('plus') + '</button>' : '') + '</div>' + lines.map(function (l) {
      var end = l.id === '2.3', ann = lineOver[l.id] && lineOver[l.id].announced;
      var foot = end ? '<div class="p08-line-alert' + (ann ? ' is-done' : '') + '">' + icon(ann ? 'check-circle' : 'alert') + '<span>' +
          (ann ? 'koniec wsparcia ' + fullDate(l.supportTo) + ' ogłoszony ' + F.date(ann.at) + '; komunikat wysłany: ' + esc(ann.notified.join(', ')) + '. Zostało <b data-bind="lines.l23DaysLeft">' + D.facts.lines.l23DaysLeft + '</b> dni.'
            : 'koniec wsparcia za <b data-bind="lines.l23DaysLeft">' + D.facts.lines.l23DaysLeft + '</b> dni, <b data-bind="lines.l23Clients">' + D.facts.lines.l23Clients + '</b> klient na 2.3.9' +
              '<button class="pj-link p08-line-act" type="button" data-p08-act="end-line" data-line-id="' + l.id + '">Zakończ wsparcie…</button>') + '</span></div>'
        : '<div class="p08-line-support">' + supportText(l) + '</div>';
      var list = lineReleases(l);
      return '<section class="p08-line' + (end ? ' is-ending' : '') + (l.local ? ' is-new' : '') + '" data-line="' + l.id + '"><header class="p08-line-head"><button class="p08-line-title" type="button" data-line-open="' + l.id + '"><b>' + l.id + '</b>' + PJ.st(LINE_ST[l.state] || 'muted', l.state) + '</button>' +
        '<button class="pj-icon-btn is-sm" type="button" data-menu="p08-line" data-ref="' + l.id + '" aria-label="Więcej akcji linii ' + l.id + '" aria-haspopup="menu">' + icon('more') + '</button></header>' +
        (list.length ? list.slice().reverse().map(relRow).join('') : '<button class="p08-rel-empty" type="button" data-p08-act="new-rel" data-line-id="' + l.id + '">' + icon('plus') + 'Pierwsze wydanie linii ' + esc(l.id) + '</button>') + foot + '</section>';
    }).join('') + '<div class="p08-lines-note">Polityka organizacji i zobowiązania umowne: w okresie wsparcia łatamy najnowszą wersję, jeśli przejście na nią jest bezpłatne (wzorem CRA art. 13 ust. 10). Pełne wymagania CRA dotyczą wydań wprowadzonych od 11.12.2027 (art. 69 ust. 2); wszystkie wydania, także po końcu wsparcia, objęte są zgłoszeniami z art. 14 (art. 69 ust. 3).</div>';
    PJ.hydrate(linesEl);
  }

  // =============================================================================
  // Right: the selected release
  // =============================================================================
  function phasesHtml(v) {
    var x = relData(v), list = x ? x.phases : [];
    var gates = gatesOf(v);
    return '<section class="p08-flow" aria-label="Fazy SSDLC i bramki">' +
      '<div class="p08-sec-title">' + icon('workflow') + '<span>Fazy SSDLC i bramki wydania</span><span class="pj-spacer"></span><button class="pj-link" type="button" data-proc-open="wydanie:bramka-bezpieczenstwa" data-proc-due="' + (rel(v).planned || '') + '">' + icon('workflow', 'icon-sm') + ' Procedura Wydanie</button></div>' +
      '<ol class="p08-phases">' + list.map(function (p, i) {
        var s = PHASE_ST[p.state] || ['muted', p.state];
        return '<li><button class="p08-phase is-' + s[0] + (p.id === 'wydanie' ? ' is-gates' : '') + '" type="button" data-phase="' + p.id + '"><span class="p08-phase-n">' + (p.state === 'ok' ? icon('check') : i + 1) + '</span><span class="p08-phase-txt"><b>' + esc(p.label) + '</b><span>' + esc(p.note || s[1]) + '</span></span></button></li>';
      }).join('') + '</ol>' +
      (gates.length ? '<div class="p08-gates-wrap"><span class="p08-gates-label">Bramki fazy Wydanie</span><div class="p08-gates">' + gates.map(function (g) {
        var st = gateState(v, g), s = GATE_ST[st];
        var note = g.id === 'regresja' && v === '2.5.0' ? 'runda 2.5.0-rc.2: ' + executed + '% wykonane' : g.note;
        if (g.id === 'changelog' && st === 'ok') note = 'zatwierdzony przez PM';
        var blocker = g.id === 'bezpieczenstwo' && st === 'czeka' && v === '2.5.0';
        return '<button class="p08-gate is-' + s[0] + (blocker ? ' is-blocker' : '') + '" type="button" data-gate="' + g.id + '">' + icon(s[2]) + '<span class="p08-gate-txt"><b>' + esc(g.label) + '</b><span>' + (blocker ? '1 High bez decyzji · <span class="pj-key">' + esc(D.facts.security.gateBlocker) + '</span>' : esc(note || s[1])) + '</span></span></button>';
      }).join('') + '</div></div>' : '') + '</section>';
  }
  function factsHtml(v) {
    var r = rel(v), x = relData(v), gates = gatesOf(v);
    var ok = gates.filter(function (g) { return gateState(v, g) === 'ok'; }).length;
    var tasks = x ? x.both.length + x.planOnly.length : 0, diff = x ? x.planOnly.length + x.gitOnly.length : 0;
    var cells = [
      ['Wydanie', r.planned ? F.date(r.planned) : F.date(r.released), r.planned ? 'planowane, ' + inDays(r.planned) : 'wydane'],
      ['Bramki', ok + '<small> z ' + gates.length + '</small>', gates.length - ok ? (gates.length - ok) + ' do spełnienia' : 'wszystkie spełnione', ok < gates.length ? 'is-warn' : 'is-ok'],
      ['Zawartość', String(tasks), PJ.plural(tasks, 'zadanie', 'zadania', 'zadań') + ' w planie'],
      ['Git kontra plan', String(diff), diff ? PJ.plural(diff, 'rozbieżność', 'rozbieżności', 'rozbieżności') + ' do wyjaśnienia' : 'zgodne', diff ? 'is-warn' : 'is-ok']
    ];
    if (v === '2.5.0') cells.splice(2, 0, ['Runda testów', executed + '<small>%</small>', 'wykonano · ' + round250.passed + ' zdanych, ' + round250.failed + ' niezdanych']);
    return '<div class="p08-facts">' + cells.map(function (c) { return '<div class="p08-fact ' + (c[3] || '') + '"><span class="p08-fact-l">' + esc(c[0]) + '</span><span class="p08-fact-v">' + c[1] + '</span><span class="p08-fact-s">' + esc(c[2]) + '</span></div>'; }).join('') + '</div>';
  }
  function taskItem(k, note, tone) {
    var t = D.task(k);
    if (!t) return '';
    return '<div class="p08-item" data-find="' + esc(k + ' ' + t.title + ' ' + (note || '')) + '"><button class="p08-item-main" type="button" data-entity="task:' + k + '" data-peek="task:' + k + '"><span class="pj-type-dot" data-t="' + t.type + '" data-tip="' + esc(D.typeLabel[t.type]) + '"></span>' +
      '<span class="cell-2"><span class="cell-title">' + esc(t.title) + (t.conf ? ' ' + icon('lock', 'p08-lock') : '') + '</span><span class="cell-sub"><span class="pj-key">' + k + '</span>' + (note ? ' · <span class="' + (tone ? 'p08-' + tone : '') + '">' + esc(note) + '</span>' : '') + '</span></span></button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="item" data-ref="task:' + k + '" aria-label="Więcej akcji ' + k + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function gitItem(g) {
    return '<div class="p08-item" data-find="' + esc(g.sha + ' ' + g.title + ' ' + g.note) + '"><span class="p08-item-main is-static"><span class="cell-ico">' + icon('git-commit') + '</span><span class="cell-2"><span class="cell-title">' + esc(g.title) + '</span><span class="cell-sub"><span class="pj-key">' + g.sha + '</span> · ' + esc(D.person(g.who).name) + ' · <span class="p08-warn">' + esc(g.note) + '</span></span></span></span>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p08-git" data-ref="' + g.sha + '" aria-label="Akcje commitu ' + g.sha + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function findingItem(k) {
    var f = D.finding(k);
    return '<div class="p08-item" data-find="' + esc(k + ' ' + f.title) + '"><button class="p08-item-main" type="button" data-entity="finding:' + k + '"><span class="pj-type-dot" data-t="security" data-tip="Znalezisko"></span>' +
      '<span class="cell-2"><span class="cell-title">' + esc(f.title) + '</span><span class="cell-sub"><span class="pj-key">' + k + '</span> · ' + esc(f.sev) + ' · <span class="p08-warn">poprawka do zaplanowania</span></span></span></button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="item" data-ref="finding:' + k + '" aria-label="Więcej akcji ' + k + '" aria-haspopup="menu">' + icon('more') + '</button></div>';
  }
  function contentHtml(v) {
    var x = relData(v);
    if (!x) return '';
    function col(title, ic, tone, items, empty, tip) {
      return '<div class="p08-col is-' + tone + '"><div class="p08-col-head">' + icon(ic) + '<b>' + esc(title) + '</b><span class="pj-panel-count">' + items.length + '</span>' + (tip ? '<span class="p08-help" data-tip="' + esc(tip) + '" data-tip-wide>' + icon('info') + '</span>' : '') + '</div>' +
        '<div class="p08-col-body">' + (items.length ? items.join('') : '<div class="p08-col-empty">' + esc(empty) + '</div>') + '</div></div>';
    }
    var branch = v === '2.5.0' ? 'release/2.5 @ a3f9c1e' : v === '2.4.4' ? 'release/2.4 @ 7d2c915' : x.github ? 'main @ 7be20d4' : x.local ? x.branch : 'release/2.3 @ 4f80a6b';
    return '<section class="p08-sec"><div class="p08-sec-title">' + icon('diff') + '<span>Zawartość: git kontra plan</span><span class="pj-muted p08-sec-meta">porównanie z <span class="pj-key">' + branch + '</span> · zdarzenia ' + (x.github ? 'GitHub' : 'GitLab') + ' 10:29</span><span class="pj-spacer"></span>' +
      '<button class="pj-link" type="button" data-p08-act="compare">' + icon('refresh', 'icon-sm') + ' Porównaj ponownie</button></div>' +
      '<div class="p08-cols">' +
      col('W planie i w git', 'check-circle', 'ok', x.both.map(function (k) { var b = backportOf(k), l = rel(v).line; return taskItem(k, b[l] && b[l] !== '-' ? BACKPORT_ST[b[l]][1] + ' w ' + l : 'scalone'); }), 'Nic jeszcze nie trafiło do gałęzi wydania.') +
      col('W planie, brak w git', 'hourglass', 'warn', x.planOnly.map(function (p) { return taskItem(p[0], p[1], 'warn'); }).concat((x.findings || []).map(findingItem)),'Wszystko z planu jest w gałęzi.', 'Zadania z planu wydania, których zmiany nie są jeszcze scalone do gałęzi wydania. Bez nich zamrożenie zakresu się nie domknie.') +
      col('W git, poza planem', 'alert', 'bad', x.gitOnly.map(gitItem), 'Brak zmian spoza planu.', 'Commity w gałęzi wydania bez zadania z planu. Trzeba je dodać do planu, powiązać z zadaniem albo wycofać przed kandydatem.') +
      '</div></section>';
  }
  function backportsHtml(v) {
    var x = relData(v);
    if (!x || !x.backports.length) return '';
    var lines = ['2.5', '2.4', '2.3'], mine = rel(v).line;
    return '<section class="p08-sec"><div class="p08-sec-title">' + icon('git-branch') + '<span>Backporty</span><span class="pj-muted p08-sec-meta">zadanie × linia</span></div>' +
      '<table class="pj-matrix p08-matrix"><thead><tr><th>Zadanie</th>' + lines.map(function (l) { return '<th' + (l === mine ? ' class="is-mine"' : '') + '>' + l + '</th>'; }).join('') + '<th></th></tr></thead><tbody>' + x.backports.map(function (k) {
        var t = D.task(k), b = backportOf(k);
        return '<tr data-find="' + esc(k + ' ' + t.title) + '"><td><button class="pj-link p08-bp-task" type="button" data-entity="task:' + k + '" data-peek="task:' + k + '"><span class="pj-key">' + k + '</span> ' + esc(t.title) + '</button>' + (t.conf ? ' ' + icon('lock', 'p08-lock') : '') + '</td>' +
          lines.map(function (l) { var s = BACKPORT_ST[b[l] || '-']; return '<td' + (l === mine ? ' class="is-mine"' : '') + '>' + PJ.st(s[0], s[1]) + (l === '2.4' && k === 'NA-231' ? ' <button class="pj-key" type="button" data-open-tab="mr:mr-481">!481</button>' : '') + '</td>'; }).join('') +
          '<td class="p08-td-more"><button class="pj-icon-btn is-sm" type="button" data-menu="item" data-ref="task:' + k + '" aria-label="Więcej akcji ' + k + '" aria-haspopup="menu">' + icon('more') + '</button></td></tr>';
      }).join('') + '</tbody></table></section>';
  }
  function candidateHtml(v) {
    var x = relData(v), c = x && x.cand;
    if (!c && x && x.local) return '<section class="p08-sec"><div class="p08-sec-title">' + icon('package') + '<span>Kandydat</span></div><div class="pj-box"><div class="pj-box-title">' + icon('hourglass') + 'Kandydat powstanie po zamrożeniu zakresu</div><div class="pj-box-text">Buduje ' + esc(D.person('jw').name) + ' (DevOps) z gałęzi ' + esc(x.branch) + '; SBOM, podpis cosign i provenance powstaną z kandydatem, a runda testów i środowisko testowe razem z nim.' + (x.embargo ? ' Treść changelogu i advisory CSAF pod embargo do publikacji poprawek wszystkich linii.' : '') + '</div></div></section>';
    if (!c) return x && x.embargo ? '<section class="p08-sec"><div class="pj-box is-warn"><div class="pj-box-title">' + icon('lock') + 'Wydanie bezpieczeństwa pod embargo</div><div class="pj-box-text">Kandydat powstanie po scaleniu backportu SEC-2026-014 do linii 2.3. Treść changelogu i advisory CSAF publikujemy po zakończeniu embargo, razem z poprawkami wszystkich linii.</div><div class="pj-box-acts"><a class="btn btn-sm" href="p12-psirt.html">' + icon('shield-alert') + 'Sprawa SEC-2026-014</a></div></div></section>' : '';
    var env = D.envs.filter(function (e) { return e.id === c.env; })[0], rd = D.testRounds.filter(function (r) { return r.id === c.round; })[0];
    return '<section class="p08-sec"><div class="p08-sec-title">' + icon('package') + '<span>Kandydat</span></div><div class="p08-cand">' +
      '<div class="p08-cand-main"><span class="p08-cand-tag">' + icon('git-commit') + esc(c.tag) + '</span><span class="pj-muted">' + (c.built ? 'zbudowany ' + F.dt(c.built) + ' · ' + esc(D.person(c.by).name) + ' (DevOps) · <span class="pj-key">' + c.commit + '</span>' : esc(c.note)) + '</span></div>' +
      '<div class="p08-cand-grid">' +
      '<button class="p08-cand-cell" type="button" data-entity="env:' + c.env + '">' + icon('server') + '<span><b>' + esc(c.env) + '</b><span>' + esc(env.url.replace('https://', '')) + '</span></span></button>' +
      '<button class="p08-cand-cell" type="button" data-entity="round:' + c.round + '">' + icon('flask') + '<span><b>' + esc(rd.title) + '</b><span>' + (rd.passed ? (rd.passed + rd.failed) + ' z ' + (rd.total - rd.blocked) + ' wykonanych · ' + rd.passed + ' zdanych' : 'start ' + F.date(rd.planned) + ', ' + rd.total + ' przypadków') + '</span></span></button>' +
      '<button class="p08-cand-cell" type="button" data-p08-newenv="' + esc(v) + '"' + (c.built ? '' : ' aria-disabled="true" data-tip="Najpierw kandydat ' + esc(c.tag) + ' (' + esc(c.note || '') + ')"') + '>' + icon('plus') + '<span><b>Utwórz środowisko</b><span>z kandydata ' + esc(c.tag) + ', z TTL</span></span></button>' +
      (v === '2.5.0' ? '<a class="p08-cand-cell" href="p11-sbom.html">' + icon('shield-check') + '<span><b>SBOM <span data-bind="sbom.total">' + D.facts.sbom.total + '</span> komponentów</b><span>cosign zweryfikowany · SLSA Build L2</span></span></a>' : '<span class="p08-cand-cell is-static">' + icon('shield-check') + '<span><b>SBOM i podpis</b><span>powstaną z kandydatem</span></span></span>') +
      '</div></div></section>';
  }
  // a test environment from a built candidate: name, node, TTL and the role accounts copied from the round's environment
  document.addEventListener('click', function (e) {
    var b = e.target.closest && e.target.closest('[data-p08-newenv]');
    if (!b || b.getAttribute('aria-disabled') === 'true') return;
    var v = b.getAttribute('data-p08-newenv'), c = REL[v].cand, base = D.envs.filter(function (x) { return x.id === c.env; })[0], name = 'test-' + c.tag.replace(/\.0-rc\./, '-rc').replace(/\./g, '') + '-b';
    var w = PJ.window({ title: 'Nowe środowisko z ' + c.tag, icon: 'server', size: 'sm', body: '<div class="pj-form"><label>Nazwa</label><input class="input" name="name" value="' + esc(name) + '">' +
      '<label>Węzeł</label><select class="select" name="node">' + D.meshNodes.map(function (m) { return '<option value="' + esc(m.id) + '">' + esc(m.label + ' · ' + m.os) + '</option>'; }).join('') + '</select>' +
      '<label>Wygasa (TTL)</label><input class="input" type="date" name="ttl" value="2026-12-22" min="' + D.NOW.slice(0, 10) + '"><span class="pj-form-hint">Domyślnie tydzień po dacie wydania; przedłużysz w Testach.</span>' +
      '<label>Konta ról</label><span>' + base.accounts.map(function (a) { return esc(a[0]); }).join(', ') + ' <span class="pj-muted">(jak w ' + esc(base.title) + ')</span></span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p08-envgo>' + icon('server') + 'Utwórz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p08-envgo]').addEventListener('click', function () {
          var env = { id: bd.querySelector('[name="name"]').value.trim() || name, kind: 'env', version: c.tag, node: bd.querySelector('[name="node"]').value, ttl: bd.querySelector('[name="ttl"]').value, accounts: base.accounts.slice(), url: 'https://' + name + '.nextapp.solutio.pl' };
          env.title = env.id; D.envs.push(env); w.close();
          PJ.toast('Tworzę ' + env.title + ' z ' + c.tag + ' na ' + env.node + '; wygasa ' + F.date(env.ttl), { icon: 'server', undo: function () { D.envs.splice(D.envs.indexOf(env), 1); } });
        });
      } });
  });
  function installsHtml(v) {
    var x = relData(v);
    if (!x || !x.installs.length) return '';
    return '<section class="p08-sec"><div class="p08-sec-title">' + icon('server') + '<span>Instalacje: kto dostanie</span><span class="pj-muted p08-sec-meta">z rejestru instalacji klientów</span></div><div class="p08-installs">' + x.installs.map(function (row) {
      var i = D.installs.filter(function (z) { return z.id === row[0]; })[0], cl = D.client(i.client);
      return '<div class="p08-inst" data-find="' + esc(cl.name + ' ' + i.env + ' ' + row[2]) + '"><button class="p08-inst-main" type="button" data-entity="install:' + i.id + '"><span class="cell-ico">' + icon('building') + '</span><span class="cell-2"><span class="cell-title">' + esc(cl.short) + ' · ' + esc(i.env) + '</span><span class="cell-sub">' + esc(row[2]) + '</span></span>' +
        '<span class="p08-inst-ver"><span class="pj-key">' + esc(i.version) + '</span>' + icon('arrow-r', 'icon-sm') + '<span class="pj-key is-to">' + esc(row[1]) + '</span></span></button>' + (row[3] ? '<span class="p08-inst-clock" data-clock="' + row[3] + '" data-clock-label></span>' : '') + '</div>';
    }).join('') + '</div></section>';
  }
  function warnHtml(v) {
    if (v !== '2.4.4') return '';
    var t = D.ticket('EC-118');
    return '<div class="pj-box is-warn p08-warnbox"><div class="pj-box-title">' + icon('alert') + 'EC-118 zagrożone: poprawka w 2.4.4 (10.12) wypada po terminie 08.12</div><div class="pj-box-text">' + esc(t.recommendation) + '. Rozwiązanie EC-118 zużyło ' + Math.round(D.time.clock(t.clocks.resolve).used * 100) + '% czasu, termin ' + F.dt(t.clocks.resolve.due) + '.</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p08-act="hotfix">' + icon('rocket') + 'Zaplanuj poprawkę dla Energetyki</button><button class="btn btn-sm btn-ghost" type="button" data-entity="ticket:EC-118">' + icon('briefcase') + 'Zgłoszenie EC-118</button></div></div>';
  }
  function headHtml(v) {
    var r = rel(v), line = r.line;
    return '<header class="p08-head"><div class="p08-kicker">' + icon('rocket') + '<span>Wydanie ' + esc(r.type) + ' · linia ' + line + '</span>' + (relData(v) && relData(v).embargo ? PJ.confBadge() : '') + '</div>' +
      '<div class="p08-title"><h2>NextApp ' + esc(v) + '</h2>' + (cancelled[v] ? PJ.st('muted', 'anulowane', 'x-circle') : PJ.st(r.state === 'wydane' ? 'ok' : r.state === 'stabilizacja' ? 'info' : 'warn', r.state === 'w-toku' ? 'w toku' : r.state)) +
      (r.candidate ? '<span class="pj-label">' + esc(r.candidate) + '</span>' : '') + '<span class="pj-spacer"></span>' +
      '<span class="p08-owner" data-tip="Prowadzi wydanie">' + PJ.who(r.lead || r.author, { short: true }) + '</span>' +
      '<button class="pj-icon-btn" type="button" data-menu="p08-release" data-ref="' + v + '" aria-label="Więcej akcji wydania" aria-haspopup="menu">' + icon('more') + '</button></div></header>';
  }
  function releasedHtml(v) {
    var r = rel(v), list = D.installs.filter(function (i) { return i.version === v; });
    return headHtml(v) + '<div class="p08-facts"><div class="p08-fact is-ok"><span class="p08-fact-l">Wydane</span><span class="p08-fact-v">' + F.date(r.released) + '</span><span class="p08-fact-s">' + inDays(r.released) + '</span></div>' +
      '<div class="p08-fact is-ok"><span class="p08-fact-l">Bramki</span><span class="p08-fact-v">5<small> z 5</small></span><span class="p08-fact-s">spełnione przy wydaniu</span></div>' +
      '<div class="p08-fact"><span class="p08-fact-l">Instalacje</span><span class="p08-fact-v">' + list.length + '</span><span class="p08-fact-s">' + PJ.plural(list.length, 'instalacja klienta', 'instalacje klientów', 'instalacji klientów') + '</span></div></div>' +
      '<section class="p08-sec"><div class="p08-sec-title">' + icon('server') + '<span>Instalacje na tej wersji</span></div>' + (list.length ? list.map(function (i) { return PJ.rowHtml('install:' + i.id); }).join('') : '<div class="pj-muted p08-note">Żadna instalacja nie jest już na tej wersji.</div>') + '</section>' +
      '<section class="p08-sec"><div class="pj-box"><div class="pj-box-title">' + icon('shield-check') + 'Artefakty wydania</div><div class="pj-box-text">SBOM CycloneDX 1.6 i SPDX 3.0.1, podpis cosign, provenance SLSA Build L2 i changelog są dostępne co najmniej 10 lat od wydania albo do końca wsparcia linii, zależnie od tego, co dłuższe.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-toast="Pobieranie pakietu artefaktów NextApp ' + esc(v) + ' (SBOM, podpisy, provenance, changelog)">' + icon('download') + 'Pobierz artefakty</button></div></div></section>';
  }
  function cancelledHtml(v) {
    var c = cancelled[v], x = relData(v), back = x ? x.both.concat(x.planOnly.map(function (p) { return p[0]; })) : [];
    return headHtml(v) + '<div class="pj-box p08-cancelled"><div class="pj-box-title">' + icon('x-circle') + 'Wydanie anulowane przed publikacją · ' + F.dt(c.at) + ' · ' + esc(D.person(c.by).name) + '</div>' +
      '<div class="pj-box-text">Powód: ' + esc(c.reason) + '</div><div class="pj-box-text">' + (back.length ? back.length + ' ' + PJ.plural(back.length, 'zadanie wróciło', 'zadania wróciły', 'zadań wróciło') + ' do planu linii ' + esc(rel(v).line) + ': ' + back.map(function (k) { return '<button class="pj-key" type="button" data-entity="task:' + k + '">' + k + '</button>'; }).join(' ') + '. ' : '') +
      'Commity zostają w gałęzi, instalacje klientów na obecnych wersjach. Numer wersji nie przepada.</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm btn-ghost" type="button" data-p08-act="new-rel" data-line-id="' + esc(rel(v).line) + '">' + icon('plus') + 'Nowe wydanie w linii ' + esc(rel(v).line) + '</button></div></div>';
  }

  // ----- Changelog (variants and languages, every sentence linked to tasks, uncertain ones marked) -----
  var CL = [
    { sec: 'Nowe funkcje', keys: ['NA-228'], v: 'u', unsure: 'NA-228 jest w testach (2 z 3 werdyktów); zdanie wypadnie, jeśli zadanie nie zdąży do 2.5.0',
      pl: 'Nakładka Góra szafy pokazuje kafelki z bieżącą mocą czynną i pozorną każdej szafy, odświeżane co 30 sekund.', en: 'The Rack top overlay shows tiles with the current active and apparent power of each rack, refreshed every 30 seconds.' },
    { sec: 'Nowe funkcje', keys: ['NA-225'], v: 'u', pl: 'Nowa rola Audytor daje dostęp tylko do odczytu do wszystkich modułów poza ustawieniami systemowymi.', en: 'A new Auditor role gives read-only access to every module except system settings.' },
    { sec: 'Nowe funkcje', keys: ['NA-218'], v: 'u', pl: 'Dashboard EMI ma kafelek PUE (Power Usage Effectiveness).', en: 'The EMI dashboard has a PUE (Power Usage Effectiveness) tile.' },
    { sec: 'Poprawki', keys: ['NA-231'], v: 'u', pl: 'Import OPC dzieli duże arkusze na paczki po 50 tys. wierszy i nie zatrzymuje się już przy arkuszach powyżej 100 tys. wierszy.', en: 'OPC import splits large sheets into batches of 50,000 rows and no longer stops on sheets above 100,000 rows.' },
    { sec: 'Poprawki', keys: ['NA-222'], v: 'u', pl: 'Sortowanie po dacie w Imporcie OPC uwzględnia strefę czasową.', en: 'Sorting by date in OPC import takes the time zone into account.' },
    { sec: 'Poprawki', keys: ['NA-216'], v: 'u', pl: 'Procedury zmiany sprawdzają, czy data końca nie jest wcześniejsza niż data początku.', en: 'Change procedures check that the end date is not earlier than the start date.' },
    { sec: 'Poprawki', keys: ['NA-224'], v: 'u', unsure: 'MR !482 czeka na review; zmiana nie jest jeszcze w gałęzi wydania', pl: 'Zegar SLA zatrzymuje się w statusie Czeka na informacje.', en: 'The SLA clock pauses in the Waiting for information status.' },
    { sec: 'Bezpieczeństwo', keys: ['NA-219'], v: 'u', embargo: true, pl: 'Poprawka bezpieczeństwa w API raportów; szczegóły w advisory po zakończeniu embargo.', en: 'A security fix in the reports API; details in the advisory after the embargo ends.' },
    { sec: 'Bezpieczeństwo', keys: ['NA-220'], v: 'u', unsure: 'zadanie jeszcze nie rozpoczęte (do zrobienia)', pl: 'Biblioteka jQuery zaktualizowana do 3.7.1, co usuwa podatność XSS wersji 3.7.0.', en: 'The jQuery library is updated to 3.7.1, which removes the XSS vulnerability of version 3.7.0.' },
    { sec: 'Dla administratorów', keys: ['NA-231'], v: 'a', pl: 'Import OPC zapisuje postęp po każdej paczce, więc przerwany import można wznowić od ostatniej zapisanej paczki.', en: 'OPC import saves progress after every batch, so an interrupted import resumes from the last saved batch.' },
    { sec: 'Dla administratorów', keys: ['NA-217'], v: 'a', pl: 'Serwer aplikacji wymaga .NET 10.0.1; obraz kontenera bazuje na debian:bookworm-slim.', en: 'The application server requires .NET 10.0.1; the container image is based on debian:bookworm-slim.' },
    { sec: 'Dla administratorów', keys: ['NA-227'], v: 'a', unsure: 'MR !478 czeka na review KD', pl: 'Obrazy i paczki wydania są podpisane cosign, a provenance SLSA Build L2 sprawdza polecenie cosign verify-attestation.', en: 'Release images and packages are signed with cosign, and the SLSA Build L2 provenance is checked with cosign verify-attestation.' },
    { sec: 'Wewnętrzne', keys: ['NA-231'], v: 'i', pl: 'MR !476 do main scalony, backport !481 do release/2.4 w review MN, backport do 2.3 do zrobienia.', en: 'MR !476 to main merged, backport !481 to release/2.4 in review by MN, backport to 2.3 to do.' },
    { sec: 'Wewnętrzne', keys: [], v: 'i', unsure: 'commit 5e1d2a7 nie ma klucza zadania', pl: 'Commit 5e1d2a7 (Chart.js 4.4.1) bez zadania; do przypisania przed zamrożeniem zakresu.', en: 'Commit 5e1d2a7 (Chart.js 4.4.1) has no task; assign it before the scope freeze.' },
    { sec: 'Wewnętrzne', keys: ['NA-228'], v: 'i', pl: 'Pipeline MR !479 czerwony na e2e-tablica; poprawka kW i kVA dla zasilania trójfazowego w toku.', en: 'MR !479 pipeline is red on e2e-tablica; the kW and kVA fix for three-phase power is in progress.' }
  ];
  var SEC_EN = { 'Nowe funkcje': 'New features', 'Poprawki': 'Fixes', 'Bezpieczeństwo': 'Security', 'Dla administratorów': 'For administrators', 'Wewnętrzne': 'Internal' };
  var VARIANTS = [['u', 'Użytkownik'], ['a', 'Administrator'], ['i', 'Wewnętrzny']];
  var cl = { variant: PJ.ui.get('clVariant', 'u'), lang: PJ.ui.get('clLang', 'pl'), unsureOnly: false };
  function clEntries(v) {
    var x = relData(v), keys = {};
    if (!x) return [];
    x.both.concat(x.planOnly.map(function (p) { return p[0]; })).forEach(function (k) { keys[k] = 1; });
    var rank = { u: 0, a: 1, i: 2 }, want = rank[cl.variant];
    return CL.filter(function (e) { return rank[e.v] <= want && (e.keys.length ? e.keys.every(function (k) { return keys[k]; }) : v === '2.5.0'); });
  }
  function clText(v) {
    var list = clEntries(v), en = cl.lang === 'en', out = '# NextApp ' + v + '\n', last = '';
    list.forEach(function (e) {
      if (e.sec !== last) { out += '\n## ' + (en ? SEC_EN[e.sec] : e.sec) + '\n'; last = e.sec; }
      out += '- ' + (en ? e.en : e.pl) + (cl.variant !== 'u' && e.keys.length ? ' (' + e.keys.join(', ') + ')' : '') + '\n';
    });
    return out;
  }
  function changelogHtml(v) {
    var list = clEntries(v), en = cl.lang === 'en', last = '', unsure = list.filter(function (e) { return e.unsure; }).length;
    var approved = gateOverride[v + ':changelog'] === 'ok';
    var body = list.map(function (e) {
      var head = '';
      if (e.sec !== last) { head = '<h3 class="p08-cl-sec">' + esc(en ? SEC_EN[e.sec] : e.sec) + '</h3>'; last = e.sec; }
      var hidden = cl.unsureOnly && !e.unsure;
      return head + '<p class="p08-cl-line' + (e.unsure ? ' is-unsure' : '') + '"' + (hidden ? ' hidden' : '') + ' data-find="' + esc(e.pl + ' ' + e.keys.join(' ')) + '"><span class="p08-cl-text">' + esc(en ? e.en : e.pl) + '</span>' +
        (e.embargo ? '<span class="st conf" data-tip="Pod embargo do publikacji advisory CSAF SEC-2026-014">' + icon('lock') + 'embargo</span>' : '') +
        (e.unsure ? '<span class="st warn" data-tip="' + esc('Niepewne: ' + e.unsure) + '">' + icon('alert') + 'niepewne</span>' : '') +
        '<span class="p08-cl-keys">' + (e.keys.length ? e.keys.map(taskLink).join('') : '<span class="pj-muted">brak zadania</span>') + '</span></p>';
    }).join('');
    return '<div class="p08-cl">' + headHtml(v) +
      '<div class="p08-cl-bar"><div class="segmented" role="group" aria-label="Wariant changelogu" data-p08="variant">' + VARIANTS.map(function (x) { return '<button type="button" data-variant="' + x[0] + '"' + (x[0] === cl.variant ? ' class="active"' : '') + '>' + x[1] + '</button>'; }).join('') + '</div>' +
      '<div class="segmented" role="group" aria-label="Język" data-p08="lang"><button type="button" data-lang="pl"' + (cl.lang === 'pl' ? ' class="active"' : '') + '>PL</button><button type="button" data-lang="en"' + (cl.lang === 'en' ? ' class="active"' : '') + '>EN</button></div>' +
      '<button class="pj-fchip' + (cl.unsureOnly ? ' is-on' : '') + '" type="button" data-p08-act="unsure">' + icon('alert') + 'Tylko niepewne <b>' + unsure + '</b></button><span class="pj-spacer"></span>' +
      '<button class="btn btn-sm" type="button" data-p08-act="copy">' + icon('copy') + 'Kopiuj Markdown</button></div>' +
      '<div class="p08-cl-meta">' + (approved ? PJ.st('ok', 'zatwierdzony przez PM', 'check') : PJ.st('muted', 'szkic')) + '<span>Szkic modelu lokalnego <span class="pj-model">gpt-oss-120b</span> z zadań, MR i commitów gałęzi wydania · 03.12 07:40</span><span>' + list.length + ' ' + PJ.plural(list.length, 'zdanie', 'zdania', 'zdań') + ', ' + unsure + ' niepewnych</span></div>' +
      '<article class="p08-cl-doc" lang="' + cl.lang + '"><h2 class="p08-cl-h">NextApp ' + esc(v) + (en ? ' - release notes' : ' - zmiany w wydaniu') + '</h2>' + (body || '<div class="pj-muted">Brak zdań dla tego wariantu.</div>') + '</article></div>';
  }

  // ----- render the right side -----
  var view = sc.scene === 'changelog' ? 'changelog' : 'przeglad';
  function render() {
    var r = rel(current);
    var x = relData(current);
    if (cancelled[current]) mainEl.innerHTML = cancelledHtml(current);
    else if (view === 'changelog') mainEl.innerHTML = x ? changelogHtml(current): headHtml(current) + '<div class="pj-empty">' + icon('file-text') + '<b>Changelog opublikowany</b><span>Wydanie ' + esc(current) + ' ma opublikowany changelog w trzech wariantach i dwóch językach.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-toast="Pobieranie changelogu NextApp ' + esc(current) + ' (PL i EN)">' + icon('download') + 'Pobierz</button></div></div>';
    else if (!x) mainEl.innerHTML = releasedHtml(current);
    else mainEl.innerHTML = headHtml(current) + warnHtml(current) + factsHtml(current) + phasesHtml(current) + contentHtml(current) + backportsHtml(current) + candidateHtml(current) + installsHtml(current);
    PJ.hydrate(mainEl);
    q('meta').textContent = 'NextApp ' + current + (cancelled[current] ? ' · anulowane' : r.planned ? ' · planowane ' + F.date(r.planned) : ' · wydane ' + F.date(r.released));
    renderPrimary();
    applySearch();
    linesEl.querySelectorAll('[data-rel]').forEach(function (b) { b.classList.toggle('is-active', b.getAttribute('data-rel') === current); });
  }
  function renderPrimary() {
    var host = q('primary'), x = relData(current), r = rel(current);
    if (cancelled[current]) {
      host.innerHTML = '<button class="btn btn-primary" type="button" data-p08-act="restore-rel">' + icon('restore') + '<span class="pj-btn-text">Przywróć plan wydania</span></button>';
    } else if (view === 'changelog' && x) {
      var done = gateOverride[current + ':changelog'] === 'ok';
      host.innerHTML = '<button class="btn btn-primary" type="button" data-p08-act="approve-cl"' + (done ? ' aria-disabled="true" data-tip="Changelog jest już zatwierdzony"' : '') + '>' + icon('check') + '<span class="pj-btn-text">Zatwierdź changelog</span></button>';
    } else if (r.state === 'wydane') {
      host.innerHTML = '<button class="btn btn-primary" type="button" aria-disabled="true" data-tip="Wydanie ' + esc(current) + ' jest już opublikowane">' + icon('check') + '<span class="pj-btn-text">Zatwierdź wydanie</span></button>';
    } else {
      var waiting = gatesOf(current).filter(function (g) { return g.id !== 'zatwierdzenie' && gateState(current, g) !== 'ok'; }).length;
      host.innerHTML = '<button class="btn btn-primary" type="button" aria-disabled="true" data-tip-wide data-tip="' + esc('Wymaga funkcji Release Manager (Karolina Dąbrowska), innej osoby niż autor kandydata. Do spełnienia: ' + waiting + ' ' + PJ.plural(waiting, 'bramka', 'bramki', 'bramek') + (current === '2.5.0' ? ', bezpieczeństwo czeka na decyzję w sprawie F-1042.' : '.')) + '">' + icon('check') + '<span class="pj-btn-text">Zatwierdź wydanie</span></button>';
    }
  }
  function applySearch() {
    var qf = PJ.fold(searchEl.value.trim());
    mainEl.querySelectorAll('[data-find]').forEach(function (n) {
      var match = !qf || PJ.fold(n.getAttribute('data-find')).indexOf(qf) >= 0;
      if (n.classList.contains('p08-cl-line') && cl.unsureOnly && !n.classList.contains('is-unsure')) match = false;
      n.hidden = !match;
    });
  }

  // =============================================================================
  // Context panel views of this screen: gate, phase, line
  // =============================================================================
  function check(ok, text, sub) { return '<div class="p08-check is-' + ok + '">' + icon(ok === 'ok' ? 'check-circle' : ok === 'warn' ? 'alert' : 'circle-dot') + '<span><b>' + text + '</b>' + (sub ? '<span>' + sub + '</span>' : '') + '</span></div>'; }
  function gateCtx(gid) {
    var g = gatesOf(current).filter(function (x) { return x.id === gid; })[0];
    if (!g) return;
    var st = gateState(current, g), s = GATE_ST[st], out = '';
    if (gid === 'bezpieczenstwo' && current === '2.5.0') {
      var f = D.facts.security;
      out = '<div class="p08-checks">' + check('warn', 'Brak High i Critical bez decyzji lub wyjątku', '<span data-bind="security.high">' + f.high + '</span> High otwarte: SEC-2026-014 ma poprawkę w 2.5.0, F-1042 czeka na decyzję VEX (JM)') +
        check('ok', 'SBOM wygenerowany i podpisany', D.facts.sbom.total + ' komponentów, syft 1.57.2, cosign zweryfikowany') + check('ok', 'Provenance SLSA Build L2', 'zweryfikowane dla obrazu i paczek kandydata rc.2') +
        check('ok', 'Skany własne na kandydacie', 'trivy 0.77.0, grype 0.122.1, osv-scanner 2.7.1 · 03.12 06:12') + check('info', 'Medium i Low nie blokują bramki', f.medium + ' Medium, ' + f.low + ' Low (Low z wyjątkiem do 29.01.2027)') + '</div>' +
        '<section>' + PJ.rowHtml('finding:F-1042', { why: 'propozycja VEX agenta czeka na decyzję JM' }) + '</section>' +
        PJ.procHtml({ proc: 'wydanie', step: 'bramka-bezpieczenstwa', who: 'jm', due: '2026-12-15', note: 'brak High bez decyzji' }) +
        '<div class="pj-actions"><a class="btn btn-sm" href="p10-podatnosci.html">' + icon('shield') + 'Znaleziska</a><button class="btn btn-sm" type="button" data-p08-act="remind-jm">' + icon('bell') + 'Przypomnij Joannie Mazur</button></div>';
    } else if (gid === 'regresja') {
      var rd = D.testRounds.filter(function (r) { return r.release === current; })[0];
      out = rd ? '<div class="p08-checks">' + check(rd.failed ? 'warn' : 'info', rd.title, rd.passed + ' zdanych, ' + rd.failed + ' niezdanych, ' + rd.blocked + ' zablokowanych, ' + rd.retest + ' do retestu, ' + rd.todo + ' do wykonania') + check('info', 'Kryteria wyjścia', esc(rd.exit)) + '</div>' + PJ.rowHtml('round:' + rd.id) + '<div class="pj-actions"><a class="btn btn-sm" href="p09-testy.html">' + icon('flask') + 'Runda testów</a></div>'
        : '<div class="pj-muted">Runda regresji powstanie z kandydatem.</div>';
    } else if (gid === 'changelog') {
      out = '<div class="p08-checks">' + check(st === 'ok' ? 'ok' : 'info', st === 'ok' ? 'Zatwierdzony przez PM' : 'Szkic do zatwierdzenia przez PM', 'trzy warianty (użytkownik, administrator, wewnętrzny), PL i EN') + check('info', 'Zdania z odnośnikami do zadań', 'zdania niepewne są oznaczone') + '</div><div class="pj-actions"><button class="btn btn-sm" type="button" data-p08-act="open-cl">' + icon('file-text') + 'Otwórz changelog</button></div>';
    } else if (gid === 'dokumentacja') {
      out = '<div class="p08-checks">' + check(st === 'ok' ? 'ok' : 'info', 'Dokumentacja techniczna (Załącznik VII CRA)', '<span data-bind="cra.docsReady">' + D.facts.cra.docsReady + '</span> z <span data-bind="cra.docs">' + D.facts.cra.docs + '</span> sekcji gotowych') + check('info', 'Instrukcja migracji 2.4 do 2.5', 'element danych czeka na przetworzenie') + '</div><div class="pj-actions"><a class="btn btn-sm" href="p16-zgodnosc.html?scene=dokumentacja">' + icon('badge-check') + 'Dokumentacja CRA</a></div>';
    } else {
      out = '<div class="p08-checks">' + check('info', 'Zatwierdza Release Manager inny niż autor kandydata', 'kandydat: Jan Wójcik (DevOps), zatwierdza Karolina Dąbrowska') + check(st === 'ok' ? 'ok' : 'warn', 'Pozostałe bramki spełnione', 'zatwierdzenie jest możliwe dopiero po nich') + '</div>' + PJ.procHtml({ proc: 'wydanie', step: 'zatwierdzenie', who: 'kd', due: rel(current).planned });
    }
    PJ.ctx({ type: 'Bramka wydania · ' + current, icon: s[2], title: g.label, sub: PJ.st(s[0], s[1]), menu: gateMenu(g), tabs: [{ id: 'bramka', label: 'Kryteria', render: function () { return out; } }] });
  }
  function gateMenu(g) {
    return [{ label: 'Przypisz', icon: 'user-plus', items: [{ header: 'Odpowiada za bramkę' }].concat(['jm', 'kd', 'ew', 'ak'].map(function (id) { var p = D.person(id); return { label: p.name, end: p.fn, run: function () { PJ.toast('Bramka „' + g.label + '”: odpowiada ' + p.name, { undo: function () {} }); } }; })) },
      { label: 'Przekaż z komentarzem…', icon: 'forward', run: function () { PJ.toast('Komentarz do bramki „' + g.label + '” wysłany do Karoliny Dąbrowskiej', { undo: function () {} }); } },
      { label: 'Oznacz jako spełnioną', icon: 'check', disabled: 'Bramkę spełniają dane: wynik rundy, skany, decyzje VEX. Ręcznie nie da się jej odhaczyć.' }];
  }
  function phaseCtx(pid) {
    var p = (relData(current) || {}).phases.filter(function (x) { return x.id === pid; })[0], s = PHASE_ST[p.state];
    var CRIT = {
      wymagania: [['ok', 'Wymagania bezpieczeństwa ASVS L2 przypisane do wydania', 'Wymagania bezpieczeństwa ASVS L2.xlsx'], ['ok', 'Klasyfikacja wpływu na bezpieczeństwo każdego zadania', 'pole wpływu w zadaniach 2.5']],
      projekt: [['ok', 'Model zagrożeń dla zmian o wpływie high', 'Model zagrożeń - API raportów (poufne)'], ['ok', 'Przegląd architektury', 'nagranie 28.11 z transkrypcją']],
      implementacja: [['ok', 'Review innej osoby dla każdego MR', 'reguły zatwierdzania GitLab'], ['ok', 'SAST, sekrety i SCA bez High bez decyzji', 'opengrep, gitleaks, osv-scanner (tryb CI)']],
      weryfikacja: [['ok', 'DAST na środowisku testowym', 'ZAP ' + D.securityServices.filter(function (x) { return x.id === 'dast-scanner'; })[0].tools[0][1] + ', 01.12'], ['info', 'Testy uprawnień w rundzie rc.2', executed + '% wykonane'], ['info', 'Pentest 2.5 (SecureLab)', '07-11.12']],
      wydanie: [['ok', 'SBOM podpisany i provenance', 'cosign, SLSA Build L2'], ['warn', 'Brak znanych podatności wykorzystywalnych', 'F-1042 czeka na decyzję VEX'], ['ok', 'Bezpieczna konfiguracja domyślna', 'lista kontrolna wydania']],
      utrzymanie: [['ok', 'Codzienne sprawdzanie wydanych wersji wobec nowych podatności', 'vuln-scanner, baza 03.12 06:00'], ['info', 'PSIRT i zgłoszenia CRA', 'SEC-2026-014 w toku']]
    }[pid] || [];
    PJ.ctx({ type: 'Faza SSDLC · ' + current, icon: 'workflow', title: p.label, sub: PJ.st(s[0], p.note || s[1]), menu: [{ label: 'Otwórz w Zgodności CRA', icon: 'badge-check', href: 'p16-zgodnosc.html?scene=ssdlc' }],
      tabs: [{ id: 'kryteria', label: 'Kryteria wyjścia', render: function () { return '<div class="p08-checks">' + CRIT.map(function (c) { return check(c[0], esc(c[1]), esc(c[2])); }).join('') + '</div><div class="pj-actions"><a class="btn btn-sm" href="p16-zgodnosc.html?scene=ssdlc">' + icon('badge-check') + 'Mapa SSDF, SAMM, IEC 62443-4-1</a></div>'; } }] });
  }
  function lineCtx(id) {
    var l = lineById(id), list = installsOnLine(id), to = supportToOf(l), ann = lineOver[id] && lineOver[id].announced;
    PJ.ctx({ type: 'Linia wsparcia', icon: 'git-branch', key: id, title: 'NextApp ' + id, sub: PJ.st(LINE_ST[l.state] || 'muted', l.state), menu: lineMenu(id), tabs: [
      { id: 'wsparcie', label: 'Wsparcie', render: function () {
        return '<dl class="pj-props"><dt>Wsparcie do</dt><dd>' + (to ? (l.local ? monthYear(to) : fullDate(to)) + ' (' + inDays(to) + ')' : esc(l.supportNote || 'nie zadeklarowane')) + '</dd><dt>Uzasadnienie</dt><dd>' + esc(l.justification || (lineOver[id] && lineOver[id].why) || '5 lat od wydania linii; oczekiwany czas używania DCIM u klientów. Według wytycznych Komisji C/2026/6013 5 lat to zabezpieczenie, nie wartość domyślna.') + '</dd>' +
          '<dt>Aktualizacje</dt><dd>dostępne co najmniej 10 lat od wydania albo do końca wsparcia, zależnie od tego, co dłuższe (polityka organizacji)</dd><dt>Wydania</dt><dd>' + (lineReleases(l).map(function (v) { return '<button class="pj-link" type="button" data-rel="' + v + '">' + v + '</button>'; }).join(', ') || 'brak') + '</dd><dt>Umowy</dt><dd>' + (contractsOnLine(id).map(function (c) { return esc(c.id); }).join(', ') || 'brak') + '</dd><dt>Uwagi</dt><dd>' + esc(l.note) + '</dd></dl>' +
          (id === '2.3' ? '<div class="pj-box ' + (ann ? '' : 'is-warn') + '"><div class="pj-box-title">' + icon(ann ? 'check-circle' : 'alert') + 'Koniec wsparcia 31.12.2026' + (ann ? ' · ogłoszony ' + F.date(ann.at) : '') + '</div><div class="pj-box-text">Do 31.12 linia 2.3 dostaje poprawki bezpieczeństwa: wydanie 2.3.10 domyka SEC-2026-014 dla Wodociągów (2.3.9). Po 31.12 nie wydajemy poprawek dla 2.3 (polityka organizacji i zobowiązania umowne; część II Załącznika I nie dotyczy linii 2.3, bo to produkt sprzed 11.12.2027). Zgłoszenia z art. 14 obowiązują dalej.</div>' +
            '<div class="pj-box-acts">' + (ann ? '' : '<button class="btn btn-sm" type="button" data-p08-act="end-line" data-line-id="2.3">' + icon('calendar') + 'Zakończ wsparcie…</button>') + '<button class="btn btn-sm btn-ghost" type="button" data-p08-act="notify-eol">' + icon('mail') + 'Przypomnij Wodociągom e-mailem</button></div></div>' : '') +
          '<section>' + '<div class="pj-sec-title">' + icon('server') + 'Instalacje na linii<span class="n">' + list.length + '</span></div>' + (list.map(function (i) { return PJ.rowHtml('install:' + i.id); }).join('') || '<div class="pj-muted">Brak instalacji.</div>') + '</section>';
      } }] });
  }
  function lineMenu(id) {
    var l = lineById(id);
    return [{ label: 'Pokaż szczegóły linii', icon: 'info', run: function () { lineCtx(id); } },
      { label: 'Nowe wydanie w linii ' + id + '…', icon: 'plus', run: function () { newReleaseWindow({ line: id }); } },
      { label: 'Zmień koniec wsparcia…', icon: 'calendar', run: function () { lineWindow({ edit: id }); }, disabled: l.local || supportToOf(l) ? null : 'Linia beta nie ma jeszcze zadeklarowanego okresu wsparcia' },
      { label: 'Powiadom klientów linii', icon: 'mail', run: function () { var n = installsOnLine(id).length; PJ.toast(n ? 'E-mail do klientów linii ' + id + ' przygotowany do wysłania (data końca wsparcia, ścieżka przejścia)' : 'Linia ' + id + ' nie ma instalacji u klientów: nie ma kogo powiadomić', n ? { undo: function () {} } : { tone: 'info' }); } },
      { sep: true }, { label: 'Zakończ wsparcie…', icon: 'calendar', danger: true, run: function () { endWindow(id); } }];
  }
  PJ.registerMenu('p08-line', function (a, id) { return lineMenu(id); });
  PJ.registerMenu('p08-new', function () {
    return [{ header: 'NextApp' }, { label: 'Nowe wydanie…', icon: 'rocket', run: function () { newReleaseWindow({}); } }, { label: 'Nowa linia wsparcia…', icon: 'git-branch', run: function () { lineWindow({}); } }];
  });
  PJ.registerMenu('p08-release', function (a, v) {
    var r = rel(v), open = r.state !== 'wydane' && !cancelled[v];
    var keep = ['Otwórz w karcie', 'Przypisz', 'Przekaż z komentarzem…', 'Kopiuj link'];
    return [{ label: 'Otwórz procedurę Wydanie', icon: 'workflow', run: function () { PJ.procDiagram('wydanie', 'bramka-bezpieczenstwa', { due: r.planned }); } },
      { label: 'Porównaj git z planem ponownie', icon: 'refresh', run: compareAgain },
      { label: 'Nowy kandydat…', icon: 'git-commit', disabled: 'Wymaga funkcji Release Manager albo DevOps' },
      { label: 'Edytuj wydanie…', icon: 'edit', run: function () { editReleaseWindow(v); }, disabled: open ? null : cancelled[v] ? 'Wydanie jest anulowane; najpierw przywróć plan' : 'Opublikowanego wydania nie zmienia się; zmiany idą w następnym wydaniu' },
      { sep: true }].concat(PJ.itemMenu('release:' + v).filter(function (i) { return i.sep || keep.indexOf(i.label) >= 0; }).filter(function (i, k, all) { return !(i.sep && (k === all.length - 1 || all[k + 1].sep)); }))
      .concat([{ sep: true }, cancelled[v] ? { label: 'Przywróć plan wydania', icon: 'restore', run: function () { restoreRelease(v); } } : { label: 'Anuluj wydanie…', icon: 'x-circle', danger: true, run: function () { cancelWindow(v); } }]);
  });
  PJ.registerMenu('p08-git', function (a, sha) {
    var g = [].concat(REL['2.5.0'].gitOnly, REL['2.4.4'].gitOnly).filter(function (x) { return x.sha === sha; })[0];
    return [{ header: 'Commit ' + sha }, { label: 'Dodaj do planu ' + current, icon: 'plus', run: function () { PJ.toast((g.key || 'Commit ' + sha) + ' dodany do planu ' + current + '; rozbieżność zamknięta', { undo: function () {} }); } },
      { label: 'Utwórz zadanie dla commitu…', icon: 'board', run: function () { PJ.newItem('task', { type: 'tech' }); var i = doc.querySelector('.window-backdrop:last-of-type [name="title"]'); if (i) i.value = g.title; } },
      { label: 'Oznacz do wycofania z gałęzi', icon: 'undo', run: function () { PJ.toast('Commit ' + sha + ' oznaczony do wycofania z gałęzi wydania; powiadomiono autora', { undo: function () {} }); } },
      { label: 'Kopiuj SHA', icon: 'copy', run: function () { PJ.copy(sha, 'SHA skopiowane'); } }];
  });
  function compareAgain() {
    var x = relData(current), n = x ? x.planOnly.length + x.gitOnly.length : 0;
    PJ.toast('Porównanie git z planem ' + current + ' odświeżone o 10:30: ' + n + ' ' + PJ.plural(n, 'rozbieżność', 'rozbieżności', 'rozbieżności'), { tone: 'info' });
  }

  // =============================================================================
  // Lifecycle windows: new release, new line (and its support date), end of support, cancel and edit a release
  // =============================================================================
  function fieldErr(bd, name, msg) {
    var f = bd.querySelector('[name="' + name + '"]'), e = bd.querySelector('[data-err="' + name + '"]');
    if (f) f.classList.toggle('is-invalid', !!msg);
    if (e) { e.textContent = msg || ''; e.hidden = !msg; }
    if (msg && f) f.focus();
    return !msg;
  }
  var TODAY = D.NOW.slice(0, 10);
  var BRANCH = { '2.5': 'release/2.5 @ a3f9c1e', '2.4': 'release/2.4 @ 7d2c915', '2.3': 'release/2.3 @ 4f80a6b' };
  var REL_TYPES = [['funkcjonalne', 'Funkcjonalne', 'sparkles', 'Nowe funkcje. Otwiera nową linię z własnym okresem wsparcia.'], ['łatkowe', 'Łatkowe', 'bug', 'Poprawki błędów w istniejącej linii.'], ['bezpieczeństwa', 'Bezpieczeństwa', 'shield', 'Poprawki podatności; może iść pod embargo do publikacji advisory.']];
  function nextPatch(lineId) {
    var max = -1;
    lineReleases(lineById(lineId)).forEach(function (v) { var m = /^\d+\.\d+\.(\d+)$/.exec(v); if (m) max = Math.max(max, +m[1]); });
    return lineId + '.' + (max + 1);
  }
  function nextLineId() {
    var max = 0;
    productLines().forEach(function (l) { var m = /^2\.(\d+)$/.exec(l.id); if (m) max = Math.max(max, +m[1]); });
    return '2.' + (max + 1);
  }
  // planned in a release of the line (story fixIn or the plan of a release on this screen)
  function inLine(k, lineId) {
    var t = D.task(k);
    if (t && (t.fixIn || []).some(function (v) { return v.indexOf(lineId + '.') === 0; })) return true;
    return Object.keys(REL).some(function (v) { var r = rel(v); return r && r.line === lineId && !cancelled[v] && (REL[v].both.indexOf(k) >= 0 || REL[v].planOnly.some(function (p) { return p[0] === k; })); });
  }
  function inAnyPlan(k) { var t = D.task(k); return (t.fixIn || []).length > 0 || Object.keys(REL).some(function (v) { return REL[v].both.indexOf(k) >= 0 || REL[v].planOnly.some(function (p) { return p[0] === k; }); }); }
  // scope candidates of a new release, from the plan (tasks, findings) and from git (branches and MR of the tasks)
  function scopeFor(type, lineId) {
    var open = D.tasks.filter(function (t) { return t.project === 'nextapp' && t.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; });
    var tasks = type === 'funkcjonalne' ? open.filter(function (t) { return (t.type === 'feature' || t.type === 'tech') && !inAnyPlan(t.key); })
      : open.filter(function (t) { return t.type === (type === 'łatkowe' ? 'bug' : 'security') && !inLine(t.key, lineId); });
    var out = tasks.map(function (t) {
      var git = t.branch || t.mr;
      return { kind: 'task', key: t.key, title: t.title, type: t.type, git: !!git, from: git ? (t.mr ? 'MR ' + D.mr(t.mr).num : 'gałąź ' + t.branch) : (t.sprint || 'backlog'), on: !!git };
    });
    if (type === 'bezpieczeństwa') D.findings.filter(function (f) { return /^F-/.test(f.key) && (f.lines || []).indexOf(lineId) >= 0 && !f.exception && !(f.fix && inLine(f.fix, lineId)); }).forEach(function (f) {
      out.push({ kind: 'finding', key: f.key, title: f.title, type: 'security', git: false, from: f.sev + ' · ' + f.state, on: f.sev === 'High' });
    });
    return out;
  }
  function gatesTemplate(type) {
    return [{ id: 'regresja', label: 'Testy regresji', state: 'czeka', note: type === 'funkcjonalne' ? 'pełna runda kandydata' : 'runda skrócona: zmienione moduły i regresja krytyczna' },
      { id: 'bezpieczenstwo', label: 'Bezpieczeństwo', state: 'czeka', note: 'brak High i Critical bez decyzji, SBOM podpisany, provenance' },
      { id: 'changelog', label: 'Changelog', state: 'szkic', note: type === 'bezpieczeństwa' ? 'treść po końcu embargo advisory' : 'szkic modelu po zamrożeniu zakresu, zatwierdza PM' },
      { id: 'dokumentacja', label: 'Dokumentacja', state: 'czeka', note: type === 'funkcjonalne' ? 'dokumentacja techniczna (Załącznik VII)' : 'notatka wydania' },
      { id: 'zatwierdzenie', label: 'Zatwierdzenie RM', state: 'czeka', note: 'zatwierdza Karolina Dąbrowska; kandydata zbuduje Jan Wójcik' }];
  }
  function createRelease(o) {
    var v = o.v, picked = o.scope || [], tasks = picked.filter(function (s) { return s.kind === 'task'; });
    LOCAL_REL[v] = { v: v, kind: 'release', line: o.line, type: o.type, state: 'planowane', planned: o.planned, candidate: null, author: 'jw', lead: 'kd', approver: 'kd', gates: gatesTemplate(o.type), psirt: o.psirt || null };
    REL[v] = { local: true, branch: BRANCH[o.line] || 'main @ a3f9c1e (gałąź release/' + o.line + ' przy zamrożeniu)',
      phases: [{ id: 'wymagania', label: 'Wymagania', state: 'w-toku', note: 'zakres z planu i git' }, { id: 'projekt', label: 'Projekt', state: 'czeka' }, { id: 'implementacja', label: 'Implementacja', state: 'czeka' },
        { id: 'weryfikacja', label: 'Weryfikacja', state: 'czeka' }, { id: 'wydanie', label: 'Wydanie', state: 'czeka' }, { id: 'utrzymanie', label: 'Utrzymanie', state: 'trwa', note: 'do końca wsparcia linii' }],
      cand: null, both: [], planOnly: tasks.map(function (s) { return [s.key, s.git ? s.from + ', do scalenia w release/' + o.line : 'w planie, ' + s.from]; }), gitOnly: [],
      findings: picked.filter(function (s) { return s.kind === 'finding'; }).map(function (s) { return s.key; }),
      backports: tasks.filter(function (s) { var t = D.task(s.key); return t.lines && t.lines.length > 1; }).map(function (s) { return s.key; }),
      installs: installsOnLine(o.line).filter(function (i) { return i.env === 'produkcja'; }).map(function (i) { return [i.id, v, 'po wydaniu ' + F.date(o.planned) + (o.type === 'bezpieczeństwa' ? '; aktualizacja bezpieczeństwa' : '')]; }),
      embargo: !!o.embargo };
    (addedRel[o.line] = addedRel[o.line] || []).push(v);
  }
  function dropRelease(v) {
    var r = LOCAL_REL[v];
    if (!r) return;
    addedRel[r.line] = (addedRel[r.line] || []).filter(function (x) { return x !== v; });
    delete LOCAL_REL[v]; delete REL[v];
  }

  // ----- Nowe wydanie: type, line, scope from git and the plan, the procedure "Wydanie" with its gates -----
  function newReleaseWindow(preset) {
    preset = preset || {};
    var pl = preset.line ? lineById(preset.line) : null;
    var st = { type: preset.type || (pl && pl.local && !lineReleases(pl).length ? 'funkcjonalne' : 'łatkowe'), line: preset.line || '2.4', planned: addDaysIso(TODAY, 14), psirt: '', embargo: true, picks: {} };
    function patchLines() { return productLines().filter(function (l) { return !l.local && supportToOf(l) && supportToOf(l) >= TODAY; }); }
    function newLines() { return productLines().filter(function (l) { return l.local && !lineReleases(l).length; }); }
    function lineOk() {
      if (st.type === 'funkcjonalne') { if (!newLines().some(function (l) { return l.id === st.line; })) st.line = newLines().length ? newLines()[0].id : ''; }
      else if (!patchLines().some(function (l) { return l.id === st.line; })) st.line = patchLines()[0].id;
    }
    function version() { return st.type === 'funkcjonalne' ? (st.line ? st.line + '.0' : nextLineId() + '.0') : nextPatch(st.line); }
    var w = PJ.window({ title: 'Nowe wydanie NextApp', icon: 'rocket', size: 'lg', body: '<div class="p08-nw" data-p08w="body"></div>',
      foot: '<span class="p08-foot-hint" data-p08w="hint"></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p08w="create">' + icon('check') + 'Utwórz wydanie</button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p08w="body"]');
        function scopeList() {
          if (!st.line) return [];
          var key = st.type + '|' + st.line, list = scopeFor(st.type, st.line);
          if (!st.picks[key]) { st.picks[key] = {}; list.forEach(function (s) { st.picks[key][s.key] = s.on; }); }
          list.forEach(function (s) { s.on = !!st.picks[key][s.key]; });
          return list;
        }
        function paint() {
          lineOk();
          var l = st.line ? lineById(st.line) : null, list = scopeList(), on = list.filter(function (s) { return s.on; });
          var lineSel = st.type === 'funkcjonalne'
            ? (newLines().length ? '<select class="select" name="line" aria-label="Linia">' + newLines().map(function (x) { return '<option value="' + x.id + '"' + (x.id === st.line ? ' selected' : '') + '>' + x.id + ' (nowa linia, wsparcie do ' + monthYear(x.supportTo) + ')</option>'; }).join('') + '</select>'
              : '<div class="pj-box is-warn p08-nw-box"><div class="pj-box-title">' + icon('git-branch') + 'Wydanie funkcjonalne otwiera linię ' + nextLineId() + '</div><div class="pj-box-text">Każda istotnie zmieniona wersja deklaruje własny okres wsparcia (wytyczne Komisji C/2026/6013 pkt 128, 131). Najpierw zadeklaruj linię i datę, którą klient zobaczy przy zakupie.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p08w="decl">' + icon('plus') + 'Zadeklaruj linię ' + nextLineId() + '…</button></div></div>')
            : '<select class="select" name="line" aria-label="Linia">' + patchLines().map(function (x) { return '<option value="' + x.id + '"' + (x.id === st.line ? ' selected' : '') + '>' + x.id + ' · ' + x.state + ' · wsparcie do ' + fullDate(supportToOf(x)) + '</option>'; }).join('') + '</select>';
          var warn23 = st.type === 'łatkowe' && st.line === '2.3' ? '<div class="pj-box is-warn p08-nw-box"><div class="pj-box-title">' + icon('alert') + 'Linia 2.3 kończy wsparcie 31.12.2026</div><div class="pj-box-text">Przejście 2.3 → 2.4 jest bezpłatne, więc poprawki błędów wydajemy w najnowszej linii (polityka organizacji, wzorem CRA art. 13 ust. 10). Do końca wsparcia linia 2.3 dostaje tylko poprawki bezpieczeństwa.</div></div>' : '';
          var psirts = D.psirt.filter(function (p) { return !p.lines || p.lines[st.line]; });
          host.innerHTML = '<section class="p08-nw-sec"><div class="p08-nw-h">1. Typ wydania</div><div class="p08-opts" role="radiogroup" aria-label="Typ wydania">' + REL_TYPES.map(function (t) {
              return '<button class="p08-opt' + (t[0] === st.type ? ' is-on' : '') + '" type="button" role="radio" aria-checked="' + (t[0] === st.type) + '" data-p08w-type="' + t[0] + '"><span class="p08-opt-head">' + icon(t[2]) + '<b>' + t[1] + '</b><span class="p08-opt-dot"></span></span><span class="p08-opt-desc">' + esc(t[3]) + '</span></button>';
            }).join('') + '</div></section>' +
            '<section class="p08-nw-sec"><div class="p08-nw-h">2. Linia i termin</div><div class="pj-form">' +
            '<label>Linia</label>' + lineSel +
            (st.line ? '<label>Wersja</label><input class="input p08-mono" name="v" value="' + esc(version()) + '" aria-label="Wersja" autocomplete="off" spellcheck="false"><span class="pj-form-hint p08-err" data-err="v" hidden></span>' +
              '<label>Planowane wydanie</label><input class="input" type="date" name="planned" value="' + st.planned + '" min="' + TODAY + '"' + (l && supportToOf(l) ? ' max="' + supportToOf(l) + '"' : '') + ' aria-label="Planowane wydanie"><span class="pj-form-hint p08-err" data-err="planned" hidden></span>' +
              '<span class="pj-form-hint">' + (l && supportToOf(l) ? 'Linia ' + esc(l.id) + ' jest wspierana do ' + (l.local ? monthYear(supportToOf(l)) : fullDate(supportToOf(l))) + '; wydanie musi wyjść przed tą datą.' : '') + '</span>' : '') +
            (st.type === 'bezpieczeństwa' && st.line ? '<label>Sprawa PSIRT</label><select class="select" name="psirt" aria-label="Sprawa PSIRT"><option value="">bez sprawy (znaleziska ze skanów)</option>' + psirts.map(function (p) { return '<option value="' + p.key + '"' + (p.key === st.psirt ? ' selected' : '') + '>' + p.key + ' · ' + esc(p.title) + '</option>'; }).join('') + '</select>' +
              '<label>Embargo</label><label class="p08-checkline"><input type="checkbox" name="embargo"' + (st.embargo ? ' checked' : '') + '> treść changelogu i advisory CSAF dopiero po publikacji poprawek wszystkich linii</label>' : '') +
            '</div>' + warn23 + '</section>' +
            (st.line ? '<section class="p08-nw-sec"><div class="p08-nw-h">3. Zakres z planu i git<span class="pj-muted">' + on.length + ' z ' + list.length + ' wybrane · gałąź ' + esc(BRANCH[st.line] || 'main @ a3f9c1e') + ' · zdarzenia GitLab 10:29</span></div>' +
              (list.length ? '<div class="p08-scope">' + list.map(function (s) {
                return '<label class="p08-scope-row"><input type="checkbox" data-p08w-pick="' + s.key + '"' + (s.on ? ' checked' : '') + '><span class="pj-type-dot" data-t="' + s.type + '"></span><span class="cell-2"><span class="cell-title">' + esc(s.title) + '</span><span class="cell-sub"><span class="pj-key">' + s.key + '</span> · ' + esc(s.from) + '</span></span>' +
                  (s.git ? PJ.st('info', 'w git', 'git-branch') : s.kind === 'finding' ? PJ.st('warn', 'znalezisko', 'shield') : PJ.st('muted', 'tylko plan')) + '</label>';
              }).join('') + '</div>' : '<div class="pj-muted p08-note">Brak kandydatów: wszystko z planu tej linii jest już w innym wydaniu.</div>') +
              '<div class="p08-nw-note">' + icon('info', 'icon-sm') + '<span>Zadania z gałęzią albo MR są zaznaczone, bo zmiany już są w git. Po zamrożeniu zakresu ekran Wydania porównuje gałąź wydania z planem (git kontra plan).</span></div></section>' +
              '<section class="p08-nw-sec"><div class="p08-nw-h">4. Procedura „Wydanie” i bramki<button class="pj-link" type="button" data-p08w="diagram">' + icon('workflow', 'icon-sm') + ' Diagram</button></div>' +
              PJ.procHtml({ proc: 'wydanie', step: 'kandydat', who: 'jw', due: st.planned, note: 'po utworzeniu wydania' }) +
              '<div class="p08-nw-gates">' + gatesTemplate(st.type).map(function (g) { return '<div class="p08-nw-gate">' + icon('circle-dot') + '<span class="cell-2"><span class="cell-title">' + esc(g.label) + '</span><span class="cell-sub">' + esc(g.note) + '</span></span></div>'; }).join('') + '</div>' +
              '<div class="p08-nw-note">' + icon('users', 'icon-sm') + '<span>Rozdział obowiązków: kandydata buduje ' + esc(D.person('jw').name) + ' (DevOps), zatwierdza ' + esc(D.person('kd').name) + ' (Release Manager).</span></div></section>' : '');
          PJ.hydrate(host);
          bd.querySelector('[data-p08w="hint"]').textContent = st.line ? 'NextApp ' + version() + ' · ' + st.type + ' · ' + on.length + ' ' + PJ.plural(on.length, 'pozycja', 'pozycje', 'pozycji') + ' w zakresie' : 'Najpierw zadeklaruj linię';
        }
        host.addEventListener('click', function (e) {
          var b = e.target.closest('[data-p08w-type], [data-p08w]');
          if (!b) return;
          if (b.hasAttribute('data-p08w-type')) { st.type = b.getAttribute('data-p08w-type'); paint(); return; }
          var a = b.getAttribute('data-p08w');
          if (a === 'decl') lineWindow({ fromRelease: true, onSaved: function (id) { st.line = id; paint(); } });
          else if (a === 'diagram') PJ.procDiagram('wydanie', 'kandydat', { due: st.planned });
        });
        host.addEventListener('change', function (e) {
          var n = e.target;
          if (n.hasAttribute('data-p08w-pick')) { st.picks[st.type + '|' + st.line][n.getAttribute('data-p08w-pick')] = n.checked; paint(); return; }
          if (n.name === 'line') { st.line = n.value; paint(); }
          else if (n.name === 'planned') st.planned = n.value;
          else if (n.name === 'psirt') { st.psirt = n.value; }
          else if (n.name === 'embargo') st.embargo = n.checked;
        });
        bd.querySelector('[data-p08w="create"]').addEventListener('click', function () {
          if (!st.line) { PJ.toast('Wydanie funkcjonalne potrzebuje nowej linii z zadeklarowanym okresem wsparcia', { tone: 'warn' }); return; }
          var l = lineById(st.line), v = (bd.querySelector('[name="v"]').value || '').trim(), planned = bd.querySelector('[name="planned"]').value;
          var vErr = !new RegExp('^' + st.line.replace('.', '\\.') + '\\.\\d+$').test(v) ? 'Wersja w linii ' + st.line + ' ma postać ' + st.line + '.N' : rel(v) ? 'Wersja ' + v + ' już istnieje' : '';
          if (!fieldErr(bd, 'v', vErr)) return;
          var to = supportToOf(l);
          var pErr = !planned ? 'Podaj planowaną datę' : planned < TODAY ? 'Data jest w przeszłości' : to && planned > to ? 'Po ' + (l.local ? monthYear(to) : fullDate(to)) + ' linia ' + l.id + ' nie jest wspierana' : '';
          if (!fieldErr(bd, 'planned', pErr)) return;
          var picked = scopeList().filter(function (s) { return s.on; });
          w.close();
          createRelease({ v: v, line: st.line, type: st.type, planned: planned, scope: picked, psirt: st.type === 'bezpieczeństwa' ? st.psirt : '', embargo: st.type === 'bezpieczeństwa' && st.embargo });
          var prev = current;
          renderLines(); select(v);
          PJ.toast('Utworzono NextApp ' + v + ' (' + st.type + ', linia ' + st.line + '), planowane ' + F.date(planned) + '. Procedura Wydanie: krok Kandydat (' + D.person('jw').name + ')', { icon: 'rocket', undo: function () { dropRelease(v); renderLines(); select(prev); } });
        });
        paint();
      } });
    return w;
  }
  function addDaysIso(iso, n) { var d = new Date((D.time.toMin(iso) + n * 1440) * 60000); return d.toISOString().slice(0, 10); }

  // ----- Nowa linia (or a later end of support of an existing one): date with justification, at least 5 years, information at purchase -----
  function lineWindow(o) {
    o = o || {};
    var edit = o.edit ? lineById(o.edit) : null;
    var st = { id: edit ? edit.id : nextLineId(), first: '2027-03-31', use: '', month: edit ? supportToOf(edit).slice(0, 7) : '', why: '', toUser: true, toSales: true, eolNotice: true, withRel: !o.fromRelease, notify: true };
    if (!edit) st.month = addYears(st.first, 5).slice(0, 7);
    function minMonth() { return addYears(st.first, 5).slice(0, 7); }
    var title = edit ? 'Koniec wsparcia linii ' + edit.id : 'Nowa linia wsparcia NextApp';
    var w = PJ.window({ title: title, icon: edit ? 'calendar' : 'git-branch', size: 'lg', body: '<div class="p08-nl" data-p08w="body"></div>',
      foot: '<span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p08w="save">' + icon('check') + (edit ? 'Zapisz nową datę' : 'Zadeklaruj linię') + '</button>',
      onOpen: function (bd) {
        var host = bd.querySelector('[data-p08w="body"]');
        function check() {
          if (edit) {
            var cur = supportToOf(edit).slice(0, 7);
            if (!st.month) return ['bad', 'Podaj miesiąc i rok końca wsparcia'];
            if (st.month < cur) return ['bad', 'Skrócenie okresu podanego klientom przy zakupie nie jest możliwe' + (contractsOnLine(edit.id).length ? ' (umowy: ' + contractsOnLine(edit.id).map(function (c) { return c.id; }).join(', ') + ')' : '') + '. Wcześniejszy koniec tylko aneksem za zgodą klientów.'];
            if (st.month === cur) return ['info', 'Data bez zmian: ' + monthYear(cur + '-01')];
            return ['ok', 'Przedłużenie z ' + monthYear(cur + '-01') + ' do ' + monthYear(st.month + '-01') + '. Wydane aktualizacje zostają dostępne 10 lat od wydania albo do nowej daty, zależnie od tego, co dłuższe.'];
          }
          if (!st.month) return ['bad', 'Podaj miesiąc i rok końca wsparcia'];
          if (st.use === 'krotszy') return st.month < minMonth() ? ['warn', 'Krócej niż 5 lat: dozwolone tylko, gdy oczekiwany czas używania jest krótszy (art. 13 ust. 8). Uzasadnienie musi to wykazać; trafi do dokumentacji technicznej.'] : ['ok', 'Okres co najmniej 5 lat od wydania linii.'];
          if (st.month < minMonth()) return ['bad', 'Krócej niż 5 lat od wydania linii: minimum ' + monthYear(minMonth() + '-01') + ' (CRA art. 13 ust. 8).'];
          if (st.use === '10' && st.month < addYears(st.first, 10).slice(0, 7)) return ['warn', 'Oczekiwany czas używania to 10 lat i dłużej, a okres jest krótszy. Według wytycznych Komisji (pkt 126) 5 lat to zabezpieczenie, nie wartość domyślna: okres powinien odpowiadać czasowi używania.'];
          return ['ok', 'Spełnia minimum 5 lat od wydania linii (najwcześniej ' + monthYear(minMonth() + '-01') + ').'];
        }
        function paintCheck() {
          var c = check(), el = host.querySelector('[data-p08w="check"]');
          el.className = 'span p08-check is-' + (c[0] === 'bad' ? 'warn' : c[0]) + ' p08-nl-check' + (c[0] === 'bad' ? ' is-bad' : '');
          el.innerHTML = icon(c[0] === 'ok' ? 'check-circle' : c[0] === 'info' ? 'info' : 'alert') + '<span><b>' + esc(c[1]) + '</b></span>';
          var pv = host.querySelector('[data-p08w="preview"]');
          if (pv) pv.textContent = 'NextApp ' + st.id + ': aktualizacje bezpieczeństwa do ' + (st.month ? monthYear(st.month + '-01') : '…') + ' (miesiąc i rok końca okresu wsparcia).';
        }
        function paint() {
          host.innerHTML = '<div class="pj-form">' +
            '<label>Produkt</label><div class="p08-static">Solutio (NextApp)</div>' +
            '<label>Wersja linii</label><input class="input p08-mono" name="id" value="' + esc(st.id) + '"' + (edit ? ' readonly' : '') + ' aria-label="Wersja linii" autocomplete="off" spellcheck="false"><span class="pj-form-hint p08-err" data-err="id" hidden></span>' +
            (edit ? '<label>Obecnie</label><div class="p08-static">wsparcie do ' + fullDate(supportToOf(edit)) + ' · podane klientom przy zakupie' + (contractsOnLine(edit.id).length ? ' (' + contractsOnLine(edit.id).map(function (c) { return c.id; }).join(', ') + ')' : '') + '</div>'
              : '<label>Pierwsze wydanie</label><input class="input" type="date" name="first" value="' + st.first + '" min="' + TODAY + '" aria-label="Pierwsze wydanie linii"><span class="pj-form-hint">Od tej daty liczy się okres wsparcia linii.</span>' +
                '<label>Oczekiwany czas używania</label><select class="select" name="use" aria-label="Oczekiwany czas używania"><option value="">wybierz</option><option value="krotszy"' + (st.use === 'krotszy' ? ' selected' : '') + '>krócej niż 5 lat</option><option value="5-9"' + (st.use === '5-9' ? ' selected' : '') + '>5-9 lat</option><option value="10"' + (st.use === '10' ? ' selected' : '') + '>10 lat i dłużej (systemy budynkowe, BMS)</option></select><span class="pj-form-hint p08-err" data-err="use" hidden></span>' +
                '<span class="pj-form-hint">Rozsądne oczekiwania użytkowników, charakter produktu, okresy wsparcia kluczowych komponentów (art. 13 ust. 8).</span>') +
            '<label>Koniec wsparcia</label><input class="input" type="month" name="month" value="' + st.month + '" aria-label="Koniec wsparcia (miesiąc i rok)"><span class="pj-form-hint p08-err" data-err="month" hidden></span>' +
            '<div class="span" data-p08w="check"></div>' +
            '<label>Uzasadnienie</label><textarea class="textarea" name="why" rows="3" placeholder="' + (edit ? 'Dlaczego wsparcie się wydłuża? Np. umowy klientów sięgają dalej.' : 'Np. instalacje DCIM u klientów pracują 8-10 lat; wsparcie .NET 10 LTS do 11.2028, obraz bazowy Debian 13 do 2030.') + '">' + esc(st.why) + '</textarea><span class="pj-form-hint p08-err" data-err="why" hidden></span>' +
            '<span class="pj-form-hint">Informacje użyte do ustalenia okresu trafiają do dokumentacji technicznej (Załącznik VII pkt 4). Każda istotnie zmieniona wersja deklaruje własny okres (wytyczne C/2026/6013 pkt 128, 131).</span>' +
            '</div>' +
            '<section class="p08-nl-info"><div class="pj-sec-title">' + icon('mail') + (edit ? 'Informacja dla klientów' : 'Informacja dla klientów przy zakupie') + '</div>' +
            '<div class="p08-nl-preview" data-p08w="preview"></div>' +
            (edit ? '<label class="p08-checkline"><input type="checkbox" name="notify"' + (st.notify ? ' checked' : '') + '> e-mail do kontaktów umów linii ' + esc(edit.id) + ' (' + installsOnLine(edit.id).map(function (i) { return D.client(i.client).short; }).filter(function (x, i, a) { return a.indexOf(x) === i; }).join(', ') + ') o przedłużeniu</label>'
              : '<label class="p08-checkline"><input type="checkbox" name="toUser"' + (st.toUser ? ' checked' : '') + '> informacje dla użytkownika (Załącznik II pkt 7) i strona produktu</label>' +
                '<label class="p08-checkline"><input type="checkbox" name="toSales"' + (st.toSales ? ' checked' : '') + '> Sprzedaż: data w ofertach i części serwisowej umów (data podawana przy zakupie, art. 13 ust. 19)</label>' +
                '<label class="p08-checkline"><input type="checkbox" name="eolNotice"' + (st.eolNotice ? ' checked' : '') + '> przypomnienie klientom przed końcem wsparcia (90 dni wcześniej, razem z szansą odnowienia)</label>') +
            '<div class="p08-nw-note">' + icon('download', 'icon-sm') + '<span>Wydane aktualizacje bezpieczeństwa linii zostają dostępne co najmniej 10 lat od wydania albo do końca wsparcia, zależnie od tego, co dłuższe: polityka organizacji i zobowiązania umowne; dla wydań wprowadzonych od 11.12.2027 także CRA art. 13 ust. 9.</span></div></section>' +
            (edit || o.fromRelease ? '' : '<label class="p08-checkline p08-nl-rel"><input type="checkbox" name="withRel"' + (st.withRel ? ' checked' : '') + '> utwórz od razu wydanie <span class="pj-key">' + esc(st.id) + '.0</span> (funkcjonalne) na datę pierwszego wydania</label>');
          paintCheck();
        }
        host.addEventListener('input', function (e) {
          var n = e.target;
          if (n.name === 'month') { st.month = n.value; paintCheck(); }
          else if (n.name === 'first') { st.first = n.value || st.first; paintCheck(); }
          else if (n.name === 'why') st.why = n.value;
          else if (n.name === 'id') { st.id = n.value.trim(); paintCheck(); var rl = host.querySelector('.p08-nl-rel .pj-key'); if (rl) rl.textContent = st.id + '.0'; }
        });
        host.addEventListener('change', function (e) {
          var n = e.target;
          if (n.name === 'use') { st.use = n.value; paintCheck(); }
          else if (n.type === 'checkbox') st[n.name] = n.checked;
        });
        bd.querySelector('[data-p08w="save"]').addEventListener('click', function () {
          if (!edit) {
            var idErr = !/^\d+\.\d+$/.test(st.id) ? 'Wersja linii ma postać 2.6' : lineById(st.id) ? 'Linia ' + st.id + ' już istnieje' : '';
            if (!fieldErr(bd, 'id', idErr)) return;
            if (!fieldErr(bd, 'use', st.use ? '' : 'Wybierz oczekiwany czas używania')) return;
          }
          var c = check();
          if (!fieldErr(bd, 'month', c[0] === 'bad' ? c[1] : '')) return;
          if (edit && c[0] === 'info') { PJ.toast('Data końca wsparcia bez zmian', { tone: 'info' }); return; }
          if (!fieldErr(bd, 'why', st.why.trim().length < 20 ? 'Uzasadnienie jest wymagane (co najmniej jedno pełne zdanie)' : '')) return;
          w.close();
          var to = lastDayOfMonth(st.month);
          if (edit) {
            var was = lineOver[edit.id] ? lineOver[edit.id].supportTo : null;
            lineOver[edit.id] = lineOver[edit.id] || {};
            lineOver[edit.id].supportTo = to; lineOver[edit.id].why = st.why.trim();
            renderLines();
            PJ.toast('Wsparcie linii ' + edit.id + ' przedłużone do ' + monthYear(to) + (st.notify ? '; e-mail do klientów linii przygotowany' : ''), { undo: function () { if (was) lineOver[edit.id].supportTo = was; else delete lineOver[edit.id].supportTo; renderLines(); } });
            return;
          }
          var line = { id: st.id, product: 'nextapp', state: 'planowana', supportTo: to, supportNote: 'do ' + monthYear(to), releases: [], local: true, first: st.first, justification: st.why.trim(),
            note: 'pierwsze wydanie ' + st.id + '.0 planowane ' + fullDate(st.first) + '; gałąź release/' + st.id + ' powstanie przy zamrożeniu zakresu' };
          LOCAL_LINES.unshift(line);
          var prev = current, relV = st.withRel ? st.id + '.0' : null;
          if (relV) createRelease({ v: relV, line: st.id, type: 'funkcjonalne', planned: st.first, scope: [] });
          renderLines();
          if (relV) select(relV);
          if (o.onSaved) o.onSaved(st.id);
          PJ.toast('Linia ' + st.id + ' zadeklarowana: wsparcie do ' + monthYear(to) + (st.toSales ? '; data trafi do ofert i umów' : '') + (relV ? '; utworzono wydanie ' + relV : ''), { icon: 'git-branch', undo: function () {
            if (relV) dropRelease(relV);
            LOCAL_LINES = LOCAL_LINES.filter(function (x) { return x !== line; });
            renderLines(); select(prev);
          } });
        });
        paint();
      } });
    return w;
  }

  // ----- Koniec wsparcia: customers of the line from installations, free move to the next line, updates for 10 years, open PSIRT cases -----
  function endWindow(id) {
    var l = lineById(id), to = supportToOf(l), insts = installsOnLine(id), contracts = contractsOnLine(id);
    if (lineOver[id] && lineOver[id].announced) { PJ.toast('Koniec wsparcia linii ' + id + ' jest już ogłoszony (' + F.date(lineOver[id].announced.at) + ')', { tone: 'info' }); return null; }
    var daysLeft = to ? Math.round((D.time.toMin(to) - D.time.toMin(TODAY)) / 1440) : null;
    if (!lineReleases(l).length || !to || daysLeft > 90) {
      var reason = !lineReleases(l).length ? 'Linia ' + id + ' nie ma jeszcze wydania, więc nie ma czego kończyć. Zmień datę w deklaracji linii albo cofnij jej utworzenie.'
        : !to ? 'Linia ' + id + ' nie ma zadeklarowanego okresu wsparcia.'
        : 'Wsparcie linii ' + id + ' jest obiecane do ' + fullDate(to) + ': to data podana klientom przy zakupie' + (contracts.length ? ' (' + contracts.map(function (c) { return c.id; }).join(', ') + ')' : '') + '. Wcześniejsze zakończenie wymaga zgody klientów (aneks); koniec wsparcia ogłasza się w ostatnich 90 dniach.';
      return PJ.impactWindow({ title: 'Koniec wsparcia linii ' + id, icon: 'git-branch', windowIcon: 'calendar', name: 'NextApp ' + id, kicker: esc(l.state) + (to ? ' · wsparcie do ' + (l.local ? monthYear(to) : fullDate(to)) : ''),
        blocks: [reason], blockTitle: 'Zakończenie wsparcia teraz jest niedostępne', blockTip: 'Zakończenie zablokowane: ' + reason,
        gone: insts.map(function (i) { return ['building', esc(D.client(i.client).name) + ' · ' + esc(i.env) + ' <span class="pj-key">' + esc(i.version) + '</span>', 'straciłby poprawki bezpieczeństwa przed obiecaną datą']; }), goneTitle: 'Kogo by dotknęło',
        confirm: 'Zakończ wsparcie', confirmIcon: 'calendar' });
    }
    var next = productLines().filter(function (x) { return !x.local && x.state === 'wspierana'; }).sort(function (a, b) { return a.id < b.id ? -1 : 1; })[0];
    var clients = insts.filter(function (i, k, a) { return a.findIndex(function (z) { return z.client === i.client; }) === k; }).map(function (i) { return D.client(i.client); });
    var contacts = [];
    clients.forEach(function (c) { var svc = D.contract(c.contract).service.contacts; svc.filter(function (x) { return x.role === 'techniczny' || x.role === 'bezpieczeństwa'; }).forEach(function (x) { contacts.push({ c: c, x: x }); }); });
    var deals = D.deals.filter(function (d) { return clients.some(function (c) { return d.company === c.ref; }) && d.title.indexOf(id) >= 0; });
    var cases = D.psirt.filter(function (p) { return p.lines && p.lines[id]; });
    var rels = lineReleases(l).map(function (v) { var r = rel(v), d = r.released || r.planned, until = addYears(d, 10) > to ? addYears(d, 10) : to; return [v, r, until]; });
    var mail = 'Dzień dobry,\n\nzgodnie z informacją przekazaną przy zakupie wsparcie NextApp ' + id + ' kończy się ' + fullDate(to) + '. Do tego dnia linia ' + id + ' dostaje poprawki bezpieczeństwa; ostatnie wydanie to ' + lineReleases(l).slice(-1)[0] + '.\n\n' +
      'Przejście na NextApp ' + (next ? next.id : '') + ' jest bezpłatne w ramach umowy (licencja i aktualizacje bez dodatkowej opłaty). Wsparcie linii ' + (next ? next.id + ' trwa do ' + fullDate(next.supportTo) : '') + '.\n\n' +
      'Wydane aktualizacje linii ' + id + ' pozostaną do pobrania co najmniej 10 lat od ich wydania.\n\nZespół Solutio, wsparcie@solutio.pl';
    var w = PJ.impactWindow({ title: 'Koniec wsparcia linii ' + id, icon: 'git-branch', windowIcon: 'calendar', name: 'NextApp ' + id,
      kicker: 'wsparcie do ' + fullDate(to) + ' · zostało ' + daysLeft + ' ' + PJ.plural(daysLeft, 'dzień', 'dni', 'dni') + ' · wydania ' + esc(lineReleases(l).join(', ')),
      goneTitle: 'Co kończy się ' + fullDate(to), goneIcon: 'calendar',
      gone: [['shield', 'Poprawki bezpieczeństwa i błędów dla linii ' + esc(id), 'ostatnie wydanie: ' + esc(lineReleases(l).slice(-1)[0]) + '; po ' + fullDate(to) + ' bez poprawek (polityka organizacji; część II Załącznika I nie dotyczy wydań sprzed 11.12.2027)'],
        ['git-branch', 'Backporty do gałęzi release/' + esc(id), 'nowe zadania nie dostaną kolumny ' + esc(id) + ' w macierzy backportów']],
      stays: rels.map(function (x) { return ['download', 'Aktualizacja <b>' + esc(x[0]) + '</b> dostępna do ' + fullDate(x[2]), (x[1].released ? 'wydana ' + fullDate(x[1].released) : 'planowana ' + fullDate(x[1].planned)) + '; co najmniej 10 lat od wydania (polityka organizacji i zobowiązania umowne)']; })
        .concat([['shield-alert', 'Zgłoszenia z art. 14 dla linii ' + esc(id), 'obowiązują także po końcu wsparcia (art. 69 ust. 3, wytyczne Komisji pkt 210): to obowiązek prawny'], ['archive', 'Dokumentacja techniczna i dowody linii ' + esc(id), 'przechowywane co najmniej 10 lat (polityka organizacji, wzorem CRA art. 13 ust. 13)']]),
      extra: '<section class="pj-del-sec is-info p08-eol"><div class="pj-sec-title">' + icon('users') + 'Klienci na linii ' + esc(id) + ' (z instalacji)</div>' +
          insts.map(function (i) { return '<div class="pj-del-line">' + icon('building') + '<span class="cell-2"><span class="cell-title">' + esc(D.client(i.client).name) + ' · ' + esc(i.env) + ' <span class="pj-key">' + esc(i.version) + '</span></span><span class="cell-sub">umowa ' + esc(D.client(i.client).contract) + ': ' + esc(D.contract(D.client(i.client).contract).service.supportPeriod) + '</span></span></div>'; }).join('') +
          '<label class="p08-checkline"><input type="checkbox" name="mail" checked> wyślij komunikat e-mailem do ' + contacts.length + ' ' + PJ.plural(contacts.length, 'kontaktu', 'kontaktów', 'kontaktów') + ' z umów: ' + esc(contacts.map(function (k) { return k.x.name + ' <' + k.x.email + '>'; }).join(', ')) + '</label>' +
          '<details class="p08-mail"><summary>Podgląd komunikatu</summary><pre>' + esc(mail) + '</pre></details></section>' +
        (next ? '<section class="pj-del-sec is-ok p08-eol"><div class="pj-sec-title">' + icon('arrow-r') + 'Bezpłatne przejście na ' + esc(next.id) + '</div>' +
          '<div class="pj-del-line">' + icon('check-circle') + '<span class="cell-2"><span class="cell-title">Licencja i aktualizacje ' + esc(next.id) + ' bez opłaty, wsparcie do ' + fullDate(next.supportTo) + '</span><span class="cell-sub">warunek CRA art. 13 ust. 10: w okresie wsparcia wolno łatać tylko najnowszą wersję, gdy przejście na nią jest bezpłatne. Zakup sprzętu albo zasadnicza zmiana infrastruktury to koszt dodatkowy (wytyczne pkt 130).</span></span></div>' +
          deals.map(function (d) { return '<div class="pj-del-line">' + icon('trending-up') + '<span class="cell-2"><span class="cell-title">Szansa „' + esc(d.title) + '” · ' + esc(d.stage) + ' · ' + F.int(d.value) + ' zł · ' + d.probability + '%</span><span class="cell-sub">usługa migracji (prace wdrożeniowe), nie opłata za wersję ' + esc(next.id) + ' · prowadzi ' + esc(D.person(d.owner).name) + ' · <a href="p30-szanse.html?projekt=' + esc(d.project) + '">Otwórz w Sprzedaży</a></span></span></div>'; }).join('') + '</section>' : '') +
        (cases.length ? '<div class="pj-box is-warn p08-eol-warn"><div class="pj-box-title">' + icon('shield-alert') + 'Otwarta sprawa PSIRT dotyka linii ' + esc(id) + '</div><div class="pj-box-text">' + cases.map(function (p) {
            return '<b>' + esc(p.key) + '</b> (' + esc(p.sev) + (p.exploited ? ', aktywnie wykorzystywana' : '') + '): linia ' + esc(id) + ' ' + esc(p.lines[id]) + (p.clocks.final ? '; raport końcowy do ' + F.dt(p.clocks.final.due) : '') + '.';
          }).join('<br>') + ' Koniec wsparcia przed zamknięciem sprawy wymaga uzasadnienia: klienci linii muszą dostać poprawkę przed ' + fullDate(to) + ' albo przejść na ' + (next ? esc(next.id) : 'nowszą linię') + '.</div>' +
          '<label class="p08-eol-why"><span>Uzasadnienie</span><textarea class="textarea" name="eol-why" rows="2" placeholder="Np. 2.3.10 z poprawką wychodzi 11.12, przed końcem wsparcia; Wodociągi dostaną ją przed przejściem na 2.4."></textarea></label></div>' : '') +
        '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Komunikatu do klientów nie da się cofnąć</div><div class="pj-box-text">Do ' + fullDate(to) + ' wsparcie da się przedłużyć (menu linii „Zmień koniec wsparcia”), ale wysłanego e-maila nie da się odwołać.</div></div>',
      typeName: 'NextApp ' + id, confirm: 'Zakończ wsparcie ' + fullDate(to), confirmIcon: 'calendar',
      onConfirm: function (bd) {
        var sent = bd.querySelector('[name="mail"]') && bd.querySelector('[name="mail"]').checked;
        lineOver[id] = lineOver[id] || {};
        lineOver[id].announced = { at: D.NOW, by: D.me, notified: sent ? clients.map(function (c) { return c.short; }) : ['nikt'], why: (bd.querySelector('[name="eol-why"]') || {}).value || '' };
        renderLines();
        if (doc.querySelector('.pj-ctx[data-state="full"]')) lineCtx(id);
        PJ.toast('Koniec wsparcia NextApp ' + id + ' zatwierdzony na ' + fullDate(to) + (sent ? '. Komunikat wysłany: ' + clients.map(function (c) { return c.short; }).join(', ') + ' (' + contacts.length + ' ' + PJ.plural(contacts.length, 'kontakt', 'kontakty', 'kontaktów') + ')' : '') + '. Ostatnie wydanie linii: ' + lineReleases(l).slice(-1)[0], { icon: 'calendar', duration: 7000 });
      }, validate: cases.length ? function (el) { var t = el.querySelector('[name="eol-why"]'); if (t.value.trim().length < 20) { t.classList.add('is-invalid'); t.focus(); return 'Otwarta sprawa PSIRT: wpisz uzasadnienie (co najmniej jedno pełne zdanie)'; } return ''; } : null });
    return w;
  }

  // ----- Anuluj wydanie przed publikacją -----
  function cancelWindow(v) {
    var r = rel(v), x = relData(v);
    if (cancelled[v]) { PJ.toast('Wydanie ' + v + ' jest już anulowane', { tone: 'info' }); return null; }
    if (r.state === 'wydane') return PJ.impactWindow({ title: 'Anulować wydanie ' + v + '?', icon: 'rocket', name: 'NextApp ' + v, kicker: esc(r.type) + ' · wydane ' + fullDate(r.released),
      blocks: ['Wydanie ' + v + ' jest opublikowane ' + fullDate(r.released) + '. Opublikowanego wydania nie da się anulować: klienci je instalują, a polityka organizacji i zobowiązania umowne utrzymują aktualizację dostępną co najmniej 10 lat od wydania. Poprawki idą w następnym wydaniu linii.'],
      blockTitle: 'Anulowanie niedostępne', blockTip: 'Wydanie jest opublikowane', confirm: 'Anuluj wydanie', confirmIcon: 'x-circle',
      extra: '<div class="pj-box"><div class="pj-box-title">' + icon('plus') + 'Zamiast tego</div><div class="pj-box-text">Poprawka idzie w następnym wydaniu linii ' + esc(r.line) + '.</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p08-alt-rel="' + esc(r.line) + '">' + icon('plus') + 'Nowe wydanie w linii ' + esc(r.line) + '</button></div></div>' });
    var keys = x ? x.both.concat(x.planOnly.map(function (p) { return p[0]; })) : [];
    var rd = x && x.cand ? D.testRounds.filter(function (z) { return z.id === x.cand.round; })[0] : null;
    var tickets = D.tickets.filter(function (t) { return t.fixRelease === v; });
    var cases = [];
    keys.forEach(function (k) { var t = D.task(k); if (t && t.psirt && cases.indexOf(t.psirt) < 0) cases.push(t.psirt); });
    if (r.psirt && cases.indexOf(r.psirt) < 0) cases.push(r.psirt);
    var lineInst = installsOnLine(r.line).filter(function (i) { return i.env === 'produkcja'; });
    var w = PJ.impactWindow({ title: 'Anulować wydanie ' + v + '?', icon: 'rocket', windowIcon: 'x-circle', name: 'NextApp ' + v,
      kicker: esc(r.type) + ' · linia ' + esc(r.line) + ' · planowane ' + fullDate(r.planned) + (r.candidate ? ' · kandydat ' + esc(r.candidate) : ''),
      goneTitle: 'Zniknie z planu',
      gone: [['rocket', 'Plan wydania <b>' + esc(v) + '</b> i termin ' + fullDate(r.planned), 'wydanie dostaje stan „anulowane”; numer wersji nie przepada'],
        ['workflow', 'Instancja procedury Wydanie', 'krok ' + (r.state === 'stabilizacja' ? 'Testy regresji' : 'Kandydat') + '; bramki przestają być liczone']]
        .concat(x && x.cand ? [['git-commit', 'Kandydat <span class="pj-key">' + esc(x.cand.tag) + '</span> ' + (x.cand.built ? 'i środowisko ' + esc(x.cand.env) : '(jeszcze niezbudowany)'), x.cand.built ? 'środowisko wygaśnie z TTL; obraz zostaje w rejestrze z oznaczeniem' : 'nie powstanie']] : [])
        .concat(rd ? [['flask', 'Runda testów „' + esc(rd.title) + '”', rd.passed ? rd.passed + ' zdanych wyników zostaje w historii' : 'nierozpoczęta, zniknie']] : []),
      stays: [['board', '<b>' + keys.length + '</b> ' + PJ.plural(keys.length, 'zadanie wraca', 'zadania wracają', 'zadań wraca') + ' do planu linii ' + esc(r.line), keys.join(', ') || 'brak zadań'],
        ['git-branch', 'Commity w gałęzi release/' + esc(r.line), 'następne wydanie linii je przejmie'],
        ['server', 'Instalacje klientów zostają na obecnych wersjach', lineInst.map(function (i) { return D.client(i.client).short + ' ' + i.version; }).join(', ') || 'brak instalacji na linii'],
        ['audit', 'Wpis w historii linii', 'kto, kiedy i dlaczego anulował']],
      extra: (tickets.length ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('briefcase') + 'Zgłoszenia klientów czekają na to wydanie</div><div class="pj-box-text">' + tickets.map(function (t) { return '<b>' + esc(t.key) + '</b> (' + esc(D.client(t.client).short) + ', ' + esc(t.p) + '): rozwiązanie do ' + F.dt(t.clocks.resolve.due) + '; bez ' + esc(v) + ' zostaje bez planu poprawki'; }).join('<br>') + '</div></div>' : '') +
        (cases.length ? '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('shield-alert') + 'Wydanie niesie poprawkę sprawy PSIRT</div><div class="pj-box-text">' + cases.map(function (k) {
          var p = D.psirt.filter(function (z) { return z.key === k; })[0], who = (p.notify || []).filter(function (n) { return n.version.indexOf(r.line + '.') === 0; }).map(function (n) { return D.client(n.client).short + ' (' + n.version + ')'; });
          return '<b>' + esc(k) + '</b> ' + (p.exploited ? '(aktywnie wykorzystywana)' : '') + ': ' + (who.length ? esc(who.join(', ')) + ' zostają na wersji podatnej' : 'linia ' + esc(r.line) + ' zostaje bez poprawki') + '.';
        }).join('<br>') + ' Wskaż w powodzie, którym wydaniem pójdzie poprawka.</div></div>' : '') +
        '<label class="p08-eol-why"><span>Powód anulowania</span><textarea class="textarea" name="cancel-why" rows="2" placeholder="Np. poprawki 2.4.4 pójdą w 2.4.5 razem z NA-232; Energetyka dostaje osobną poprawkę NA-231."></textarea></label>',
      undo: 'Do publikacji plan wydania da się przywrócić: toast „Cofnij”, przycisk „Przywróć plan wydania” albo menu wydania.',
      confirm: 'Anuluj wydanie ' + v, confirmIcon: 'x-circle',
      onConfirm: function (bd) {
        cancelled[v] = { at: D.NOW, by: D.me, reason: bd.querySelector('[name="cancel-why"]').value.trim() };
        renderLines(); render();
        PJ.toast('Wydanie ' + v + ' anulowane; ' + keys.length + ' ' + PJ.plural(keys.length, 'zadanie wróciło', 'zadania wróciły', 'zadań wróciło') + ' do planu linii ' + r.line, { icon: 'x-circle', undo: function () { delete cancelled[v]; renderLines(); render(); } });
      }, validate: function (el) { var t = el.querySelector('[name="cancel-why"]'); if (t.value.trim().length < 10) { t.classList.add('is-invalid'); t.focus(); return 'Wpisz powód anulowania: trafi do historii linii'; } return ''; } });
    return w;
  }
  function restoreRelease(v) {
    var c = cancelled[v];
    if (!c) return;
    delete cancelled[v];
    renderLines(); render();
    PJ.toast('Plan wydania ' + v + ' przywrócony; zadania wróciły do wydania', { icon: 'restore', undo: function () { cancelled[v] = c; renderLines(); render(); } });
  }
  function editReleaseWindow(v) {
    var r = rel(v), l = lineById(r.line), to = supportToOf(l);
    var tickets = D.tickets.filter(function (t) { return t.fixRelease === v; });
    var w = PJ.window({ title: 'Edytuj wydanie ' + v, icon: 'edit', size: 'sm',
      body: '<div class="pj-form"><label>Planowane wydanie</label><input class="input" type="date" name="planned" value="' + r.planned + '" min="' + TODAY + '"' + (to ? ' max="' + to + '"' : '') + ' aria-label="Planowane wydanie"><span class="pj-form-hint p08-err" data-err="planned" hidden></span>' +
        '<label>Powód zmiany</label><textarea class="textarea" name="why" rows="2" placeholder="Trafi do historii wydania"></textarea><span class="pj-form-hint p08-err" data-err="why" hidden></span>' +
        (tickets.length ? '<span class="pj-form-hint span">' + icon('briefcase', 'icon-sm') + ' Na to wydanie czeka: ' + tickets.map(function (t) { return t.key + ' (termin rozwiązania ' + F.dt(t.clocks.resolve.due) + ')'; }).join(', ') + '. Zegar zgłoszenia przeliczy prognozę.</span>' : '') +
        '<span class="pj-form-hint span">Typu i linii nie zmienia się: inne wydanie zakłada się od nowa. Zmianę dostaje Release Manager (Karolina Dąbrowska).</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p08w="save">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p08w="save"]').addEventListener('click', function () {
          var d = bd.querySelector('[name="planned"]').value, why = bd.querySelector('[name="why"]').value.trim();
          if (!fieldErr(bd, 'planned', !d ? 'Podaj datę' : d < TODAY ? 'Data jest w przeszłości' : to && d > to ? 'Po ' + fullDate(to) + ' linia ' + l.id + ' nie jest wspierana' : d === r.planned ? 'Data bez zmian' : '')) return;
          if (!fieldErr(bd, 'why', why.length < 10 ? 'Podaj powód zmiany' : '')) return;
          var was = r.planned;
          w.close(); r.planned = d; renderLines(); render();
          var late = tickets.filter(function (t) { return d + 'T23:59' > t.clocks.resolve.due; });
          PJ.toast('Wydanie ' + v + ' przesunięte na ' + F.date(d) + (late.length ? '; po terminie: ' + late.map(function (t) { return t.key; }).join(', ') : ''), { tone: late.length ? 'warn' : undefined, undo: function () { r.planned = was; renderLines(); render(); } });
        });
      } });
    return w;
  }

  // =============================================================================
  // Events
  // =============================================================================
  function select(v) { current = v; PJ.ui.set('release:' + PRODUCT, v); render(); }
  doc.addEventListener('click', function (e) {
    var alt = e.target.closest && e.target.closest('[data-p08-alt-rel]');
    if (alt) { PJ.closeWindow(); newReleaseWindow({ line: alt.getAttribute('data-p08-alt-rel') }); return; }
    var t = e.target.closest && e.target.closest('[data-rel], [data-line-open], [data-gate], [data-phase], [data-p08-act], [data-view], [data-variant], [data-lang]');
    if (!t || !doc.querySelector('.app').contains(t)) return;
    if (t.hasAttribute('data-rel')) { select(t.getAttribute('data-rel')); return; }
    if (t.hasAttribute('data-line-open')) { lineCtx(t.getAttribute('data-line-open')); return; }
    if (t.hasAttribute('data-gate')) { gateCtx(t.getAttribute('data-gate')); return; }
    if (t.hasAttribute('data-phase')) { phaseCtx(t.getAttribute('data-phase')); return; }
    if (t.hasAttribute('data-view')) { setView(t.getAttribute('data-view')); return; }
    if (t.hasAttribute('data-variant')) { cl.variant = t.getAttribute('data-variant'); PJ.ui.set('clVariant', cl.variant); render(); return; }
    if (t.hasAttribute('data-lang')) { cl.lang = t.getAttribute('data-lang'); PJ.ui.set('clLang', cl.lang); render(); return; }
    var act = t.getAttribute('data-p08-act');
    if (act === 'compare') compareAgain();
    else if (act === 'unsure') { cl.unsureOnly = !cl.unsureOnly; render(); }
    else if (act === 'copy') PJ.copy(clText(current), 'Changelog ' + current + ' skopiowany (' + VARIANTS.filter(function (x) { return x[0] === cl.variant; })[0][1].toLowerCase() + ', ' + cl.lang.toUpperCase() + ')');
    else if (act === 'approve-cl') approveChangelog();
    else if (act === 'open-cl') setView('changelog');
    else if (act === 'remind-jm') PJ.toast('Przypomnienie wysłane Joannie Mazur: decyzja VEX F-1042 blokuje bramkę 2.5.0', { undo: function () {} });
    else if (act === 'hotfix') hotfixWindow();
    else if (act === 'end-line') endWindow(t.getAttribute('data-line-id'));
    else if (act === 'new-rel') newReleaseWindow({ line: t.getAttribute('data-line-id') });
    else if (act === 'restore-rel') restoreRelease(current);
    else if (act === 'notify-eol') PJ.toast('E-mail do Wodociągów: koniec wsparcia 2.3 31.12, bezpłatne przejście na 2.4', { undo: function () {} });
  });
  function setView(v) {
    view = v;
    viewEl.querySelectorAll('[data-view]').forEach(function (b) { b.classList.toggle('active', b.getAttribute('data-view') === v); });
    render();
  }
  searchEl.addEventListener('input', applySearch);
  function approveChangelog() {
    var list = clEntries(current).filter(function (e) { return e.unsure; });
    var w = PJ.window({ title: 'Zatwierdź changelog ' + current, icon: 'file-text', size: 'sm',
      body: '<div class="pj-form"><span class="p08-win-text">' + list.length + ' ' + PJ.plural(list.length, 'zdanie jest niepewne', 'zdania są niepewne', 'zdań jest niepewnych') + '. Po zatwierdzeniu zostaną w szkicu z oznaczeniem i wypadną z publikacji, jeśli zadanie nie trafi do wydania.</span>' +
        list.map(function (e) { return '<div class="p08-win-line">' + icon('alert') + '<span>' + esc(e.pl) + '<em>' + esc(e.unsure) + '</em></span></div>'; }).join('') + '<span class="pj-form-hint">Zatwierdzasz wszystkie trzy warianty w obu językach. Bramka Changelog zostanie spełniona.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Wróć</button><button class="btn btn-primary" type="button" data-ok>' + icon('check') + 'Zatwierdź</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-ok]').addEventListener('click', function () {
          w.close();
          gateOverride[current + ':changelog'] = 'ok';
          render();
          PJ.toast('Changelog ' + current + ' zatwierdzony; bramka Changelog spełniona', { undo: function () { delete gateOverride[current + ':changelog']; render(); } });
        });
      } });
  }
  function hotfixWindow() {
    var w = PJ.window({ title: 'Poprawka dla Energetyki przed 08.12', icon: 'rocket', size: 'sm',
      body: '<div class="pj-form"><label>Wariant</label><select class="select" name="v"><option value="a">Przyspieszyć 2.4.4 na 07.12 (runda skrócona do importu OPC i raportów)</option><option value="b">Osobna poprawka 2.4.3 tylko dla Energetyki z NA-231</option><option value="c">Uzgodnić z klientem nowy termin (obejście działa)</option></select>' +
        '<span class="pj-form-hint">Termin rozwiązania EC-118: 08.12 08:50 (Premium 24/7, 5 dni rob.). Obejście: import w paczkach po 50 tys.</span><label>Komentarz dla Release Managera</label><textarea class="textarea" name="c">Proszę o decyzję do jutra: EC-118 przekroczy termin, jeśli 2.4.4 wyjdzie 10.12.</textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('send') + 'Wyślij do Karoliny Dąbrowskiej</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () { w.close(); PJ.toast('Propozycja poprawki dla Energetyki wysłana do Release Managera; ryzyko EC-118 zaktualizowane', { undo: function () {} }); }); } });
  }


  // another project in the switcher: this screen shows NextApp lines only
  PJ.on('project', function (p) {
    if (p.id === 'nextapp') { renderLines(); render(); return; }
    linesEl.innerHTML = '';
    mainEl.innerHTML = '<div class="pj-empty">' + icon('rocket') + '<b>Wydania ' + esc(p.name) + '</b><span>' + (p.id === 'tentaflow' ? 'Linia 0.4 (0.4.0-beta.1, kanał beta) nie ma jeszcze wydania stabilnego z bramkami.' : 'Ten projekt nie ma modułu Wydania.') + '</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p08-back>' + icon('arrow-l') + 'Wróć do NextApp</button></div></div>';
    q('meta').textContent = '';
  });
  doc.addEventListener('click', function (e) { if (e.target.closest && e.target.closest('[data-p08-back]')) PJ.setProject('nextapp'); });

  // =============================================================================
  // Scenes
  // =============================================================================
  if (sc.scene === 'domyslna') current = PJ.ui.get('release:' + PRODUCT, DEFAULT_REL);
  if (sc.scene === 'anuluj') current = '2.4.4';
  if (!rel(current) || (rel(current).product || 'nextapp') !== PRODUCT) current = DEFAULT_REL;
  renderLines();
  setView(view);
  if (PRODUCT === 'nextapp') {
    if (sc.scene === 'nowe-wydanie') newReleaseWindow({ line: '2.4', type: 'łatkowe' });
    else if (sc.scene === 'nowa-linia') lineWindow({});
    else if (sc.scene === 'koniec-wsparcia') endWindow('2.3');
    else if (sc.scene === 'anuluj') cancelWindow('2.4.4');
  }
})();
