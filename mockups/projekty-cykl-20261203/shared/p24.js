// ===== File: p24.js - P24 Czas pracy: a person's week (days x tasks, running counter), PM approval of weeks, estimate versus actual per task (never per person), contract billing of ticket time in client projects =====
// NextApp switches the module on beyond its type template (asked of the coordinator: 'czas' in NextApp modules); until then the
// module is added here at load. Week data are MN's real tasks and tickets of PJ_DATA; billing of EC-* uses the same entries, so
// MN's 0:50 on EC-120 appears in his week and in the Energetyka billing. Scenes: domyslna (week of MN) | zatwierdzanie (PM AK) |
// szacunek | rozliczenie (Energetyka - utrzymanie NextApp, UM-2025-031).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);

  var NA = D.project('nextapp');
  if (sc.scene === 'rozliczenie' && PJ.project().id !== 'ec') PJ.setProject('ec'); else PJ.setProject(PJ.project().id);
  PJ.setMe(sc.scene === 'domyslna' || sc.scene === 'szacunek' ? 'mn' : 'ak');

  var bar = doc.querySelector('[data-p24="toolbar"]'), body = doc.querySelector('[data-p24="body"]');

  // =============================================================================
  // Helpers
  // =============================================================================
  function hm(min) { min = Math.round(min); return Math.floor(min / 60) + ':' + ('0' + (min % 60)).slice(-2); }
  function dur(min) { return min ? F.dur(min) : '0 h'; }
  function parseDur(t) {
    t = String(t).trim().replace(',', '.');
    if (!t) return 0;
    var m;
    if ((m = /^(\d+):(\d{1,2})$/.exec(t))) return +m[1] * 60 + +m[2];
    if ((m = /^(\d+)\s*h\s*(\d+)?\s*(m|min)?$/.exec(t))) return +m[1] * 60 + (+m[2] || 0);
    if ((m = /^(\d+)\s*(m|min)$/.exec(t))) return +m[1];
    if (/^\d+(\.\d+)?$/.test(t)) return Math.round(parseFloat(t) * 60);
    return null;
  }
  function refLabel(ref) { var i = PJ.entityInfo(ref); return i ? i.key + ' · ' + i.title : ref; }
  function projectOfRef(ref) { var e = D.entity(ref); if (!e) return 'nextapp'; return ref.indexOf('ticket:') === 0 ? e.project : (e.project || 'nextapp'); }
  function toast(t, o) { return PJ.toast(t, o); }
  function money(z) { return F.int(z) + ' zł'; }

  // =============================================================================
  // Week of MN: 30.11-04.12 (week 49); today Thursday 03.12, 10:30. Minutes per day [pn, wt, śr, cz, pt].
  // =============================================================================
  var DAYS = [['2026-11-30', 'Pn'], ['2026-12-01', 'Wt'], ['2026-12-02', 'Śr'], ['2026-12-03', 'Cz'], ['2026-12-04', 'Pt']];
  var TODAY = 3;
  // the counter runs on NA-232 since 09:05: its 85 minutes of today are part of the row
  var WEEK = [
    { id: 'w1', ref: 'task:NA-232', m: [120, 210, 75, 85, 0], note: 'agregacja ostatniego punktu pomiaru; test z danymi z serwerowni B', est: 360 },
    { id: 'w2', ref: 'task:NA-228', m: [240, 150, 180, 0, 0], note: 'kafelki mocy; poprawka kW/kVA po rundzie 2', est: 1440 },
    { id: 'w3', ref: 'task:NA-220', m: [0, 0, 45, 0, 0], note: 'aktualizacja jQuery, testy widoku szafy', est: 120 },
    { id: 'w4', ref: 'mr:mr-481', m: [0, 60, 40, 30, 0], note: 'review backportu NA-231 do 2.4' },
    { id: 'w5', ref: 'mr:mr-482', m: [0, 0, 0, 20, 0], note: 'review MR agenta programisty (NA-224)' },
    { id: 'w6', ref: 'ticket:WM-40', m: [90, 45, 80, 0, 0], note: 'Wodociągi: jednostki w raporcie EMI; telefon z klientem' },
    { id: 'w7', ref: 'ticket:EC-120', m: [0, 0, 50, 0, 0], note: 'Energetyka: odświeżanie widoku szafy po imporcie, diagnoza' },
    { id: 'w8', ref: 'ticket:EC-116', m: [30, 0, 0, 0, 0], note: 'Energetyka: suma mocy w raporcie dziennym, poprawka konfiguracji' },
    { id: 'w9', ref: null, label: 'Spotkania zespołu', sub: 'daily, przegląd architektury', m: [15, 15, 75, 15, 0] }
  ];
  // time logged on task cards (D.logTime) lands in the week of that person: the same records the card sums up
  D.timeLog().forEach(function (e) {
    var i = DAYS.map(function (d) { return d[0]; }).indexOf(e.at.slice(0, 10)), ref = 'task:' + e.task;
    if (e.who !== 'mn' || i < 0 || !D.entity(ref)) return;
    var r = WEEK.filter(function (x) { return x.ref === ref; })[0];
    if (!r) { r = { id: 'wk-' + e.task, ref: ref, m: [0, 0, 0, 0, 0], note: 'czas zalogowany w karcie zadania' }; WEEK.push(r); }
    r.m[i] += e.min; r.card = (r.card || 0) + e.min;
  });
  var week = { state: 'otwarty', counter: { row: 'w1', sec: 85 * 60 + 12, on: true, timer: 0 } };
  function rowTotal(r) { return r.m.reduce(function (a, b) { return a + b; }, 0); }
  function dayTotal(i) { return WEEK.reduce(function (a, r) { return a + r.m[i]; }, 0); }
  function weekTotal() { return WEEK.reduce(function (a, r) { return a + rowTotal(r); }, 0); }
  function rowTitle(r) { if (!r.ref) return { t: r.label, k: '', sub: r.sub, ico: 'users' }; var i = PJ.entityInfo(r.ref); return { t: i.title, k: i.key, sub: D.project(projectOfRef(r.ref)).name, ico: i.icon }; }

  // previous week (48), approved and locked: a read-only picture
  var PREV = { label: 'Tydzień 48 · 23-27.11', total: 40 * 60 + 30, approved: 'zatwierdzony 30.11 przez Annę Kowalską' };

  // =============================================================================
  // Approvals: week 48 of the team (PM). Sorted by name; no comparison between people.
  // =============================================================================
  var TEAM = [
    { id: 'ew', total: 2400, client: 0, state: 'przeslany', flags: [] },
    { id: 'jm', total: 2670, client: 0, state: 'przeslany', flags: ['4 h 30 min ponad 40 h (przygotowanie pentestu 2.5)', '9 h w zadaniach poufnych: szczegóły widzą osoby z dostępem poufnym'] },
    { id: 'jw', total: 2400, client: 0, state: 'przeslany', flags: [] },
    { id: 'kd', total: 2400, client: 0, state: 'zatwierdzony', flags: [] },
    { id: 'mn', total: 2430, client: 310, state: 'przeslany', flags: [] },
    { id: 'pz', total: 2535, client: 520, state: 'przeslany', flags: ['sobota 28.11: 2 h 15 min na NA-231 (EC-118) poza grafikiem'] },
    { id: 'ps', total: 2280, client: 145, state: 'zwrocony', flags: ['3 h bez zadania we wtorek 24.11'], comment: 'Przypisz 3 h z wtorku do zadania albo opisz (AK, 01.12)' },
    { id: 'rk', total: 2400, client: 1620, state: 'przeslany', flags: [] },
    { id: 'tl', total: 1920, client: 0, state: 'nie-wyslany', flags: ['urlop 27.11 (8 h) z kalendarza nieobecności'] }
  ];
  var TSTATE = { przeslany: ['info', 'do zatwierdzenia'], zatwierdzony: ['ok', 'zatwierdzony'], zwrocony: ['warn', 'zwrócony'], 'nie-wyslany': ['muted', 'nie wysłany'] };

  // =============================================================================
  // Estimate versus actual per task of Sprint 49 (minutes). Deviation notes come from the task history.
  // =============================================================================
  var EST = [
    ['NA-231', 900, 1350, 'analiza pamięci procesu importu przy 124 300 wierszach'], ['NA-228', 1440, 1590, 'druga runda testów: kW zamiast kVA'], ['NA-232', 360, 490, ''], ['NA-224', 360, 300, 'poprawka agenta programisty, review człowieka'],
    ['NA-229', 540, 420, ''], ['NA-230', 540, 610, 'nowy runner e2e wymagał zmian w obrazie'], ['NA-222', 360, 330, ''], ['NA-227', 540, 560, ''], ['NA-220', 120, 45, ''], ['NA-219', 900, 980, 'backport dla trzech linii'],
    ['NA-225', 540, 500, ''], ['NA-218', 540, 470, ''], ['NA-217', 360, 380, ''], ['NA-216', 180, 140, '']
  ].map(function (x) { var t = D.task(x[0]); return { key: x[0], est: x[1], act: x[2], why: x[3], type: t.type, module: t.module, step: PJ.stepLabel(t.proc, t.step), conf: !!t.conf, done: ['gotowe', 'wydanie'].indexOf(t.step) >= 0 }; });

  // =============================================================================
  // Contract billing (terms are asked of the coordinator as contracts[].billing in data.js)
  // =============================================================================
  // billing terms of the contracts (commercial part, PJ_DATA contracts[].billing): pool, rate, multipliers, rules
  var TERMS = {};
  D.contracts.forEach(function (c) { TERMS[c.id] = c.billing; });
  // December entries of other people on client tickets: [ticket, person, date, minutes, what, kind]; kind: pool | product | order | night
  var BILL = [
    ['EC-121', 'rk', '2026-12-03', 13, 'reakcja i kwalifikacja P1 z alertu monitoringu', 'pool'], ['EC-121', 'pz', '2026-12-03', 32, 'diagnoza: brak odczytów EMI z serwerowni B', 'pool'],
    ['EC-118', 'rk', '2026-12-01', 20, 'reakcja, kwalifikacja P2', 'pool'], ['EC-118', 'pz', '2026-12-01', 160, 'diagnoza i obejście: import w paczkach po 50 tys.', 'pool'],
    ['EC-118', 'pz', '2026-12-02', 860, 'NA-231: poprawka importu OPC (błąd produktu)', 'product'], ['EC-119', 'ps', '2026-12-01', 110, 'diagnoza raportu zmian w szafach', 'pool'],
    ['EC-119', 'rk', '2026-12-02', 10, 'pauza: prośba o logi z serwera aplikacji', 'pool'], ['EC-120', 'rk', '2026-12-02', 15, 'kwalifikacja P3', 'pool'], ['EC-116', 'rk', '2026-12-01', 10, 'akceptacja klienta', 'pool'],
    ['EC-117', 'rk', '2026-12-01', 5, 'informacja: eksport XLSX w 2.5.0', 'product'],
    ['ZL-2026-12', 'pz', '2026-12-02', 150, 'konfiguracja raportu dziennego mocy na życzenie klienta (zlecenie e-mailem T. Grabowskiego)', 'order'],
    ['WM-42', 'pz', '2026-12-02', 70, 'obejście: import z komunikatem', 'pool'], ['WM-42', 'rk', '2026-12-01', 15, 'reakcja, kwalifikacja P2', 'pool'], ['WM-41', 'ps', '2026-12-01', 95, 'diagnoza powiadomień e-mail', 'pool'],
    ['WM-43', 'rk', '2026-12-03', 10, 'rejestracja z e-maila', 'pool'],
    ['SW-17', 'ps', '2026-12-01', 85, 'diagnoza kodowania CSV', 'pool'], ['SW-18', 'rk', '2026-12-03', 8, 'rejestracja z telefonu', 'pool'], ['SW-16', 'rk', '2026-12-02', 10, 'kwalifikacja P4', 'product']
  ];
  // MN's December entries come from his week (Wt-Pt; Pn 30.11 belongs to November)
  function entriesOf(client) {
    var out = [];
    BILL.forEach(function (b) { var t = D.ticket(b[0]); if ((t && t.client === client) || (!t && client === 'energetyka' && b[0].indexOf('ZL-') === 0)) { if (b[3]) out.push({ key: b[0], who: b[1], at: b[2], min: b[3], what: b[4], kind: b[5] }); } });
    WEEK.forEach(function (r) {
      if (!r.ref || r.ref.indexOf('ticket:') !== 0) return;
      var t = D.entity(r.ref);
      if (t.client !== client) return;
      r.m.forEach(function (m, i) { if (m && i > 0) out.push({ key: t.key, who: 'mn', at: DAYS[i][0], min: m, what: r.note, kind: 'pool' }); });
    });
    return out;
  }
  var NOV = { energetyka: { rows: [['P1', 2, 400, 'w tym EC-104 nocą: 2 h 10 min ×1,5'], ['P2', 7, 850, ''], ['P3', 11, 830, ''], ['P4', 3, 100, '']], night: 65 } };

  // =============================================================================
  // Views and toolbar
  // =============================================================================
  function viewsOf(p) {
    if (p.modules.indexOf('czas') < 0) return [];
    var v = [['tydzien', 'Tydzień', 'calendar'], ['zatwierdzanie', 'Zatwierdzanie', 'check-square']];
    if (p.type === 'utrzymanie') v.push(['rozliczenie', 'Rozliczenie umowy', 'contract']);
    else if (p.type === 'produkt') v.push(['szacunek', 'Szacunek i wykonanie', 'target']);
    return v;
  }
  var SCENE_VIEW = { domyslna: 'tydzien', zatwierdzanie: 'zatwierdzanie', szacunek: 'szacunek', rozliczenie: 'rozliczenie' };
  var view = SCENE_VIEW[sc.scene] || 'tydzien', month = 'grudzien', weekShown = 49, onlyProject = PJ.project().id !== 'nextapp', approvals = null;
  // in a project other than NextApp the module shows the hours of THAT project; "Tylko …" switched off shows the whole week
  function toolbar() {
    var p = PJ.project(), views = viewsOf(p);
    if (!views.length) { bar.innerHTML = '<span class="pj-toolbar-title">Czas pracy</span><span class="pj-toolbar-meta">moduł wyłączony w projekcie ' + esc(p.name) + '</span>'; return; }
    var seg = '<div class="segmented" role="group" aria-label="Widok">' + views.map(function (v) { return '<button type="button" data-p24-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p24-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>';
    var right = '';
    if (view === 'tydzien') {
      seg += '<div class="p24-weeknav"><button class="pj-icon-btn is-sm" type="button" data-p24-week="48" aria-label="Poprzedni tydzień" data-tip="Tydzień 48"' + (weekShown === 48 ? ' aria-disabled="true"' : '') + '>' + icon('chevron-l') + '</button><span>' + (weekShown === 49 ? 'Tydzień 49 · 30.11-04.12' : PREV.label) + '</span><button class="pj-icon-btn is-sm" type="button" data-p24-week="49" aria-label="Następny tydzień" data-tip="' + (weekShown === 49 ? 'Tydzień 50 jeszcze się nie zaczął' : 'Tydzień 49') + '">' + icon('chevron-r') + '</button></div>' +
        (p.id !== 'nextapp' ? '<button class="pj-fchip' + (onlyProject ? ' is-on' : '') + '" type="button" data-p24-only>' + icon('filter') + 'Tylko ' + esc(p.key || p.name) + '</button>' : '');
      right = '<button class="btn btn-primary" type="button" data-p24-add' + (weekShown === 48 ? ' aria-disabled="true" data-tip="Tydzień 48 jest zatwierdzony i zablokowany"' : '') + '>' + icon('plus') + '<span class="pj-btn-text">Dodaj wpis</span></button>';
    } else if (view === 'zatwierdzanie') {
      seg += '<span class="pj-toolbar-meta">tydzień 48 · 23-27.11 · kolejność alfabetyczna</span>';
      right = '<button class="btn btn-primary" type="button" data-p24-approve-all>' + icon('check') + '<span class="pj-btn-text">Zatwierdź wysłane</span></button>';
    } else if (view === 'szacunek') {
      seg += '<span class="pj-toolbar-meta">Sprint 49 · porównanie zadań, nie osób</span>';
      right = '<button class="btn btn-ghost btn-sm" type="button" data-p24-csv>' + icon('download') + '<span class="pj-btn-text">Eksport CSV</span></button>';
    } else if (view === 'rozliczenie') {
      seg += '<div class="segmented p24-month" role="group" aria-label="Miesiąc"><button type="button" data-p24-month="listopad"' + (month === 'listopad' ? ' class="active"' : '') + '>Listopad</button><button type="button" data-p24-month="grudzien"' + (month === 'grudzien' ? ' class="active"' : '') + '>Grudzień</button></div>';
      right = '<button class="btn btn-primary" type="button" data-menu="p24-export" data-menu-align="end" aria-haspopup="menu">' + icon('download') + '<span class="pj-btn-text">Zestawienie dla klienta</span>' + icon('chevron-d') + '</button>';
    }
    bar.innerHTML = seg + '<span class="pj-toolbar-spacer"></span>' + right;
  }
  function render() {
    var p = PJ.project(), views = viewsOf(p);
    if (views.length && !views.some(function (v) { return v[0] === view; })) view = 'tydzien';
    stopCounter();
    toolbar();
    if (!views.length) { body.innerHTML = '<div class="pj-empty">' + icon('timer') + '<b>Moduł Czas pracy jest wyłączony</b><span>Projekt ' + esc(p.name) + ' (' + esc(D.types[p.type].label) + ') nie ewidencjonuje czasu. Włączenie modułu nie zmienia innych danych.</span><div class="pj-actions"><a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>'; return; }
    if (view === 'tydzien') renderWeek();
    else if (view === 'zatwierdzanie') renderApprovals();
    else if (view === 'szacunek') renderEstimates();
    else renderBilling();
    var scene = { tydzien: 'domyslna', zatwierdzanie: 'zatwierdzanie', szacunek: 'szacunek', rozliczenie: 'rozliczenie' }[view];
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === scene); });
  }

  // =============================================================================
  // Week
  // =============================================================================
  function visibleRows() { var pid = PJ.project().id; return WEEK.filter(function (r) { return !onlyProject || (r.ref && projectOfRef(r.ref) === pid); }); }
  function renderWeek() {
    if (weekShown === 48) { renderPrevWeek(); return; }
    var c = week.counter, cr = WEEK.filter(function (r) { return r.id === c.row; })[0], ct = cr ? rowTitle(cr) : null, total = weekTotal(), today = dayTotal(TODAY);
    body.innerHTML = '<div class="pj-body-scroll"><div class="p24-week">' +
      '<div class="p24-head"><div class="p24-big"><span data-p24="total">' + dur(total) + '</span><span class="pj-muted">w tygodniu 49 z 40 h' + (onlyProject ? ' · w ' + esc(PJ.project().key || PJ.project().name) + ': ' + dur(visibleRows().reduce(function (a, r) { return a + rowTotal(r); }, 0)) : '') + ' · <span data-p24="today">dziś ' + dur(today) + '</span></span><div class="pj-progress p24-wprog"><i data-p24="wprog" style="--p:' + Math.min(1, total / 2400).toFixed(3) + '"></i></div></div>' +
      '<div class="p24-counter' + (c.on ? ' is-on' : '') + '" data-p24="counter">' + counterHtml(ct) + '</div>' +
      '<div class="p24-wstate">' + weekStateHtml() + '</div></div>' +
      '<div class="p24-grid-wrap"><table class="p24-grid"><thead><tr><th class="p24-c-task">Zadanie</th>' + DAYS.map(function (d, i) { return '<th class="p24-c-day' + (i === TODAY ? ' is-today' : '') + '">' + d[1] + ' <span>' + F.date(d[0]) + '</span></th>'; }).join('') + '<th class="p24-c-sum">Razem</th><th class="p24-c-more"></th></tr></thead>' +
      '<tbody>' + visibleRows().map(rowHtml).join('') + '</tbody>' +
      '<tfoot><tr><td class="p24-c-task">' + (onlyProject ? 'Dzień (wszystkie projekty)' : 'Dzień') + '</td>' + DAYS.map(function (d, i) { var t = dayTotal(i); return '<td class="p24-c-day' + (i === TODAY ? ' is-today' : '') + '"><b data-p24-day="' + i + '">' + (i > TODAY ? '-' : hm(t)) + '</b><span class="p24-day-bar"><i style="--p:' + Math.min(1, t / 480).toFixed(3) + '"></i></span></td>'; }).join('') + '<td class="p24-c-sum"><b data-p24="sum">' + hm(total) + '</b></td><td></td></tr></tfoot></table></div>' +
      (visibleRows().length ? '' : '<div class="pj-empty">' + icon('timer') + '<b>Brak wpisów czasu w projekcie ' + esc(PJ.project().name) + ' w tym tygodniu</b><span>Czas wpisujesz tu przyciskiem „Dodaj wpis” albo w karcie zadania (sekcja Czas, „Zaloguj czas”). Wyłącz filtr „Tylko ' + esc(PJ.project().key || PJ.project().name) + '”, aby zobaczyć cały tydzień.</span></div>') +
      '<div class="p24-legend">' + icon('info', 'icon-sm') + '<span>Klik w komórkę zmienia czas (np. 1:30, 1,5 albo 90m). Wiersze to zadania z <a class="pj-link" href="p05-zadania.html">tablicy</a> przypisane do osoby oraz zgłoszenia klientów, na których pracowała; nazwa wiersza otwiera szczegóły z linkiem do karty zadania (sekcja Czas, tam też szacunek). Wpisy na zgłoszeniach klientów trafiają do rozliczenia umowy projektu (<a class="pj-link" href="p14-umowy.html">Umowy i SLA</a>).</span></div></div></div>';
    if (c.on) startCounter();
  }
  function rowHtml(r) {
    var t = rowTitle(r), running = week.counter.on && week.counter.row === r.id, other = r.ref && projectOfRef(r.ref) !== PJ.project().id && PJ.project().id !== 'nextapp';
    var name = r.ref ? '<button class="pj-link p24-task" type="button" data-p24-row="' + r.id + '"><span class="pj-key">' + esc(t.k) + '</span> ' + esc(t.t) + '</button>' : '<button class="pj-link p24-task" type="button" data-p24-row="' + r.id + '">' + esc(t.t) + '</button>';
    return '<tr data-row="' + r.id + '"' + (other ? ' class="is-other"' : '') + '><td class="p24-c-task"><div class="p24-taskcell"><span class="cell-ico">' + icon(t.ico) + '</span><span class="cell-2"><span class="cell-title">' + name + (running ? ' <span class="st info busy">licznik</span>' : '') + '</span><span class="cell-sub">' + esc(t.sub) + '</span></span></div></td>' +
      DAYS.map(function (d, i) { var m = r.m[i]; return '<td class="p24-c-day' + (i === TODAY ? ' is-today' : '') + '">' + (i > TODAY ? '<span class="p24-cell is-future">-</span>' : '<button class="p24-cell' + (m ? '' : ' is-zero') + '" type="button" data-p24-cell="' + r.id + ':' + i + '" aria-label="' + esc(t.t + ', ' + d[1] + ': ' + (m ? hm(m) : 'brak')) + '">' + (m ? hm(m) : '·') + '</button>') + '</td>'; }).join('') +
      '<td class="p24-c-sum"><b data-p24-rsum="' + r.id + '">' + hm(rowTotal(r)) + '</b></td><td class="p24-c-more"><button class="pj-icon-btn is-sm" type="button" data-menu="p24-row" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></td></tr>';
  }
  function counterHtml(ct) {
    var c = week.counter;
    if (!ct) return '<span class="p24-counter-l">' + icon('timer') + 'Licznik zatrzymany</span><button class="btn btn-sm" type="button" data-menu="p24-counter" aria-haspopup="menu">' + icon('play') + 'Włącz na zadaniu</button>';
    // in another project's view the running counter names only where it runs, not the other project's task
    var cr = WEEK.filter(function (r) { return r.id === c.row; })[0], elsewhere = onlyProject && cr && cr.ref && projectOfRef(cr.ref) !== PJ.project().id;
    return '<span class="p24-counter-l">' + icon('timer') + (c.on ? 'Licznik' : 'Licznik wstrzymany') + '</span><span class="p24-counter-t">' + (elsewhere ? '<span class="pj-muted">zadanie w projekcie ' + esc(D.project(projectOfRef(cr.ref)).name) + '</span>' : '<span class="pj-key">' + esc(ct.k) + '</span> ' + esc(ct.t)) + '</span><span class="p24-counter-v" data-p24="clock">' + clockText(c.sec) + '</span>' +
      '<span class="p24-counter-acts"><button class="pj-icon-btn" type="button" data-p24-toggle aria-label="' + (c.on ? 'Wstrzymaj licznik' : 'Wznów licznik') + '" data-tip="' + (c.on ? 'Wstrzymaj' : 'Wznów') + '">' + icon(c.on ? 'pause' : 'play') + '</button><button class="pj-icon-btn" type="button" data-menu="p24-counter" aria-label="Przełącz licznik na inne zadanie" data-tip="Przełącz na inne zadanie" aria-haspopup="menu">' + icon('refresh') + '</button></span>';
  }
  function clockText(s) { var h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60), x = s % 60; return h + ':' + ('0' + m).slice(-2) + ':' + ('0' + x).slice(-2); }
  function startCounter() {
    stopCounter();
    week.counter.timer = setInterval(function () {
      var c = week.counter, r = WEEK.filter(function (x) { return x.id === c.row; })[0];
      c.sec++;
      var el = body.querySelector('[data-p24="clock"]');
      if (el) el.textContent = clockText(c.sec);
      // a whole minute lands in today's cell of the row
      if (r && c.sec % 60 === 0) { r.m[TODAY] = Math.floor(c.sec / 60); refreshTotals(r); }
    }, 1000);
  }
  function stopCounter() { clearInterval(week.counter.timer); week.counter.timer = 0; }
  function refreshTotals(r) {
    var cell = body.querySelector('[data-p24-cell="' + r.id + ':' + TODAY + '"]');
    if (cell) { cell.textContent = hm(r.m[TODAY]); cell.classList.toggle('is-zero', !r.m[TODAY]); }
    var rs = body.querySelector('[data-p24-rsum="' + r.id + '"]'); if (rs) rs.textContent = hm(rowTotal(r));
    DAYS.forEach(function (d, i) { var b = body.querySelector('[data-p24-day="' + i + '"]'); if (b && i <= TODAY) { b.textContent = hm(dayTotal(i)); b.nextElementSibling.firstChild.style.setProperty('--p', Math.min(1, dayTotal(i) / 480).toFixed(3)); } });
    var s = body.querySelector('[data-p24="sum"]'); if (s) s.textContent = hm(weekTotal());
    var t = body.querySelector('[data-p24="total"]'); if (t) t.textContent = dur(weekTotal());
    var td = body.querySelector('[data-p24="today"]'); if (td) td.textContent = 'dziś ' + dur(dayTotal(TODAY));
    var wp = body.querySelector('[data-p24="wprog"]'); if (wp) wp.style.setProperty('--p', Math.min(1, weekTotal() / 2400).toFixed(3));
  }
  function weekStateHtml() {
    if (week.state === 'wyslany') return PJ.st('info', 'wysłany do zatwierdzenia') + '<button class="pj-link p24-small" type="button" data-p24-unsend>Wycofaj</button>';
    return '<span class="pj-muted p24-small">Wysyłka w piątek; zatwierdza PM</span><button class="btn btn-sm" type="button" data-p24-send>' + icon('send') + 'Wyślij tydzień</button>';
  }
  function renderPrevWeek() {
    var rows = [['task:NA-228', 960], ['task:NA-229', 420], ['task:NA-216', 140], ['mr:mr-479', 180], ['ticket:WM-40', 190], ['ticket:EC-116', 120], [null, 420]];
    body.innerHTML = '<div class="pj-body-scroll"><div class="p24-week"><div class="pj-box p24-locked"><div class="pj-box-title">' + icon('lock') + PREV.label + ': ' + esc(PREV.approved) + '</div><div class="pj-box-text">Zatwierdzony tydzień jest zablokowany. Zmianę wpisu PM robi przez „Otwórz ponownie” w Zatwierdzaniu; zostaje ślad w historii.</div></div>' +
      '<div class="p24-big"><span>' + dur(PREV.total) + '</span><span class="pj-muted">w tygodniu 48</span></div><div class="p24-prev">' + rows.map(function (x) { return '<div class="pj-row is-static"><span class="cell-2"><span class="cell-title">' + (x[0] ? esc(refLabel(x[0])) : 'Spotkania zespołu') + '</span><span class="cell-sub">' + (x[0] ? esc(D.project(projectOfRef(x[0])).name) : 'daily, planowanie Sprintu 49') + '</span></span><span class="pj-row-meta"><b>' + hm(x[1]) + '</b></span></div>'; }).join('') + '</div></div></div>';
  }
  function editCell(btn) {
    var parts = btn.getAttribute('data-p24-cell').split(':'), r = WEEK.filter(function (x) { return x.id === parts[0]; })[0], i = +parts[1], before = r.m[i];
    if (week.state === 'wyslany') { toast('Tydzień wysłany do zatwierdzenia. Wycofaj wysyłkę, żeby zmienić wpis', { tone: 'info', icon: 'lock' }); return; }
    var inp = doc.createElement('input');
    inp.className = 'p24-cell-in'; inp.value = before ? hm(before) : ''; inp.setAttribute('aria-label', 'Czas');
    btn.replaceWith(inp); inp.focus(); inp.select();
    var done = false;
    function commit(save) {
      if (done) return; done = true;
      var v = save ? parseDur(inp.value) : before;
      if (v === null) { toast('Nie rozumiem „' + inp.value + '”. Wpisz np. 1:30, 1,5 albo 90m', { tone: 'warn' }); v = before; }
      r.m[i] = Math.min(v, 16 * 60);
      if (r.id === week.counter.row && i === TODAY) week.counter.sec = r.m[i] * 60;
      renderWeek();
      if (save && v !== before) toast(rowTitle(r).k + ' · ' + DAYS[i][1] + ' ' + F.date(DAYS[i][0]) + ': ' + (r.m[i] ? hm(r.m[i]) : 'usunięto wpis'), { undo: function () { r.m[i] = before; renderWeek(); } });
    }
    inp.addEventListener('keydown', function (e) { if (e.key === 'Enter') commit(true); else if (e.key === 'Escape') { e.stopPropagation(); commit(false); } });
    inp.addEventListener('blur', function () { commit(true); });
  }
  function rowCtx(id) {
    var r = WEEK.filter(function (x) { return x.id === id; })[0], t = rowTitle(r), task = r.ref && r.ref.indexOf('task:') === 0 ? D.entity(r.ref) : null;
    PJ.ctx({ type: 'Wpis czasu · tydzień 49', icon: 'timer', key: t.k, title: t.t, sub: esc(t.sub), ref: r.ref || undefined, menu: function () { return rowMenu(id); }, tabs: [{ id: 'wpisy', label: 'Wpisy', render: function () {
      return '<dl class="pj-props"><dt>Razem</dt><dd><b>' + dur(rowTotal(r)) + '</b></dd>' + (r.est ? '<dt>Szacunek</dt><dd>' + dur(r.est) + ' zadania</dd>' : '') + (task ? '<dt>Krok</dt><dd>' + esc(PJ.stepLabel(task.proc, task.step)) + '</dd><dt>Karta</dt><dd><button class="pj-link" type="button" data-open-tab="' + r.ref + '">Otwórz kartę zadania ' + esc(task.key) + '</button>' + (r.card ? ' <span class="pj-muted">· w tym ' + dur(r.card) + ' zalogowane w karcie</span>' : '') + '</dd>' : '') + (r.ref && r.ref.indexOf('ticket:') === 0 ? '<dt>Rozliczenie</dt><dd>pula umowy ' + esc(D.entity(r.ref).client === 'energetyka' ? 'UM-2025-031' : D.client(D.entity(r.ref).client).contract) + '</dd>' : '') + '<dt>Opis</dt><dd>' + esc(r.note || r.sub || '') + '</dd></dl>' + (task ? '<div class="pj-actions"><a class="btn btn-sm" data-same-tab href="p06-zadanie.html?zadanie=' + task.key + '">' + icon('board') + 'Karta zadania ' + task.key + '</a></div>' : r.ref && r.ref.indexOf('ticket:') === 0 ? '<div class="pj-actions"><a class="btn btn-sm" href="p15-sla.html">' + icon('briefcase') + 'Zgłoszenie w pulpicie SLA</a></div>' : '') +
        '<section><div class="pj-sec-title">' + icon('calendar') + 'Dni</div>' + DAYS.map(function (d, i) { return r.m[i] ? '<div class="pj-row is-static"><span class="cell-2"><span class="cell-title">' + d[1] + ' ' + F.date(d[0]) + '</span><span class="cell-sub">' + (r.id === week.counter.row && i === TODAY ? 'licznik od 09:05' : 'wpis ręczny') + '</span></span><span class="pj-row-meta"><b>' + hm(r.m[i]) + '</b></span></div>' : ''; }).join('') + '</section>';
    } }] });
  }
  function rowMenu(id) {
    var r = WEEK.filter(function (x) { return x.id === id; })[0];
    return [{ label: 'Szczegóły wpisów', icon: 'panel-right', run: function () { rowCtx(id); } }, { label: 'Włącz licznik na tym zadaniu', icon: 'play', run: function () { switchCounter(id); } },
      { label: 'Edytuj opis…', icon: 'edit', run: function () { var w = PJ.window({ title: 'Opis wpisów', icon: 'edit', size: 'sm', body: '<div class="pj-form"><label>Opis</label><textarea class="textarea" name="n" autofocus>' + esc(r.note || r.sub || '') + '</textarea></div>', foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>Zapisz</button>', onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () { var b = r.note; r.note = bd.querySelector('[name="n"]').value; w.close(); toast('Zapisano opis', { undo: function () { r.note = b; } }); }); } }); } },
      { label: 'Przenieś czas do zadania', icon: 'move', items: [{ header: 'Przenieś cały wiersz do' }].concat(WEEK.filter(function (x) { return x.id !== id && x.ref; }).map(function (x) { return { label: rowTitle(x).k + ' · ' + rowTitle(x).t, run: function () { var a = r.m.slice(), b = x.m.slice(); x.m = x.m.map(function (v, i) { return v + r.m[i]; }); r.m = [0, 0, 0, 0, 0]; renderWeek(); toast('Przeniesiono czas do ' + rowTitle(x).k, { undo: function () { r.m = a; x.m = b; renderWeek(); } }); } }; })) },
      { sep: true }, { label: 'Usuń wiersz', icon: 'trash', danger: true, disabled: week.counter.row === id && week.counter.on ? 'Na tym wierszu działa licznik; najpierw go wstrzymaj' : undefined, run: function () { var at = WEEK.indexOf(r); WEEK.splice(at, 1); renderWeek(); PJ.ctx(null); toast('Usunięto wpisy: ' + rowTitle(r).t + ' (' + dur(rowTotal(r)) + ')', { undo: function () { WEEK.splice(at, 0, r); renderWeek(); } }); } }];
  }
  PJ.registerMenu('p24-row', function (a, id) { return rowMenu(id); });
  function switchCounter(id) {
    var c = week.counter, prev = c.row, r = WEEK.filter(function (x) { return x.id === id; })[0];
    c.row = id; c.on = true; c.sec = r.m[TODAY] * 60;
    renderWeek();
    toast('Licznik liczy teraz: ' + rowTitle(r).k + ' ' + rowTitle(r).t, { undo: function () { c.row = prev; c.sec = (WEEK.filter(function (x) { return x.id === prev; })[0] || r).m[TODAY] * 60; renderWeek(); } });
  }
  PJ.registerMenu('p24-counter', function () { return [{ header: 'Licz czas na' }].concat(WEEK.map(function (x) { var t = rowTitle(x); return { label: (t.k ? t.k + ' · ' : '') + t.t, checked: x.id === week.counter.row, run: function () { switchCounter(x.id); } }; })); });
  function addWindow() {
    var opts = D.tasks.filter(function (t) { return t.who === 'mn' && t.type !== 'epic'; }).map(function (t) { return ['task:' + t.key, t.key + ' · ' + t.title]; })
      .concat(D.tickets.filter(function (t) { return t.who === 'mn'; }).map(function (t) { return ['ticket:' + t.key, t.key + ' · ' + t.title + ' (' + D.client(t.client).short + ')']; }))
      .concat([['', 'Bez zadania: spotkanie, szkolenie']]);
    var w = PJ.window({ title: 'Dodaj wpis czasu', icon: 'timer', size: 'sm',
      body: '<div class="pj-form"><label>Zadanie</label><select class="select" name="ref">' + opts.map(function (o) { return '<option value="' + o[0] + '">' + esc(o[1]) + '</option>'; }).join('') + '</select>' +
        '<label>Dzień</label><select class="select" name="day">' + DAYS.slice(0, TODAY + 1).map(function (d, i) { return '<option value="' + i + '"' + (i === TODAY ? ' selected' : '') + '>' + d[1] + ' ' + F.date(d[0]) + '</option>'; }).join('') + '</select>' +
        '<label>Czas</label><input class="input" name="t" value="0:45" autofocus><span class="pj-form-hint">1:30, 1,5 albo 90m</span><label>Opis</label><input class="input" name="n" placeholder="Co zrobione?"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('plus') + 'Dodaj</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-ok]').addEventListener('click', function () {
          var ref = bd.querySelector('[name="ref"]').value || null, i = +bd.querySelector('[name="day"]').value, m = parseDur(bd.querySelector('[name="t"]').value);
          if (!m) { toast('Podaj czas, np. 0:45', { tone: 'warn' }); return; }
          var r = WEEK.filter(function (x) { return x.ref === ref; })[0], created = false;
          if (!r) { r = { id: 'w' + Date.now().toString(36), ref: ref, label: ref ? null : 'Spotkania zespołu', sub: '', m: [0, 0, 0, 0, 0], note: bd.querySelector('[name="n"]').value }; WEEK.push(r); created = true; }
          var before = r.m[i]; r.m[i] += m;
          w.close(); renderWeek();
          toast('Dodano ' + hm(m) + ': ' + (rowTitle(r).k || rowTitle(r).t) + ', ' + DAYS[i][1], { undo: function () { r.m[i] = before; if (created) WEEK.splice(WEEK.indexOf(r), 1); renderWeek(); } });
        });
      } });
  }

  // =============================================================================
  // Approvals (PM)
  // =============================================================================
  function renderApprovals() {
    body.innerHTML = '<div class="p24-appr"><div class="p24-appr-note">' + icon('info', 'icon-sm') + 'Tygodnie wysyłają osoby z widoku Tydzień („Wyślij tydzień”); zatwierdzenie blokuje ich wpisy. Lista pokazuje tylko to, co wymaga uwagi przy zatwierdzaniu; nie porównuje osób.</div><div class="p24-appr-t"></div></div>';
    approvals = PJ.table(body.querySelector('.p24-appr-t'), {
      name: 'p24-zatw', label: 'Tygodnie do zatwierdzenia', rows: TEAM, selectable: true, rowHeight: 52,
      columns: [
        { key: 'who', label: 'Osoba', flex: 220, ideal: 360, grow: 3, priority: 1, sort: function (r) { return D.person(r.id).name; }, render: function (r) { var p = D.person(r.id), note = r.flags[0] || r.comment; return PJ.avatar(r.id) + '<span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub' + (r.flags.length ? ' p24-flag' : '') + '">' + (r.flags.length ? icon('alert', 'icon-sm') + esc(r.flags[0]) + (r.flags.length > 1 ? ' (+' + (r.flags.length - 1) + ')' : '') : esc(note || '')) + '</span></span>'; } },
        { key: 'total', label: 'Tydzień 48', width: 110, priority: 1, align: 'end', sort: function (r) { return r.total; }, render: function (r) { return '<span class="cell-2 is-end"><span class="cell-title">' + hm(r.total) + '</span><span class="cell-sub">' + (r.client ? hm(r.client) + ' u klientów' : 'bez klientów') + '</span></span>'; } },
        { key: 'state', label: 'Stan', width: 150, priority: 1, sort: function (r) { return r.state; }, render: function (r) { return PJ.st(TSTATE[r.state][0], TSTATE[r.state][1]); } },
        { key: 'more', label: '', width: 36, priority: 1, sort: false, render: function (r) { return '<button class="pj-icon-btn is-sm pj-row-more" type="button" data-menu="p24-appr" data-ref="' + r.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (r) { return D.person(r.id).name; },
      onOpen: function (r) { personWeekCtx(r.id); },
      foot: function (v, all) { var c = {}; all.forEach(function (r) { c[r.state] = (c[r.state] || 0) + 1; }); return Object.keys(TSTATE).map(function (k) { return '<span>' + TSTATE[k][1] + ' <b>' + (c[k] || 0) + '</b></span>'; }).join('<span class="pj-sep-dot"></span>') + '<span class="pj-spacer"></span><span>razem ' + hm(all.reduce(function (s, r) { return s + r.total; }, 0)) + '</span>'; },
      bulk: [{ label: 'Zatwierdź', icon: 'check', run: function (rows) { approve(rows.filter(function (r) { return r.state === 'przeslany'; })); approvals.clearSelection(); } }, { label: 'Zwróć z komentarzem', icon: 'undo', run: function (rows) { returnWindow(rows); } }]
    });
  }
  function approve(rows) {
    if (!rows.length) { toast('Nie ma wysłanych tygodni do zatwierdzenia w zaznaczeniu', { tone: 'info' }); return; }
    var before = rows.map(function (r) { return r.state; });
    rows.forEach(function (r) { r.state = 'zatwierdzony'; approvals.update(r.id); });
    approvals.refresh();
    toast('Zatwierdzono ' + rows.length + ' ' + PJ.plural(rows.length, 'tydzień', 'tygodnie', 'tygodni') + '; wpisy zablokowane', { undo: function () { rows.forEach(function (r, i) { r.state = before[i]; approvals.update(r.id); }); approvals.refresh(); } });
  }
  function returnWindow(rows) {
    var w = PJ.window({ title: 'Zwróć do poprawy', icon: 'undo', size: 'sm', body: '<div class="pj-form"><label>Komu</label><span>' + rows.map(function (r) { return esc(D.person(r.id).name); }).join(', ') + '</span><label>Komentarz</label><textarea class="textarea" name="c" autofocus placeholder="Co poprawić?"></textarea><span class="pj-form-hint">Osoba dostanie powiadomienie i e-mail; komentarz zostaje w historii tygodnia.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>' + icon('undo') + 'Zwróć</button>',
      onOpen: function (bd) { bd.querySelector('[data-ok]').addEventListener('click', function () {
        var c = bd.querySelector('[name="c"]').value.trim();
        if (!c) { toast('Napisz, co poprawić', { tone: 'warn' }); return; }
        var before = rows.map(function (r) { return [r.state, r.comment]; });
        rows.forEach(function (r) { r.state = 'zwrocony'; r.comment = c + ' (AK, 03.12)'; approvals.update(r.id); });
        w.close(); approvals.clearSelection();
        toast('Zwrócono do poprawy: ' + rows.length, { undo: function () { rows.forEach(function (r, i) { r.state = before[i][0]; r.comment = before[i][1]; approvals.update(r.id); }); } });
      }); } });
  }
  function personWeekCtx(id) {
    var r = TEAM.filter(function (x) { return x.id === id; })[0], p = D.person(id);
    var split = [['NextApp', r.total - r.client - (id === 'jm' ? 540 : 0)], ['Utrzymanie (EC, WM, SW)', r.client]].concat(id === 'jm' ? [['Zadania poufne', 540]] : []);
    PJ.ctx({ type: 'Tydzień 48 · 23-27.11', icon: 'calendar', title: p.name, sub: PJ.st(TSTATE[r.state][0], TSTATE[r.state][1]), menu: function () { return apprMenu(id); }, tabs: [{ id: 'tydzien', label: 'Tydzień', render: function () {
      return '<dl class="pj-props"><dt>Razem</dt><dd><b>' + dur(r.total) + '</b></dd>' + split.filter(function (s) { return s[1]; }).map(function (s) { return '<dt>' + esc(s[0]) + '</dt><dd>' + dur(s[1]) + '</dd>'; }).join('') + '</dl>' +
        (r.flags.length ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Do sprawdzenia</div><div class="pj-box-text">' + r.flags.map(esc).join('<br>') + '</div></div>' : '') + (r.comment ? '<div class="pj-box"><div class="pj-box-title">' + icon('message') + 'Komentarz</div><div class="pj-box-text">' + esc(r.comment) + '</div></div>' : '') +
        '<div class="pj-actions">' + (r.state === 'przeslany' ? '<button class="btn btn-sm" type="button" data-p24-appr="' + id + '">' + icon('check') + 'Zatwierdź</button><button class="btn btn-sm" type="button" data-p24-ret="' + id + '">' + icon('undo') + 'Zwróć</button>' : r.state === 'zatwierdzony' ? '<button class="btn btn-sm" type="button" data-p24-reopen="' + id + '">' + icon('unlock') + 'Otwórz ponownie</button>' : '<button class="btn btn-sm" type="button" data-p24-remind="' + id + '">' + icon('bell') + 'Przypomnij</button>') + '</div>';
    } }] });
  }
  function apprMenu(id) {
    var r = TEAM.filter(function (x) { return x.id === id; })[0];
    return [{ label: 'Zatwierdź', icon: 'check', disabled: r.state !== 'przeslany' ? 'Tydzień nie czeka na zatwierdzenie' : undefined, run: function () { approve([r]); } }, { label: 'Zwróć z komentarzem…', icon: 'undo', run: function () { returnWindow([r]); } },
      { label: 'Otwórz ponownie', icon: 'unlock', disabled: r.state !== 'zatwierdzony' ? 'Tylko zatwierdzony tydzień można otworzyć ponownie' : undefined, run: function () { reopen(r); } },
      { label: 'Przypomnij o wysłaniu', icon: 'bell', disabled: r.state !== 'nie-wyslany' && r.state !== 'zwrocony' ? 'Tydzień jest już wysłany' : undefined, run: function () { toast('Przypomnienie wysłane: ' + D.person(id).name + ' (powiadomienie i e-mail)'); } }];
  }
  function reopen(r) { var b = r.state; r.state = 'przeslany'; approvals.update(r.id); personWeekCtx(r.id); toast('Otwarto ponownie tydzień 48: ' + D.person(r.id).name + '. Zapis w historii', { undo: function () { r.state = b; approvals.update(r.id); } }); }
  PJ.registerMenu('p24-appr', function (a, id) { return apprMenu(id); });

  // =============================================================================
  // Estimate versus actual (per task, by type)
  // =============================================================================
  function renderEstimates() {
    var me = PJ.me().id, rows = EST.filter(function (x) { return !x.conf || D.person(me).functions.indexOf('Security / PSO') >= 0 || ['ak', 'ps', 'kd'].indexOf(me) >= 0; });
    var hidden = EST.length - rows.length;
    var sumE = rows.reduce(function (s, x) { return s + x.est; }, 0), sumA = rows.reduce(function (s, x) { return s + x.act; }, 0);
    var byType = {};
    rows.forEach(function (x) { var b = byType[x.type] = byType[x.type] || { est: 0, act: 0, n: 0 }; b.est += x.est; b.act += x.act; b.n++; });
    function devHtml(e, a) { var d = Math.round((a - e) / e * 100); return '<span class="p24-dev ' + (d > 15 ? 'is-over' : d < -15 ? 'is-under' : '') + '">' + (d > 0 ? '+' : '') + d + '%</span>'; }
    function barHtml(e, a) { var max = Math.max(e, a); return '<span class="p24-ea"><i class="is-est" style="--p:' + (e / max).toFixed(3) + '"></i><i class="is-act" style="--p:' + (a / max).toFixed(3) + '"></i></span>'; }
    body.innerHTML = '<div class="pj-body-scroll"><div class="p24-est">' +
      '<div class="pj-kpis"><div class="pj-kpi"><span class="pj-kpi-label">' + icon('target') + 'Szacunek Sprintu 49</span><span class="pj-kpi-value">' + Math.round(sumE / 60) + ' <small>h</small></span><span class="pj-kpi-sub">' + rows.length + ' zadań z szacunkiem</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('timer') + 'Wykonano</span><span class="pj-kpi-value">' + Math.round(sumA / 60) + ' <small>h</small></span><span class="pj-kpi-sub">' + devHtml(sumE, sumA) + ' względem szacunku</span></div>' +
      Object.keys(byType).map(function (k) { var b = byType[k]; return '<div class="pj-kpi"><span class="pj-kpi-label">' + PJ.typeBadge(k) + '</span><span class="pj-kpi-value">' + devHtml(b.est, b.act) + '</span><span class="pj-kpi-sub">' + b.n + ' ' + PJ.plural(b.n, 'zadanie', 'zadania', 'zadań') + ' · ' + Math.round(b.est / 60) + ' h szacunku</span></div>'; }).join('') + '</div>' +
      '<div class="pj-box p24-norank">' + icon('users') + '<span>Porównanie dotyczy zadań i ich typów. Ekran nie pokazuje zestawień ani rankingów osób; szacunek służy do planowania następnego sprintu. Szacunek pochodzi z karty zadania (sekcja Czas: punkty i godziny; klik w klucz otwiera kartę), a „Wykonano” to suma wpisów czasu wszystkich osób z widoku Tydzień.' + (hidden ? ' ' + hidden + ' zadanie poufne ukryte.' : '') + '</span></div>' +
      '<table class="pj-matrix p24-est-t"><colgroup><col><col class="p24-w-step"><col class="p24-w-num"><col class="p24-w-num"><col class="p24-w-dev"></colgroup><thead><tr><th>Zadanie</th><th>Krok</th><th class="is-num">Szacunek</th><th class="is-num">Wykonano</th><th class="is-num">Różnica</th></tr></thead><tbody>' +
      rows.slice().sort(function (a, b) { return (b.act - b.est) / b.est - (a.act - a.est) / a.est; }).map(function (x) { var t = D.task(x.key); return '<tr><td><span class="cell-2"><span class="cell-title"><button class="pj-key" type="button" data-open-tab="task:' + x.key + '" data-peek="task:' + x.key + '">' + x.key + '</button> ' + esc(t.title) + '</span><span class="cell-sub">' + esc(D.typeLabel[x.type]) + ' · ' + esc(x.module) + (x.why ? ' · ' + esc(x.why) : '') + '</span></span></td><td class="p24-small">' + esc(x.step) + '</td><td class="is-num">' + hm(x.est) + '</td><td class="is-num">' + hm(x.act) + '</td><td class="is-num"><span class="p24-devcell">' + barHtml(x.est, x.act) + devHtml(x.est, x.act) + '</span></td></tr>'; }).join('') + '</tbody></table></div></div>';
  }

  // =============================================================================
  // Contract billing (client project)
  // =============================================================================
  function renderBilling() {
    var p = PJ.project(), client = D.client(p.client), contract = D.contract(p.contract), terms = TERMS[p.contract], plan = D.plans[contract.plan];
    var head = '<div class="pj-box p24-terms"><div class="pj-box-title">' + icon('contract') + 'Umowa ' + esc(contract.id) + ' · ' + esc(plan.name) + '<span class="pj-spacer"></span><a class="pj-link p24-small" href="p14-umowy.html">Umowa (Umowy i SLA)</a></div><ul>' + terms.lines.map(function (l) { return '<li>' + esc(l) + '</li>'; }).join('') + '</ul></div>';
    if (month === 'listopad') {
      var nov = NOV[p.clientId];
      if (!nov) { body.innerHTML = '<div class="pj-body-scroll"><div class="p24-bill">' + head + '<div class="pj-empty">' + icon('archive') + '<b>Listopad zamknięty</b><span>Zestawienie wysłane razem z raportem SLA ' + esc(client.slaLast.month) + '.</span></div></div></div>'; return; }
      var tot = nov.rows.reduce(function (s, r) { return s + r[2]; }, 0);
      body.innerHTML = '<div class="pj-body-scroll"><div class="p24-bill">' + head +
        '<div class="pj-kpis"><div class="pj-kpi"><span class="pj-kpi-label">' + icon('gauge') + 'Pula listopada</span><span class="pj-kpi-value">' + dur(tot) + '</span><span class="pj-kpi-sub">z ' + dur(terms.pool) + ' · ' + Math.round(tot / terms.pool * 100) + '%</span></div><div class="pj-kpi"><span class="pj-kpi-label">' + icon('briefcase') + 'Zgłoszenia</span><span class="pj-kpi-value">' + D.slaReport.tickets + '</span><span class="pj-kpi-sub">jak w raporcie SLA listopada</span></div><div class="pj-kpi"><span class="pj-kpi-label">' + icon('clock') + 'Poza godzinami ×1,5</span><span class="pj-kpi-value">' + dur(nov.night) + '</span><span class="pj-kpi-sub">EC-104 (P1, noc 19.11)</span></div><div class="pj-kpi"><span class="pj-kpi-label">' + icon('contract') + 'Ponad pulę</span><span class="pj-kpi-value">0 zł</span><span class="pj-kpi-sub">pula nieprzekroczona</span></div></div>' +
        '<table class="pj-matrix p24-bill-t"><thead><tr><th>Priorytet</th><th class="is-num">Zgłoszenia</th><th class="is-num">Czas w puli</th><th>Uwagi</th></tr></thead><tbody>' + nov.rows.map(function (r) { return '<tr><td>' + PJ.prio(r[0]) + '</td><td class="is-num">' + r[1] + '</td><td class="is-num">' + hm(r[2]) + '</td><td class="pj-muted p24-small">' + esc(r[3]) + '</td></tr>'; }).join('') + '<tr class="is-sum"><td>Razem</td><td class="is-num">' + D.slaReport.tickets + '</td><td class="is-num">' + hm(tot) + '</td><td class="pj-muted p24-small">dołączone do raportu SLA za listopad (do zatwierdzenia w P15)</td></tr></tbody></table></div></div>';
      return;
    }
    var e = entriesOf(p.clientId), sum = function (k) { return e.filter(function (x) { return x.kind === k; }).reduce(function (s, x) { return s + x.min; }, 0); };
    var pool = sum('pool'), product = sum('product'), order = sum('order'), over = Math.max(0, pool - terms.pool);
    var byKey = {};
    e.forEach(function (x) { var b = byKey[x.key] = byKey[x.key] || { key: x.key, pool: 0, product: 0, order: 0, who: {}, rows: [] }; b[x.kind] += x.min; b.who[x.who] = 1; b.rows.push(x); });
    var keys = Object.keys(byKey).sort(function (a, b) { return a.indexOf('ZL-') === 0 ? 1 : b.indexOf('ZL-') === 0 ? -1 : a < b ? 1 : -1; });
    body.innerHTML = '<div class="pj-body-scroll"><div class="p24-bill">' + head +
      '<div class="pj-kpis"><div class="pj-kpi"><span class="pj-kpi-label">' + icon('gauge') + 'Pula grudnia</span><span class="pj-kpi-value">' + dur(pool) + '</span><span class="pj-kpi-sub">z ' + dur(terms.pool) + ' · ' + Math.round(pool / terms.pool * 100) + '% · na 03.12</span><span class="pj-progress p24-pool"><i style="--p:' + Math.min(1, pool / terms.pool).toFixed(3) + '"></i></span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('contract') + 'Ponad pulę</span><span class="pj-kpi-value">' + money(Math.ceil(over / 15) * 15 / 60 * terms.rate) + '</span><span class="pj-kpi-sub">' + (over ? dur(over) + ' × ' + terms.rate + ' zł/h' : 'w puli') + '</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('package') + 'Nie obciąża klienta</span><span class="pj-kpi-value">' + dur(product) + '</span><span class="pj-kpi-sub">poprawki produktu i wydania</span></div>' +
      (order ? '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('file-text') + 'Zlecenia poza SLA</span><span class="pj-kpi-value">' + money(order / 60 * terms.rate) + '</span><span class="pj-kpi-sub">' + dur(order) + ' · ZL-2026-12</span></div>' : '') + '</div>' +
      '<table class="pj-matrix p24-bill-t"><thead><tr><th>Zgłoszenie</th><th>Kto</th><th class="is-num">W puli</th><th class="is-num">Nie obciąża</th><th class="is-num">Zlecenie</th><th></th></tr></thead><tbody>' +
      keys.map(function (k) { var b = byKey[k], t = D.ticket(k); return '<tr><td><span class="cell-2"><span class="cell-title">' + (t ? PJ.prio(t.p) + ' <button class="pj-key" type="button" data-open-tab="ticket:' + k + '" data-peek="ticket:' + k + '">' + k + '</button> ' + esc(t.title) : '<span class="pj-key">' + k + '</span> Konfiguracja raportu dziennego mocy') + '</span><span class="cell-sub">' + (t ? esc(t.channel) + ' · ' + (t.resolvedBy ? 'rozwiązuje ' + t.resolvedBy + ' (nie obciąża)' : ({ zagrozone: 'zagrożone', przekroczone: 'przekroczone', pauza: 'w pauzie', ok: 'w terminie' })[t.risk]) : 'zlecenie e-mailem 02.12, poza SLA') + '</span></span></td>' +
        '<td><span class="p24-avs">' + Object.keys(b.who).map(function (w) { return PJ.avatar(w, { size: 'sm' }); }).join('') + '</span></td><td class="is-num">' + (b.pool ? hm(b.pool) : '-') + '</td><td class="is-num">' + (b.product ? hm(b.product) : '-') + '</td><td class="is-num">' + (b.order ? hm(b.order) : '-') + '</td><td><button class="pj-icon-btn is-sm" type="button" data-p24-bill="' + k + '" aria-label="Wpisy ' + k + '" data-tip="Wpisy">' + icon('panel-right') + '</button></td></tr>'; }).join('') +
      '<tr class="is-sum"><td>Razem grudzień</td><td></td><td class="is-num">' + hm(pool) + '</td><td class="is-num">' + hm(product) + '</td><td class="is-num">' + (order ? hm(order) : '-') + '</td><td></td></tr></tbody></table>' +
      '<div class="p24-legend">' + icon('info', 'icon-sm') + 'Zestawienie idzie do klienta e-mailem razem z raportem SLA miesiąca (PDF). Klient nie ma dostępu do TentaFlow.</div></div></div>';
  }
  function billCtx(key) {
    var p = PJ.project(), rows = entriesOf(p.clientId).filter(function (x) { return x.key === key; }), t = D.ticket(key);
    var KIND = { pool: ['info', 'w puli'], product: ['muted', 'nie obciąża'], order: ['accent', 'zlecenie'] };
    PJ.ctx({ type: t ? 'Zgłoszenie klienta · czas' : 'Zlecenie poza SLA', icon: 'timer', key: key, title: t ? t.title : 'Konfiguracja raportu dziennego mocy', ref: t ? 'ticket:' + key : undefined, tabs: [{ id: 'wpisy', label: 'Wpisy grudnia', n: rows.length, render: function () {
      return rows.map(function (x) { return '<div class="pj-row is-static">' + PJ.avatar(x.who, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(x.what || '') + '</span><span class="cell-sub">' + F.date(x.at) + ' · ' + esc(D.person(x.who).name) + '</span></span><span class="pj-row-meta"><b>' + hm(x.min) + '</b>' + PJ.st(KIND[x.kind][0], KIND[x.kind][1]) + '</span></div>'; }).join('') +
        '<div class="pj-muted p24-small">Klasyfikację wpisu (pula, nie obciąża, zlecenie) zmienia PM przed wysłaniem zestawienia.</div>';
    } }] });
  }
  PJ.registerMenu('p24-export', function () {
    var p = PJ.project();
    return [{ header: 'Zestawienie ' + (month === 'grudzien' ? 'grudnia' : 'listopada') + ' · ' + (p.contract || '') }, { label: 'PDF dla klienta (z raportem SLA)', icon: 'file-pdf', run: function () { toast('Zestawienie PDF przygotowane; dołączy się do e-maila z raportem SLA'); } },
      { label: 'CSV (wpisy)', icon: 'file-xls', run: function () { toast('Pobieranie: czas-' + (p.key || p.id) + '-' + (month === 'grudzien' ? '2026-12' : '2026-11') + '.csv'); } }, { label: 'Kopiuj podsumowanie', icon: 'copy', run: function () { PJ.copy('Czas na zgłoszenia ' + (p.key || '') + ': zestawienie według umowy ' + p.contract, 'Podsumowanie skopiowane'); } }];
  });

  // =============================================================================
  // Events
  // =============================================================================
  doc.addEventListener('click', function (e) {
    if (!e.target.closest) return;
    var b;
    if ((b = e.target.closest('[data-p24-view]'))) { view = b.getAttribute('data-p24-view'); render(); return; }
    if ((b = e.target.closest('[data-p24-cell]'))) { editCell(b); return; }
    if ((b = e.target.closest('[data-p24-row]'))) { rowCtx(b.getAttribute('data-p24-row')); return; }
    if ((b = e.target.closest('[data-p24-week]'))) { if (b.getAttribute('aria-disabled') === 'true') return; var wk = +b.getAttribute('data-p24-week'); if (wk === 49 && weekShown === 49) { toast('Tydzień 50 jeszcze się nie zaczął', { tone: 'info' }); return; } weekShown = wk; render(); return; }
    if (e.target.closest('[data-p24-only]')) { onlyProject = !onlyProject; render(); return; }
    if ((b = e.target.closest('[data-p24-add]'))) { if (b.getAttribute('aria-disabled') === 'true') return; addWindow(); return; }
    if (e.target.closest('[data-p24-toggle]')) { var c = week.counter; c.on = !c.on; renderWeek(); toast(c.on ? 'Licznik wznowiony' : 'Licznik wstrzymany: ' + clockText(c.sec)); return; }
    if (e.target.closest('[data-p24-send]')) { week.state = 'wyslany'; week.counter.on = false; renderWeek(); toast('Tydzień 49 wysłany do zatwierdzenia (Anna Kowalska). Licznik wstrzymany', { undo: function () { week.state = 'otwarty'; renderWeek(); } }); return; }
    if (e.target.closest('[data-p24-unsend]')) { week.state = 'otwarty'; renderWeek(); toast('Wycofano wysyłkę tygodnia 49'); return; }
    if (e.target.closest('[data-p24-approve-all]')) { approve(TEAM.filter(function (r) { return r.state === 'przeslany'; })); return; }
    if ((b = e.target.closest('[data-p24-appr]'))) { approve(TEAM.filter(function (r) { return r.id === b.getAttribute('data-p24-appr'); })); personWeekCtx(b.getAttribute('data-p24-appr')); return; }
    if ((b = e.target.closest('[data-p24-ret]'))) { returnWindow(TEAM.filter(function (r) { return r.id === b.getAttribute('data-p24-ret'); })); return; }
    if ((b = e.target.closest('[data-p24-reopen]'))) { reopen(TEAM.filter(function (r) { return r.id === b.getAttribute('data-p24-reopen'); })[0]); return; }
    if ((b = e.target.closest('[data-p24-remind]'))) { toast('Przypomnienie wysłane: ' + D.person(b.getAttribute('data-p24-remind')).name); return; }
    if ((b = e.target.closest('[data-p24-month]'))) { month = b.getAttribute('data-p24-month'); render(); return; }
    if ((b = e.target.closest('[data-p24-bill]'))) { billCtx(b.getAttribute('data-p24-bill')); return; }
    if (e.target.closest('[data-p24-csv]')) { toast('Pobieranie: szacunek-sprint-49.csv (zadania, bez osób)'); return; }
  });
  PJ.on('project', function () { onlyProject = PJ.project().id !== 'nextapp'; PJ.ctx(null); render(); });

  // =============================================================================
  // Scenes
  // =============================================================================
  render();
  if (sc.scene === 'zatwierdzanie') { var pz = TEAM.filter(function (r) { return r.id === 'pz'; })[0]; approvals.activate('pz', { open: false }); personWeekCtx(pz.id); }
})();
