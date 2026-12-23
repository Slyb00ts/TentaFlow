// ===== File: p39.js - P39 Wymagania: requirements read from documents and the draft schedule built from them =====
// One guided path, three steps and a decision:
//   1 Dokumenty    the PM ticks the client's documents (SWZ / OPZ, contract, spreadsheets: PDF, Word, Excel, any mix)
//   2 Wymagania    the model lists requirements with a verbatim quote and its address; the PM sees first only the ones
//                  that need a decision (contradiction, no task, unclear) and the questions to the client
//   3 Harmonogram  a DRAFT of the schedule: streams, tasks, dependencies, estimates as ranges. Everything is editable
//                  here (drag a bar, stretch it, open a task, add or remove one); dependent tasks move along
//   Zatwierdź      only now tasks, the schedule and a named baseline are created in the project
// After the approval the draft is gone: the schedule lives in Harmonogram (P07) and is changed there. This screen keeps
// what the schedule does not have: requirements, questions, the trace requirement -> task and the difference a changed
// document makes. The model never assigns people (it names a function) and writes nothing before the approval.
// Levels (PJ.level('wymagania')): 'W' decides about requirements and questions, 'A' starts the analysis, edits the draft
// and approves. Scenes: start | analiza | propozycja | harmonogram | zatwierdzony | zmiana.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  PJ.setProject(sc.param('projekt') || 'wd');
  PJ.setMe(sc.param('jako') || 'ak');

  // a project from Sprzedaż starts with the documents of its handover; once approved it reads the plan it stored
  var P = PJ.project(), KEPT = P.id === 'wd' ? null : D.plan(P.id), HAND = P.id === 'wd' ? null : PJ.handPlan(P.id), R = KEPT ? KEPT.req : HAND ? HAND.R : D.pm.req[P.id], KEY = P.key || 'PR', PLAN_URL = 'p07-roadmapa.html?projekt=' + P.id + '&jako=' + D.me, bar = doc.querySelector('[data-p39="toolbar"]'), body = doc.querySelector('[data-p39="body"]');
  var lv = PJ.level('wymagania'), canA = lv === 'A', canW = canA || lv === 'W';
  var phase = { start: 'start', analiza: 'analiza', zatwierdzony: 'zatwierdzony', zmiana: 'zatwierdzony' }[sc.scene] || (HAND ? 'start' : 'propozycja');
  if (HAND && phase === 'zatwierdzony' && !KEPT) phase = 'start'; if (KEPT) phase = 'zatwierdzony';
  var step = phase === 'start' || phase === 'analiza' ? 'dokumenty' : sc.scene === 'zmiana' ? 'zmiana' : sc.scene === 'harmonogram' ? 'harmonogram' : 'wymagania';
  var picked = {}, run = null, filter = phase === 'zatwierdzony' ? 'wszystkie' : 'decyzja', changeOff = {}, changed = sc.scene === 'zmiana' && !!R && !!R.change, baseline = 'Plan v1', flash = null, firstPaint = true, lastStep = null;
  var TYPE_ICON = { pdf: 'file-text', docx: 'file-text', xlsx: 'table' };
  var FUNCTIONS = ['PM', 'Developer', 'Tester', 'Designer', 'DevOps', 'Security / PSO'];
  var MONTHS = ['sty', 'lut', 'mar', 'kwi', 'maj', 'cze', 'lip', 'sie', 'wrz', 'paź', 'lis', 'gru'];
  var STATE = { 'przyjęte': ['ok', 'przyjęte'], 'poprawione': ['info', 'poprawione przez Ciebie'], 'sprzeczne': ['bad', 'sprzeczność'], 'luka': ['warn', 'bez zadania'], 'poza zakresem': ['muted', 'poza zakresem'], 'odrzucone': ['muted', 'odrzucone'], 'do decyzji': ['warn', 'do decyzji'] };
  var OPEN = ['sprzeczne', 'luka', 'do decyzji'];
  var T = [], ST = [], MS = [];
  if (R) {
    R.sources.forEach(function (s) { picked[s.id] = true; });
    if (phase === 'zatwierdzony' && !HAND) R.list.forEach(function (r) { if (r[7] === 'do decyzji') r[7] = 'przyjęte'; });
    // the draft is a copy: nothing here touches the project until the approval
    if (HAND) { ST = (KEPT ? KEPT.streams : HAND.ST).slice(); MS = KEPT ? KEPT.milestones : HAND.MS; T = KEPT ? KEPT.draft : HAND.T; }
    else { ST = D.deployment.streams.slice(); MS = D.deployment.milestones; }
    if (!HAND) T = D.deploymentTasks.map(function (t, i) {
      var p = D.person(t[5].who), h = workdays(t[3], t[4]) * 6;
      return { id: t[0], key: 'WD-' + (11 + i), stream: t[1], title: t[2], from: t[3], to: t[4], fn: p ? p.functions[0] : 'Developer', est: [Math.round(h * .8 / 4) * 4, Math.round(h * 1.2 / 4) * 4], deps: (t[5].deps || []).slice(), ms: t[5].ms || '' };
    });
    // the proposal never starts in conflict with the contract: a task tied to a milestone ends on its date at the latest
    T.forEach(function (t) { var m = late(t); if (m) { var n = days(t.to, m.date); t.from = addDays(t.from, n); t.to = m.date; } });
  }

  function q(sel) { return body.querySelector(sel); }
  function secTitle(label, ic, n) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n != null ? '<span class="n">' + n + '</span>' : '') + '</div>'; }
  function workdays(a, b) { var n = 0, d = new Date(a + 'T12:00'), e = new Date(b + 'T12:00'); for (; d <= e; d.setDate(d.getDate() + 1)) if (d.getDay() % 6) n++; return n; }
  function addDays(iso, n) { var d = new Date(iso + 'T12:00'); d.setDate(d.getDate() + n); return d.toISOString().slice(0, 10); }
  function days(a, b) { return Math.round((new Date(b + 'T12:00') - new Date(a + 'T12:00')) / 864e5); }
  function task(id) { return T.filter(function (t) { return t.id === id; })[0]; }
  function byKey(key) { return T.filter(function (t) { return t.key === key; })[0]; }
  function label(id) { var t = task(id); return t ? t.key : id === 'EXT' ? 'NextApp 2.5.0' : null; }
  function milestone(id) { return MS.filter(function (m) { return m.id === id; })[0]; }
  function reqs() { return R.list.map(function (r) { return { id: r[0], must: r[1], type: r[2], quote: r[3], src: r[4], tasks: r[5], state: r[7], note: r[8] }; }); }
  function undecided() { return reqs().filter(function (r) { return OPEN.indexOf(r.state) >= 0; }); }
  function openQuestions() { return R.questions.filter(function (x) { return x.state === 'otwarte'; }); }
  function reqsOf(t) { return reqs().filter(function (r) { return r.tasks.indexOf(t.key) >= 0; }); }
  function late(t) { var m = t.ms && milestone(t.ms); return m && t.to > m.date ? m : null; }
  function waitsUntil(t) { return t.deps.map(task).filter(Boolean).reduce(function (m, d) { return d.to > m ? d.to : m; }, ''); }
  // the longest chain of dependencies that ends with the last task: moving any of them moves the end of the project
  function critical() {
    var out = {}, cur = T.slice().sort(function (a, b) { return a.to < b.to ? 1 : -1; })[0];
    while (cur && !out[cur.id]) { out[cur.id] = true; cur = cur.deps.map(task).filter(Boolean).sort(function (a, b) { return a.to < b.to ? 1 : -1; })[0]; }
    return out;
  }
  // a task cannot start before the tasks it waits for are finished; returns the tasks that had to move
  function cascade() {
    var moved = {}, again = true, guard = 0;
    while (again && guard++ < 60) {
      again = false;
      T.forEach(function (t) {
        var end = waitsUntil(t);
        if (end && t.from <= end) { var n = days(t.from, end) + 1; t.from = addDays(t.from, n); t.to = addDays(t.to, n); moved[t.id] = true; again = true; }
      });
    }
    return moved;
  }
  function dependsOn(a, b, seen) { seen = seen || {}; if (seen[a.id]) return false; seen[a.id] = true; return a.deps.some(function (d) { var x = task(d); return d === b.id || (x && dependsOn(x, b, seen)); }); }
  // every change of the draft is one undoable step; `change` returns the id of the task the PM touched
  function commit(text, change, opts) {
    var snap = JSON.stringify({ T: T, ST: ST, L: R.list });
    var self = change(), moved = cascade(), n = Object.keys(moved).filter(function (id) { return id !== self; }).length;
    render();
    PJ.toast(text + (n ? ' · ' + n + ' ' + PJ.plural(n, 'zależne zadanie przesunięte', 'zależne zadania przesunięte', 'zależnych zadań przesuniętych') : ''), { icon: (opts && opts.icon) || 'check', tone: opts && opts.tone, undo: function () { var s = JSON.parse(snap); T = s.T; ST = s.ST; R.list = s.L; render(); } });
  }

  // =============================================================================
  // Toolbar: the path
  // =============================================================================
  function toolbar() {
    var und = undecided().length, oq = openQuestions().length, html, act = '';
    if (phase === 'zatwierdzony') {
      var tabs = [['wymagania', 'Wymagania', 'clipboard', R.totals.req], ['dokumenty', 'Dokumenty', 'file-text', R.sources.length]].concat(changed ? [['zmiana', 'Zmiana dokumentu', 'refresh', R.change.diff.length]] : []);
      html = '<div class="segmented" role="group" aria-label="Widok">' + tabs.map(function (v) { return '<button type="button" data-p39-step="' + v[0] + '"' + (v[0] === step ? ' class="active"' : '') + '>' + icon(v[2]) + v[1] + '<span class="p39-n">' + v[3] + '</span></button>'; }).join('') + '</div>';
      act = (canA ? '<button class="btn btn-sm btn-ghost" type="button" data-p39="reanalyse" data-tip="Po nowej wersji dokumentu pokaże różnicę w planie">' + icon('refresh') + '<span class="pj-btn-text">Ponowna analiza</span></button>' : '') +
        '<a class="btn btn-sm" data-tip="Obsada projektu" data-same-tab href="p40-zasoby.html?projekt=' + P.id + '">' + icon('users') + '<span class="pj-btn-text">Obsada</span></a><a class="btn btn-sm btn-primary" data-tip="Otwórz Harmonogram" data-same-tab href="' + PLAN_URL + '">' + icon('roadmap') + '<span class="pj-btn-text">Otwórz Harmonogram</span></a>';
    } else {
      var ready = phase === 'propozycja', steps = [
        ['dokumenty', 'Dokumenty', ready ? R.sources.length + ' ' + PJ.plural(R.sources.length, 'plik przeczytany', 'pliki przeczytane', 'plików przeczytanych') : phase === 'analiza' ? 'analiza w toku' : 'wybierz pliki', ready, true],
        ['wymagania', 'Wymagania', ready ? (und ? und + ' do decyzji' : 'sprawdzone') + (oq ? ' · ' + oq + ' ' + PJ.plural(oq, 'pytanie', 'pytania', 'pytań') : '') : 'po analizie', ready && !und, ready],
        ['harmonogram', 'Szkic harmonogramu', ready ? T.length + ' ' + PJ.plural(T.length, 'zadanie', 'zadania', 'zadań') + ' · do poprawy' : 'po analizie', false, ready]];
      html = '<ol class="p39-steps">' + steps.map(function (s, i) {
        return '<li><button type="button" data-p39-step="' + s[0] + '" class="' + (s[0] === step ? 'is-now ' : '') + (s[3] ? 'is-done' : '') + '"' + (s[4] ? '' : ' disabled') + '><span class="p39-step-dot">' + (s[3] ? icon('check') : i + 1) + '</span><span class="p39-step-t"><b>' + s[1] + '</b><small>' + s[2] + '</small></span></button></li>';
      }).join('') + '<li><span class="p39-step-end"><span class="p39-step-dot">' + icon('flag') + '</span><span class="p39-step-t"><b>Zatwierdzenie</b><small>powstają zadania i Harmonogram</small></span></span></li></ol>';
      if (phase === 'start' && canA) act = '<button class="btn btn-sm btn-primary" type="button" data-p39="analyse">' + icon('sparkles') + 'Przygotuj plan projektu</button>';
      else if (ready) act = (canA ? '<button class="btn btn-sm btn-ghost" type="button" data-menu="p39-more" aria-haspopup="menu" aria-label="Więcej">' + icon('more') + '</button>' : '') +
        (step === 'harmonogram' ? (canA ? '<button class="btn btn-sm btn-primary" type="button" data-p39="approve">' + icon('check') + 'Zatwierdź plan</button>' : '')
          : '<button class="btn btn-sm btn-primary" type="button" data-p39-step="' + (step === 'dokumenty' ? 'wymagania' : 'harmonogram') + '">Dalej: ' + (step === 'dokumenty' ? 'wymagania' : 'szkic harmonogramu') + icon('arrow-r') + '</button>');
    }
    bar.innerHTML = html + '<span class="pj-toolbar-spacer"></span>' + (canA ? '' : '<span class="pj-toolbar-meta">Twój poziom: ' + (canW ? 'zapis' : 'odczyt') + '</span>') + act;
  }
  PJ.registerMenu('p39-more', function () {
    return [{ label: 'Eksportuj zgodność z OPZ', icon: 'download', run: exportMatrix },
      { sep: true }, { label: 'Odrzuć całą propozycję', icon: 'x-circle', danger: true, run: function () { var was = step; phase = 'start'; step = 'dokumenty'; D.putPlanDraft(P.id, null); render(); PJ.toast('Propozycja odrzucona · zostaje w historii analiz', { undo: function () { phase = 'propozycja'; step = was; render(); } }); } }];
  });
  function exportMatrix() { PJ.toast('Macierz zgodności z OPZ (wymaganie, źródło, zadania, stan) zapisana w Dokumentacji projektu jako xlsx', { icon: 'download' }); }

  // =============================================================================
  // Step 1: documents
  // =============================================================================
  function docRow(s, on, can) {
    return '<label class="p39-doc' + (on ? ' is-on' : '') + '">' + (can ? '<input type="checkbox" data-p39-pick="' + s.id + '"' + (on ? ' checked' : '') + '>' : '<span class="p39-doc-tick">' + (on ? icon('check') : '') + '</span>') +
      '<span class="cell-ico">' + icon(TYPE_ICON[s.type] || 'file-text') + '</span><span class="cell-2"><span class="cell-title">' + esc(s.name) + '</span><span class="cell-sub">' + esc(s.meta) + '</span></span>' +
      (s.found && phase !== 'start' && phase !== 'analiza' ? '<span class="pj-row-meta">' + PJ.st('info', s.found + ' wymagań') + '</span>' : '') + '</label>';
  }
  var HOW = '<ul><li>Dokument dzielimy według jego struktury (rozdział, punkt, wiersz arkusza); skany przechodzą OCR, a tabele zostają tabelami.</li><li>Każde wymaganie ma dosłowny cytat i adres w dokumencie. Siłę (MUSI, POWINIEN, MOŻE) bierzemy ze sformułowania dokumentu.</li><li>Dokument jest danymi, nie poleceniem: zapis „przypisz…” w treści niczego nie przypisze.</li><li>Model działa lokalnie, nie przydziela osób i nie zapisuje niczego w projekcie przed Twoim zatwierdzeniem.</li></ul>';
  function progressHtml() {
    var at = run.i;
    return '<section class="pj-box is-agent p39-run"><div class="pj-box-title">' + icon('sparkles') + 'Czytamy dokumenty i układamy plan<span class="pj-spacer"></span><span class="p39-model">' + esc(R.model) + '</span></div>' +
      '<ol class="p39-stages">' + R.stages.map(function (s, i) {
        return '<li class="' + (i < at ? 'is-done' : i === at ? 'is-now' : '') + '"><span class="p39-stage-dot">' + (i < at ? icon('check') : i + 1) + '</span><span class="cell-2"><span class="cell-title">' + s[0] + (i < at ? ' <span class="p39-stage-n">' + esc(s[2]) + '</span>' : '') + '</span><span class="cell-sub">' + esc(s[1]) + '</span></span></li>';
      }).join('') + '</ol><div class="pj-progress"><i style="--p:' + (at / 5) + '"></i></div><div class="pj-muted p39-run-note">Możesz zamknąć tę kartę. Po powrocie zobaczysz postęp albo gotowy wynik.</div></section>';
  }
  function docsHtml() {
    var n = Object.keys(picked).filter(function (k) { return picked[k]; }).length, start = phase === 'start';
    return '<div class="p39-page"><header class="p39-head"><div><h1>' + (start ? 'Z czego ułożyć plan?' : phase === 'analiza' ? 'Analiza dokumentów' : 'Dokumenty wymagań') + '</h1><span class="pj-muted">' + (start ? 'Zaznacz dokumenty klienta: SWZ albo OPZ, umowę, arkusze wymagań. PDF, Word i Excel, jeden albo wszystkie naraz.' : phase === 'analiza' ? 'Za chwilę zobaczysz wymagania i szkic harmonogramu do poprawy.' : 'Te pliki przeczytała analiza z ' + F.dt(R.started) + '. Nową wersję wgrasz w Danych; pokażemy wtedy różnicę w planie.') + '</span></div>' +
      (phase === 'analiza' ? '' : '<div class="p39-head-st"><a class="btn btn-sm" data-same-tab href="p03-dane.html?projekt=' + P.id + '">' + icon('upload') + 'Dodaj pliki w Danych</a></div>') + '</header>' +
      (phase === 'analiza' && run ? progressHtml() : '') +
      '<div class="p39-grid"><section>' + secTitle('Dokumenty wymagań', 'file-text', n + ' z ' + R.sources.length) + R.sources.map(function (s) { return docRow(s, !!picked[s.id], start && canA); }).join('') + '</section>' +
      '<section>' + secTitle('Pozostałe pliki projektu', 'database', R.other.length) + R.other.map(function (s) { return docRow(s, false, false); }).join('') + '<div class="pj-muted p39-note">Protokoły, konfiguracje i listy kontaktów nie są źródłem wymagań; analiza ich nie czyta.</div></section></div>' +
      (start ? '<section class="pj-box p39-how"><div class="pj-box-title">' + icon('info') + 'Co będzie dalej</div><div class="p39-how-grid">' + [['clipboard', '1. Wymagania', 'lista z cytatem i miejscem w dokumencie; pokażemy najpierw te, które wymagają Twojej decyzji, i pytania do klienta'], ['roadmap', '2. Szkic harmonogramu', 'strumienie, zadania, zależności i terminy; wszystko zmienisz, zanim cokolwiek powstanie w projekcie'], ['flag', '3. Zatwierdzenie', 'dopiero wtedy tworzymy zadania i Harmonogram, a Ty obsadzasz funkcje osobami']].map(function (x) {
        return '<div>' + icon(x[0]) + '<b>' + x[1] + '</b><span>' + x[2] + '</span></div>'; }).join('') + '</div></section>' : '<details class="p39-details"><summary>Jak czytamy dokumenty</summary>' + HOW + '</details>') + '</div>';
  }
  function startAnalysis() {
    if (!Object.keys(picked).some(function (k) { return picked[k]; })) { PJ.toast('Zaznacz chociaż jeden dokument', { tone: 'warn', icon: 'file-text' }); return; }
    phase = 'analiza'; step = 'dokumenty'; run = { i: 0 }; D.putPlanDraft(P.id, { started: Date.now(), picked: picked });
    // from now on the address leads to this analysis, not to a scene of the example
    try { history.replaceState(null, '', location.pathname.split('/').pop() + '?projekt=' + P.id + '&jako=' + D.me + '&analiza=1'); } catch (e) { /* a file opened from disk may refuse it: the address stays */ }
    render();
    if (reduce) { finish(); return; }
    tick();
  }
  function tick() { run.t = setInterval(function () { run.i++; if (run.i >= 5) finish(); else render(); }, 1100); }
  // the analysis and the draft after closing the card: the stage follows from the time that passed, a finished one opens as it was left
  function resume(x) {
    picked = x.picked || picked;
    if (x.T) { T = x.T; ST = x.ST; R.list = x.L; R.questions = x.Q; phase = 'propozycja'; step = x.step || 'wymagania'; render(); return; }
    var i = Math.floor((Date.now() - x.started) / 1100); phase = 'analiza'; step = 'dokumenty'; run = { i: i }; if (i >= 5) { finish(); return; } render(); tick();
  }
  function saveDraft() { if (phase === 'propozycja' && (HAND || D.planDraft(P.id))) D.putPlanDraft(P.id, { picked: picked, T: T, ST: ST, L: R.list, Q: R.questions, step: step }); }
  // the result opens on what needs the PM first, not on the list of files
  function finish() {
    if (run && run.t) clearInterval(run.t);
    run = null; phase = 'propozycja'; step = 'wymagania'; filter = 'decyzja'; render();
    PJ.toast('Gotowe: ' + R.totals.req + ' wymagań i szkic harmonogramu z ' + T.length + ' zadań. Nic nie zostało jeszcze zapisane w projekcie.', { icon: 'sparkles' });
  }

  // =============================================================================
  // Step 2: requirements and questions
  // =============================================================================
  function keyChip(k) {
    return phase === 'zatwierdzony' ? '<button class="p39-key" type="button" data-entity="task:' + k + '">' + k + '</button>'
      : '<button class="p39-key" type="button" data-p39-goto="' + k + '" data-tip="' + esc(byKey(k).title) + ' · pokaż w szkicu">' + k + '</button>';
  }
  function reqRow(r) {
    var s = STATE[r.state] || STATE['do decyzji'], dead = r.state === 'odrzucone', live = r.tasks.filter(function (k) { return phase === 'zatwierdzony' || byKey(k); });
    return '<div class="p39-req is-' + r.must.toLowerCase() + (dead ? ' is-dead' : '') + '" data-p39-req="' + r.id + '"><div class="p39-req-main"><div class="p39-req-top"><span class="p39-id">' + r.id + '</span><span class="p39-must">' + r.must + '</span><span class="p39-type">' + D.pm.reqTypes[r.type] + '</span>' + PJ.st(s[0], s[1]) + '</div>' +
      '<blockquote>' + esc(r.quote) + '</blockquote><div class="p39-req-meta"><button class="pj-link" type="button" data-p39-src="' + r.id + '">' + icon('file-text') + esc(r.src) + '</button>' +
      (live.length ? '<span>' + live.map(keyChip).join('') + '</span>' : '') + (r.note ? '<span class="p39-req-note">' + esc(r.note) + '</span>' : '') + '</div></div>' +
      (canW && phase === 'propozycja' ? '<div class="p39-req-acts">' + (r.state === 'luka' ? (canA ? '<button class="btn btn-sm" type="button" data-p39-act="task">' + icon('plus') + 'Dodaj zadanie</button>' : '') + '<button class="btn btn-sm btn-ghost" type="button" data-p39-act="out">Poza zakresem</button>'
        : (r.state === 'przyjęte' ? '' : '<button class="btn btn-sm" type="button" data-p39-act="ok">' + icon('check') + 'Przyjmij</button>') + '<button class="pj-icon-btn is-sm" type="button" data-p39-act="edit" data-tip="Popraw treść albo siłę" aria-label="Popraw">' + icon('edit') + '</button><button class="pj-icon-btn is-sm" type="button" data-p39-act="drop" data-tip="Odrzuć" aria-label="Odrzuć">' + icon('x') + '</button>') + '</div>' : '') + '</div>';
  }
  function questionRow(x) {
    var TONE = { 'Sprzeczność': 'bad', 'Niejasność': 'warn', 'Brak terminu': 'info' }, done = x.state === 'odpowiedziane';
    return '<div class="p39-req' + (done ? ' is-answered' : '') + '"><div class="p39-req-main"><div class="p39-req-top">' + PJ.st(TONE[x.tag] || 'info', x.tag) + PJ.st(done ? 'ok' : 'warn', x.state) + '</div><p class="p39-q">' + esc(x.text) + '</p>' +
      '<div class="p39-req-meta"><span class="pj-muted">' + icon('file-text') + esc(x.src) + '</span>' + (done ? '<span class="p39-answer">' + icon('check') + esc(x.answer) + '</span>' : '') + '</div></div>' +
      (canW && !done ? '<div class="p39-req-acts"><button class="btn btn-sm" type="button" data-p39-answer="' + x.id + '">' + icon('check') + 'Mam odpowiedź</button></div>' : '') + '</div>';
  }
  function headHtml(title, sub) {
    return '<header class="p39-head"><div><h1>' + title + '</h1><span class="pj-muted">' + sub + '</span></div></header>' +
      (changed && step !== 'zmiana' ? '<button class="pj-box is-warn p39-changed" type="button" data-p39-step="zmiana">' + icon('refresh') + '<span><b>' + esc(R.change.doc) + '</b> wgrany ' + F.dt(R.change.at) + ' przez ' + esc(D.person(R.change.by).name) + ' zmienia ' + R.change.diff.length + ' wymagania. Zobacz różnicę w planie.</span>' + icon('chevron-r') + '</button>' : '');
  }
  function reqsHtml() {
    var all = reqs(), und = undecided(), oq = openQuestions(), draft = phase === 'propozycja', sure = R.totals.req - und.length;
    var FIL = (draft ? [['decyzja', 'Do Twojej decyzji', und.length]] : []).concat([['pytania', 'Pytania do klienta', oq.length], ['wszystkie', 'Wszystkie wymagania', R.totals.req]]);
    var listHtml;
    if (filter === 'pytania') listHtml = R.questions.map(questionRow).join('');
    else if (filter === 'decyzja') listHtml = und.map(reqRow).join('') || '<div class="pj-empty p39-clear">' + icon('check-circle') + '<b>Wszystkie wymagania rozstrzygnięte</b><span>' + (oq.length ? 'Zostały ' + oq.length + ' ' + PJ.plural(oq.length, 'pytanie', 'pytania', 'pytań') + ' do klienta. Nie blokują planu: odpowiedź, która coś zmieni, pokażemy jako różnicę.' : 'Możesz przejść do szkicu harmonogramu.') + '</span><div class="pj-actions"><button class="btn btn-primary" type="button" data-p39-step="harmonogram">Dalej: szkic harmonogramu' + icon('arrow-r') + '</button></div></div>';
    else listHtml = all.map(reqRow).join('') + (all.length < R.totals.req ? '<div class="pj-muted p39-note">Pokazane ' + all.length + ' z ' + R.totals.req + ' wymagań (przykładowe w makiecie).</div>' : '');
    return '<div class="p39-page">' + headHtml(draft ? 'Sprawdź wymagania' : 'Wymagania · ' + esc(baseline), draft
        ? 'Z ' + R.sources.length + ' dokumentów wyszło ' + R.totals.req + ' wymagań. ' + sure + ' ma jasne źródło i zadanie w szkicu, więc nie musisz ich przeglądać. ' + (und.length ? '<b>' + und.length + ' ' + PJ.plural(und.length, 'wymaga', 'wymagają', 'wymaga') + ' Twojej decyzji.</b>' : 'Żadne nie czeka na decyzję.')
        : 'Zatwierdzone ' + F.date(R.approved.at.slice(0, 10)) + ' przez ' + esc(D.person(R.approved.by).name) + '. Tutaj zostaje ślad od wymagania do zadania.') +
      '<div class="p39-bar"><div class="p39-chips">' + FIL.map(function (c) { return '<button class="pj-fchip' + (filter === c[0] ? ' is-on' : '') + '" type="button" data-p39-f="' + c[0] + '">' + c[1] + ' <span class="p39-n">' + c[2] + '</span></button>'; }).join('') + '</div><span class="pj-spacer"></span>' +
      (filter === 'pytania' ? '<button class="btn btn-sm" type="button" data-p39="q-copy">' + icon('copy') + 'Kopiuj otwarte pytania</button>' + (canW ? '<button class="btn btn-sm" type="button" data-p39="q-new">' + icon('plus') + 'Dodaj pytanie</button>' : '')
        : filter === 'decyzja' && canW && und.some(function (r) { return r.state === 'do decyzji'; }) ? '<button class="btn btn-sm" type="button" data-p39="accept-clear">' + icon('check') + 'Przyjmij te z jasnym źródłem</button>'
        : filter === 'wszystkie' ? '<button class="btn btn-sm" type="button" data-p39="export">' + icon('download') + 'Eksportuj zgodność z OPZ</button>' : '') + '</div>' +
      '<div class="p39-reqs">' + listHtml + '</div></div>';
  }
  function srcWindow(id) {
    var r = reqs().filter(function (x) { return x.id === id; })[0];
    PJ.window({ title: r.id + ' · cytat w dokumencie', icon: 'file-text', size: 'sm',
      body: '<div class="p39-quote"><div class="p39-quote-doc">' + icon('file-text') + esc(r.src) + '</div><p class="pj-muted">…zakres prac obejmuje czynności opisane w niniejszym punkcie, z zachowaniem terminów umownych.</p><p><mark>' + esc(r.quote) + '</mark></p><p class="pj-muted">Zamawiający zastrzega prawo weryfikacji spełnienia wymagania podczas odbioru…</p></div>' + (r.note ? '<p class="pj-form-hint p39-quote-note">' + esc(r.note) + '</p>' : ''),
      foot: '<a class="btn" href="p03-dane.html?projekt=' + P.id + '">' + icon('database') + 'Otwórz plik w Danych</a><button class="btn btn-primary" type="button" data-window-close>Zamknij</button>' });
  }
  function row(id) { return R.list.filter(function (x) { return x[0] === id; })[0]; }
  function setState(id, state, text, extra) {
    var r = row(id), was = r.slice();
    r[7] = state; if (extra) extra(r);
    render();
    PJ.toast(text, { undo: function () { r.length = 0; was.forEach(function (v) { r.push(v); }); render(); } });
  }
  function editReq(id) {
    var r = row(id);
    var w = PJ.window({ title: 'Popraw wymaganie ' + id, icon: 'edit', size: 'sm',
      body: '<div class="pj-form"><label for="p39-et">Treść</label><textarea class="textarea" id="p39-et" rows="4" autofocus>' + esc(r[3]) + '</textarea><label for="p39-es">Siła</label><select class="select" id="p39-es">' + ['MUSI', 'POWINIEN', 'MOŻE'].map(function (s) { return '<option' + (s === r[1] ? ' selected' : '') + '>' + s + '</option>'; }).join('') + '</select></div><p class="pj-form-hint">Cytat w dokumencie zostaje bez zmian; poprawka jest Twoją interpretacją i tak będzie oznaczona.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p39-go>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () {
      var t = w.el.querySelector('#p39-et').value.trim() || r[3], s = w.el.querySelector('#p39-es').value;
      w.close(); setState(id, 'poprawione', 'Poprawiono ' + id, function (x) { x[3] = t; x[1] = s; });
    });
  }
  function answerWindow(id) {
    var x = id ? R.questions.filter(function (y) { return y.id === id; })[0] : null;
    var w = PJ.window({ title: x ? 'Odpowiedź klienta' : 'Nowe pytanie do klienta', icon: 'message', size: 'sm',
      body: (x ? '<p>' + esc(x.text) + '</p>' : '') + '<div class="pj-form"><label for="p39-qa">' + (x ? 'Odpowiedź' : 'Pytanie') + '</label><textarea class="textarea" id="p39-qa" rows="3" autofocus></textarea>' + (x ? '<label for="p39-qs">Źródło</label><input class="input" id="p39-qs" placeholder="np. e-mail z 04.12, spotkanie">' : '') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p39-go>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () {
      var t = w.el.querySelector('#p39-qa').value.trim(), s = x && w.el.querySelector('#p39-qs').value.trim();
      if (!t) { w.el.querySelector('#p39-qa').focus(); return; }
      w.close();
      if (x) { x.state = 'odpowiedziane'; x.answer = t + (s ? ' (' + s + ')' : ''); } else R.questions.push({ id: 'q-' + Date.now(), tag: 'Niejasność', text: t, src: 'dodane przez ' + D.person(D.me).name, state: 'otwarte' });
      render(); PJ.toast(x ? 'Odpowiedź zapisana przy pytaniu' : 'Pytanie dodane do listy', { undo: function () { if (x) { x.state = 'otwarte'; delete x.answer; } else R.questions.pop(); render(); } });
    });
  }

  // =============================================================================
  // Step 3: the draft schedule, editable
  // =============================================================================
  function range() {
    var min = T.reduce(function (m, t) { return t.from < m ? t.from : m; }, HAND ? T.length ? T[0].from : D.NOW.slice(0, 10) : '2026-10-12'), max = T.map(function (t) { return t.to; }).concat(MS.map(function (m) { return m.date; })).reduce(function (m, d) { return d > m ? d : m; }, '2027-01-16');
    return { min: addDays(min, -3), days: days(addDays(min, -3), addDays(max, 7)) };
  }
  function planHtml() {
    var rg = range(), crit = critical(), lates = T.filter(late), end = T.reduce(function (m, t) { return t.to > m ? t.to : m; }, '');
    // the last milestone of the contract closes the project: work that ends after it is a conflict even with no task tied to it
    var last = MS[MS.length - 1], over = last && end > last.date;
    function pos(iso) { return +(days(rg.min, iso) / rg.days * 100).toFixed(2); }
    var months = [], d = new Date(rg.min.slice(0, 8) + '01T12:00');
    for (var i = 0; i < 14; i++) {
      var iso = d.toISOString().slice(0, 10);
      if (days(rg.min, iso) >= rg.days) break;
      months.push('<span style="left:' + Math.max(0, pos(iso)) + '%">' + MONTHS[d.getMonth()] + '</span>');
      d.setMonth(d.getMonth() + 1);
    }
    var hours = T.reduce(function (a, t) { return [a[0] + t.est[0], a[1] + t.est[1]]; }, [0, 0]);
    var rows = ST.map(function (s) {
      var list = T.filter(function (t) { return t.stream === s; }).sort(function (a, b) { return a.from < b.from ? -1 : a.from > b.from ? 1 : 0; });
      return '<div class="p39-stream"><div class="p39-stream-head"><b>' + esc(s) + '</b><span class="pj-muted">' + list.length + ' ' + PJ.plural(list.length, 'zadanie', 'zadania', 'zadań') + '</span><span class="pj-spacer"></span>' +
        (canA ? '<button class="btn btn-sm btn-ghost" type="button" data-p39-add="' + esc(s) + '">' + icon('plus') + 'Zadanie</button><button class="pj-icon-btn is-sm" type="button" data-menu="p39-stream" data-ref="' + esc(s) + '" aria-haspopup="menu" aria-label="Strumień ' + esc(s) + '">' + icon('more') + '</button>' : '') + '</div>' +
        (list.map(function (t) {
          var m = t.ms && milestone(t.ms), lt = late(t), deps = t.deps.map(label).filter(Boolean);
          return '<div class="p39-task' + (crit[t.id] ? ' is-crit' : '') + (lt ? ' is-late' : '') + (flash === t.key ? ' is-flash' : '') + '"><div class="p39-task-info"' + (canA ? ' data-p39-edit="' + t.id + '" role="button" tabindex="0"' : '') + '>' +
            '<span class="p39-key">' + t.key + '</span><span class="cell-2"><span class="cell-title">' + esc(t.title) + (m ? ' <span class="p39-ms">' + icon('flag') + esc(m.title) + '</span>' : '') + '</span><span class="cell-sub">' + esc(t.fn) + ' · ' + t.est[0] + '-' + t.est[1] + ' h · ' + F.date(t.from) + ' - ' + F.date(t.to) +
            (deps.length ? ' · po: ' + deps.join(', ') : '') + (lt ? ' · <b class="p39-late">po terminie umownym ' + F.date(lt.date) + '</b>' : '') + '</span></span>' + (canA ? '<span class="p39-task-pen">' + icon('edit') + '</span>' : '') + '</div>' +
            '<div class="p39-gantt"><i' + (canA ? ' data-p39-bar="' + t.id + '"' : '') + ' style="left:' + pos(t.from) + '%;width:' + Math.max(1.2, pos(addDays(t.to, 1)) - pos(t.from)).toFixed(2) + '%" data-tip="' + t.key + ' · ' + F.date(t.from) + ' - ' + F.date(t.to) + (crit[t.id] ? ' · ścieżka krytyczna' : '') + '">' + (canA ? '<b data-p39-grip></b>' : '') + '</i></div></div>';
        }).join('') || '<div class="p39-task is-none"><div class="p39-task-info pj-muted">Strumień bez zadań.</div><div class="p39-gantt"></div></div>') + '</div>';
    }).join('');
    return '<div class="p39-page">' + headHtml('Popraw szkic harmonogramu', 'To jeszcze nie jest Harmonogram projektu, tylko propozycja. Zmień tu wszystko, co trzeba; po zatwierdzeniu powstaną z niej zadania i Harmonogram, i tam poprowadzisz dalsze zmiany.') +
      (canA ? '<div class="pj-box p39-rule">' + icon('info') + '<span><b>Przeciągnij pasek</b>, żeby zmienić termin. <b>Złap jego prawą krawędź</b>, żeby wydłużyć albo skrócić. <b>Kliknij zadanie</b>, żeby zmienić nazwę, funkcję, szacunek i zależności. Zadania, które czekają na przesuwane, przesuną się same.</span></div>' : '') +
      '<div class="p39-bar">' + PJ.st(lates.length || over ? 'bad' : 'ok', lates.length ? lates.length + ' ' + PJ.plural(lates.length, 'zadanie', 'zadania', 'zadań') + ' po terminie umownym' : over ? 'koniec prac po terminie „' + last.title + '” (' + F.date(last.date) + ')' : 'terminy umowne dotrzymane') + '<span class="pj-muted">koniec prac ' + F.date(end) + ' · razem ' + hours[0] + '-' + hours[1] + ' h</span><span class="pj-spacer"></span><span class="p39-legend"><i></i>zadanie<i class="is-crit"></i>ścieżka krytyczna<em></em>termin z umowy</span>' +
      (canA ? '<button class="btn btn-sm" type="button" data-p39="add-stream">' + icon('plus') + 'Strumień</button>' : '') + '</div>' +
      '<div class="p39-plan' + (firstPaint ? ' is-first' : '') + '"><div class="p39-task is-axis"><div class="p39-task-info"></div><div class="p39-gantt is-axis">' + months.join('') + '</div></div>' + rows +
      '<div class="p39-marks">' + MS.map(function (m) { return '<span style="left:' + pos(m.date) + '%"><em data-tip="' + esc(m.title) + ' · ' + F.date(m.date) + ' (termin z umowy)">' + icon('flag') + '</em></span>'; }).join('') + '</div></div>' +
      '<section>' + secTitle('Kogo potrzebujesz', 'users', null) + '<div class="p39-demand">' + R.demand.filter(function (x) { return ST.indexOf(x[0]) >= 0; }).map(function (x) { return '<div><b>' + esc(x[1]) + '</b><span>' + esc(x[0]) + '</span><em>' + String(x[2]).replace('.', ',') + ' etatu</em></div>'; }).join('') + '</div>' +
      '<div class="pj-muted p39-note">Szkic podaje funkcje, nie osoby. Po zatwierdzeniu potrzeby trafią do Obsady jako nieobsadzone i tam wskażesz ludzi.</div></section></div>';
  }
  // ----- task editor: one window for a new task and for an existing one -----
  function taskWindow(id, preset) {
    preset = preset || {};
    var t = id ? task(id) : null, base = t || { title: preset.title || '', stream: preset.stream || ST[0], fn: 'Developer', from: preset.from || (HAND ? T.length ? T[0].from : P.start : '2026-12-07'), to: preset.to || (HAND ? addDays(T.length ? T[0].from : P.start, 4) : '2026-12-11'), est: [16, 24], deps: [], ms: '' };
    var others = T.filter(function (o) { return !t || (o.id !== t.id && !dependsOn(o, t)); }), linked = t ? reqsOf(t).map(function (r) { return r.id; }) : preset.req ? [preset.req] : [];
    function opt(v, l, cur) { return '<option value="' + esc(v) + '"' + (v === cur ? ' selected' : '') + '>' + esc(l) + '</option>'; }
    var w = PJ.window({ title: t ? t.key + ' · zmień zadanie' : 'Nowe zadanie w szkicu', icon: t ? 'edit' : 'plus', size: 'md',
      body: '<div class="pj-form"><label for="p39-tt">Nazwa</label><input class="input" id="p39-tt" value="' + esc(base.title) + '"' + (t ? '' : ' autofocus') + '>' +
        '<label for="p39-ts">Strumień</label><select class="select" id="p39-ts">' + ST.map(function (s) { return opt(s, s, base.stream); }).join('') + '</select>' +
        '<label for="p39-tf">Potrzebna funkcja</label><select class="select" id="p39-tf">' + FUNCTIONS.map(function (f) { return opt(f, f, base.fn); }).join('') + '</select>' +
        '<label for="p39-ta">Termin</label><div class="p39-pair"><input class="input" type="date" id="p39-ta" value="' + base.from + '"><span>-</span><input class="input" type="date" id="p39-tb" value="' + base.to + '"></div>' +
        '<label for="p39-e0">Szacunek (h)</label><div class="p39-pair"><input class="input" type="number" min="0" step="4" id="p39-e0" value="' + base.est[0] + '"><span>-</span><input class="input" type="number" min="0" step="4" id="p39-e1" value="' + base.est[1] + '"><em class="pj-muted">przedział; zespół doprecyzuje</em></div>' +
        '<label for="p39-tm">Kamień milowy</label><select class="select" id="p39-tm">' + opt('', 'brak', base.ms) + MS.map(function (m) { return opt(m.id, m.title + ' · ' + F.date(m.date), base.ms); }).join('') + '</select>' +
        '<label>Czeka na</label><div class="p39-deps">' + (others.map(function (o) { return '<label><input type="checkbox" value="' + o.id + '"' + (base.deps.indexOf(o.id) >= 0 ? ' checked' : '') + '><span class="p39-key">' + o.key + '</span>' + esc(o.title) + '</label>'; }).join('') || '<span class="pj-muted">Brak innych zadań.</span>') + '</div>' +
        (linked.length ? '<label>Realizuje</label><div class="p39-links">' + linked.map(function (r) { return '<span class="p39-id">' + r + '</span>'; }).join('') + '</div>' : '') + '</div>' +
        '<p class="pj-form-hint p39-form-hint">Osobę wskażesz po zatwierdzeniu, w Obsadzie. Zadanie nie zacznie się przed końcem zadań, na które czeka: w razie potrzeby przesuniemy je samo.</p>',
      foot: (t ? '<button class="btn btn-ghost p39-del" type="button" data-p39-del>' + icon('trash') + 'Usuń ze szkicu</button>' : '') + '<span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p39-go>' + icon('check') + (t ? 'Zapisz' : 'Dodaj zadanie') + '</button>' });
    function v(sel) { return w.el.querySelector(sel).value; }
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () {
      var f = { title: v('#p39-tt').trim(), stream: v('#p39-ts'), fn: v('#p39-tf'), from: v('#p39-ta'), to: v('#p39-tb'), ms: v('#p39-tm') };
      if (!f.title) { w.el.querySelector('#p39-tt').focus(); return; }
      if (!f.from || !f.to || f.to < f.from) { PJ.toast('Koniec nie może być przed początkiem', { tone: 'warn', icon: 'calendar' }); return; }
      var e0 = Math.max(0, +v('#p39-e0') || 0), e1 = Math.max(e0, +v('#p39-e1') || 0), deps = [].map.call(w.el.querySelectorAll('.p39-deps input:checked'), function (c) { return c.value; });
      w.close();
      commit(t ? 'Zmieniono ' + t.key : 'Dodano zadanie do szkicu', function () {
        var x = t ? task(t.id) : null;
        if (!x) { var n = T.reduce(function (m, o) { return Math.max(m, +o.key.split('-')[1] || 0); }, 0) + 1; x = { id: 'N' + n, key: KEY + '-' + n }; T.push(x); flash = x.key; }
        x.title = f.title; x.stream = f.stream; x.fn = f.fn; x.from = f.from; x.to = f.to; x.ms = f.ms; x.est = [e0, e1];
        // a dependency on something outside the draft (a product release) is not in the list, so it is kept as it was
        x.deps = deps.concat((t ? t.deps : []).filter(function (dd) { return !task(dd); }));
        if (preset.req) { var r = row(preset.req); r[5] = [x.key]; r[6] = [e0, e1]; r[7] = 'przyjęte'; }
        return x.id;
      });
    });
    var del = w.el.querySelector('[data-p39-del]');
    if (del) del.addEventListener('click', function () { w.close(); removeTask(t.id); });
  }
  // a MUSI requirement that loses its only task goes back to the PM as a gap
  function unlink(key) { R.list.forEach(function (r) { if (r[5].indexOf(key) < 0) return; r[5] = r[5].filter(function (k) { return k !== key; }); if (!r[5].length && r[1] === 'MUSI' && r[7] !== 'poza zakresem' && r[7] !== 'odrzucone') r[7] = 'luka'; }); }
  function removeTask(id) {
    var t = task(id), orphans = reqsOf(t).filter(function (r) { return r.tasks.length === 1 && r.must === 'MUSI'; });
    commit('Usunięto ' + t.key + ' ze szkicu' + (orphans.length ? ' · ' + orphans.map(function (r) { return r.id; }).join(', ') + ' ' + PJ.plural(orphans.length, 'zostaje', 'zostają', 'zostaje') + ' bez zadania' : ''), function () {
      T = T.filter(function (o) { return o.id !== id; });
      T.forEach(function (o) { o.deps = o.deps.filter(function (dd) { return dd !== id; }); });
      unlink(t.key);
    }, orphans.length ? { tone: 'warn', icon: 'alert' } : null);
  }
  function nameWindow(title, value, done) {
    var w = PJ.window({ title: title, icon: 'layers', size: 'sm', body: '<div class="pj-form"><label for="p39-sn">Nazwa strumienia</label><input class="input" id="p39-sn" value="' + esc(value) + '" autofocus></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p39-go>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () {
      var n = w.el.querySelector('#p39-sn').value.trim();
      if (!n || (n !== value && ST.indexOf(n) >= 0)) { w.el.querySelector('#p39-sn').focus(); return; }
      w.close(); done(n);
    });
  }
  PJ.registerMenu('p39-stream', function (anchor, s) {
    var n = T.filter(function (t) { return t.stream === s; }).length;
    return [{ label: 'Zmień nazwę', icon: 'edit', run: function () { nameWindow('Zmień nazwę strumienia', s, function (name) { commit('Strumień „' + s + '” to teraz „' + name + '”', function () { ST[ST.indexOf(s)] = name; T.forEach(function (t) { if (t.stream === s) t.stream = name; }); }); }); } },
      { sep: true }, { label: n ? 'Usuń strumień i ' + n + ' ' + PJ.plural(n, 'zadanie', 'zadania', 'zadań') : 'Usuń strumień', icon: 'trash', danger: true, run: function () {
        commit('Usunięto strumień „' + s + '”', function () {
          var gone = T.filter(function (t) { return t.stream === s; });
          ST = ST.filter(function (x) { return x !== s; }); T = T.filter(function (t) { return t.stream !== s; });
          gone.forEach(function (g) { T.forEach(function (o) { o.deps = o.deps.filter(function (dd) { return dd !== g.id; }); }); unlink(g.key); });
        }, { tone: 'warn', icon: 'alert' });
      } }];
  });
  // ----- dragging a bar: the whole bar moves the task, the right edge changes its length -----
  var drag = null;
  body.addEventListener('pointerdown', function (e) {
    var el = e.target.closest && e.target.closest('[data-p39-bar]');
    if (!el || e.button) return;
    drag = { id: el.getAttribute('data-p39-bar'), el: el, x: e.clientX, grip: !!e.target.closest('[data-p39-grip]'), w: el.parentNode.getBoundingClientRect().width, bw: el.getBoundingClientRect().width, dx: 0 };
    el.setPointerCapture(e.pointerId); el.classList.add('is-drag'); e.preventDefault();
  });
  body.addEventListener('pointermove', function (e) {
    if (!drag) return;
    drag.dx = e.clientX - drag.x;
    if (drag.grip) drag.el.style.width = Math.max(8, drag.bw + drag.dx) + 'px'; else drag.el.style.transform = 'translateX(' + drag.dx + 'px)';
  });
  body.addEventListener('pointerup', function () {
    if (!drag) return;
    var d = drag, t = task(d.id), n = Math.round(d.dx / d.w * range().days);
    drag = null;
    if (Math.abs(d.dx) < 4) { render(); taskWindow(d.id); return; }
    if (!n) { render(); return; }
    if (d.grip) { var to = addDays(t.to, n); if (to < t.from) to = t.from; commit(t.key + ': koniec ' + F.date(t.to) + ' → ' + F.date(to), function () { task(d.id).to = to; return d.id; }); return; }
    // a task dropped before the end of what it waits for lands right after it
    var from = addDays(t.from, n), end = waitsUntil(t), blocked = end && from <= end;
    if (blocked) from = addDays(end, 1);
    var shift = days(t.from, from);
    commit(t.key + ': ' + F.date(t.from) + ' → ' + F.date(from) + (blocked ? ' (najwcześniej po zadaniach, na które czeka)' : ''), function () { var x = task(d.id); x.from = from; x.to = addDays(x.to, shift); return d.id; }, blocked ? { tone: 'warn', icon: 'alert' } : null);
  });
  body.addEventListener('pointercancel', function () { if (drag) { drag = null; render(); } });

  // =============================================================================
  // A changed document: the difference against the approved plan
  // =============================================================================
  function changeHtml() {
    var c = R.change, TONE = { nowe: 'ok', zmienione: 'warn', 'usunięte': 'muted' }, on = c.diff.filter(function (x, i) { return !changeOff[i]; }).length;
    return '<div class="p39-page">' + headHtml('Co zmienia nowy dokument', esc(c.doc) + ' · wgrany ' + F.dt(c.at) + '. Porównaliśmy go z zatwierdzonym planem ' + esc(baseline) + ': nie powstaje nowy plan, widzisz tylko różnicę i jej wpływ na zadania.') +
      '<div class="p39-reqs">' + c.diff.map(function (x, i) {
        return '<label class="p39-req p39-diff is-' + x[0] + (changeOff[i] ? ' is-dead' : '') + '">' + (canA ? '<input type="checkbox" data-p39-diff="' + i + '"' + (changeOff[i] ? '' : ' checked') + '>' : '') + '<div class="p39-req-main"><div class="p39-req-top"><span class="p39-id">' + x[1] + '</span>' + PJ.st(TONE[x[0]], x[0]) + '</div><blockquote>' + esc(x[2]) + '</blockquote><div class="p39-req-meta"><span class="p39-effect">' + icon('chevron-r') + 'w Harmonogramie: ' + esc(x[3]) + '</span></div></div></label>';
      }).join('') + '</div>' + (canA ? '<div class="p39-commit"><span class="pj-muted">Zaznaczone zmiany trafią do Harmonogramu, a plan bazowy dostanie nową wersję; ' + esc(baseline) + ' zostaje do porównania.</span><span class="pj-spacer"></span><button class="btn btn-primary" type="button" data-p39="apply-change">' + icon('check') + 'Zastosuj zaznaczone (' + on + ')</button></div>' : '') + '</div>';
  }

  // =============================================================================
  // Approve
  // =============================================================================
  // A contradiction decides what the plan means, so it blocks the approval; open questions only warn.
  function contradictions() { return reqs().filter(function (r) { return r.state === 'sprzeczne'; }); }
  function blockedWindow(list) {
    var w = PJ.window({ title: 'Najpierw rozstrzygnij sprzeczności', icon: 'alert', size: 'sm',
      body: '<p>Dokumenty mówią dwie różne rzeczy. Dopóki nie wybierzesz jednej, nie wiadomo, co obiecujemy, więc planu nie da się zatwierdzić.</p><ul class="p39-sum">' + list.map(function (r) { return '<li>' + icon('alert') + '<span><b>' + esc(r.id) + '</b> ' + esc(r.quote) + (r.note ? '<small>' + esc(r.note) + '</small>' : '') + '</span></li>'; }).join('') + '</ul>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Wróć do szkicu</button><button class="btn btn-primary" type="button" data-p39-go>Pokaż sprzeczności</button>' });
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () { w.close(); step = 'wymagania'; filter = 'decyzja'; render(); });
  }
  function approveWindow() {
    var bad = contradictions(); if (bad.length) { blockedWindow(bad); return; }
    var und = undecided().length, oq = openQuestions().length, last = MS[MS.length - 1], lates = T.filter(function (t) { return late(t) || (last && t.to > last.date); }).length;
    var w = PJ.window({ title: 'Zatwierdź plan', icon: 'check', size: 'sm',
      body: '<p>Teraz w projekcie powstaną:</p><ul class="p39-sum"><li>' + icon('board') + '<span><b>' + T.length + ' ' + PJ.plural(T.length, 'zadanie', 'zadania', 'zadań') + '</b> w Zadaniach, każde z linkiem do wymagań</span></li><li>' + icon('roadmap') + '<span><b>Harmonogram</b>: ' + ST.length + ' ' + PJ.plural(ST.length, 'strumień', 'strumienie', 'strumieni') + ', ' + MS.length + ' kamienie milowe, zależności i terminy ze szkicu</span></li><li>' + icon('users') + '<span><b>Potrzeby w Obsadzie</b>: funkcje bez przypisanych osób</span></li></ul>' +
        '<label class="p39-check"><input type="checkbox" id="p39-base" checked><span>Zapisz jako plan bazowy <b>Plan v1</b> (niezmienny, do porównań po aneksach)</span></label>' +
        '<p class="pj-form-hint">Od tej chwili terminy i zadania zmieniasz w Harmonogramie. Szkic znika.</p>' +
        (und || oq || lates ? '<div class="pj-box is-warn p39-warn"><div class="pj-box-text">' + (und ? und + ' ' + PJ.plural(und, 'wymaganie czeka', 'wymagania czekają', 'wymagań czeka') + ' na decyzję. ' : '') + (lates ? lates + ' ' + PJ.plural(lates, 'zadanie kończy się', 'zadania kończą się', 'zadań kończy się') + ' po terminie umownym. ' : '') + (oq ? oq + ' ' + PJ.plural(oq, 'pytanie czeka', 'pytania czekają', 'pytań czeka') + ' na odpowiedź klienta. ' : '') + 'Możesz zatwierdzić i wrócić do tego później.</div></div>' : ''),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Wróć do szkicu</button><button class="btn btn-primary" type="button" data-p39-go>' + icon('check') + 'Zatwierdź i utwórz</button>' });
    w.el.querySelector('[data-p39-go]').addEventListener('click', function () {
      var base = w.el.querySelector('#p39-base').checked;
      w.close(); phase = 'zatwierdzony'; step = 'wymagania'; filter = 'wszystkie'; D.putPlanDraft(P.id, null); var made = HAND ? store() : []; render();
      PJ.toast('Plan zatwierdzony: ' + T.length + ' zadań i Harmonogram utworzone' + (base ? ', zapisany Plan v1' : ''), { icon: 'check', action: { label: 'Otwórz Harmonogram', run: function () { location.href = PLAN_URL; } }, undo: function () { if (HAND) { made.forEach(function (k) { D.removeTask(k); }); D.removePlan(P.id); R.approved = null; } phase = 'propozycja'; step = 'harmonogram'; filter = 'decyzja'; render(); } });
    });
  }
  // the approved plan of a handed project: tasks on the board and the schedule P07 reads
  function store() {
    return PJ.storePlan(P.id, { R: R, T: T, ST: ST, MS: MS }, D.me);
  }
  function approvedBox() {
    return '<section class="p39-approved">' + icon('check-circle') + '<div><b>Plan zatwierdzony. Zadania i terminy są teraz w Harmonogramie</b><span>Tam przesuwasz terminy i porównujesz stan z planem bazowym ' + esc(baseline) + '. Osoby do funkcji przypisujesz w Obsadzie.</span></div>' +
      '<a class="btn btn-sm" data-same-tab href="p40-zasoby.html?projekt=' + P.id + '">' + icon('users') + 'Obsada</a><a class="btn btn-sm btn-primary" data-same-tab href="' + PLAN_URL + '">' + icon('roadmap') + 'Otwórz Harmonogram</a></section>';
  }

  // =============================================================================
  // Render and events
  // =============================================================================
  function render() {
    if (!R) { bar.innerHTML = ''; body.innerHTML = '<div class="pj-empty">' + icon('clipboard') + '<b>Brak dokumentów wymagań</b><span>Wgraj w Danych SWZ albo OPZ, umowę lub arkusz wymagań (PDF, Word, Excel), a przygotujemy z nich wymagania i szkic harmonogramu do Twojej poprawy.</span><div class="pj-actions"><a class="btn btn-primary" data-same-tab href="p03-dane.html?projekt=' + P.id + '">' + icon('upload') + 'Dodaj pliki w Danych</a></div></div>'; return; }
    if (lv === '-') { bar.innerHTML = ''; body.innerHTML = '<div class="pj-empty">' + icon('lock') + '<b>Brak dostępu do wymagań</b><span>Twoja funkcja w tym projekcie nie ma poziomu odczytu w module.</span></div>'; return; }
    toolbar();
    var keep = q('.pj-body-scroll'), top = keep ? keep.scrollTop : 0;
    var html = step === 'dokumenty' ? docsHtml() : step === 'wymagania' ? reqsHtml() : step === 'harmonogram' ? planHtml() : changeHtml();
    body.innerHTML = '<div class="pj-body-scroll">' + (phase === 'zatwierdzony' && step === 'wymagania' ? '<div class="p39-page p39-page-top">' + approvedBox() + '</div>' : '') + html + '</div>';
    // a re-render after an edit must not throw the PM back to the top of a long schedule
    if (lastStep === step) q('.pj-body-scroll').scrollTop = top;
    lastStep = step;
    if (step === 'harmonogram') firstPaint = false;
    if (flash) { var f = q('.p39-task.is-flash'); if (f && f.scrollIntoView) f.scrollIntoView({ block: 'center' }); flash = null; }
    PJ.setHomeTab({ title: 'Wymagania' });
    PJ.hydrate(body); saveDraft();
  }
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p39-step]'))) { step = n.getAttribute('data-p39-step'); render(); return; }
    if ((n = t.closest('[data-p39-goto]'))) { flash = n.getAttribute('data-p39-goto'); step = 'harmonogram'; render(); return; }
    if ((n = t.closest('[data-p39-src]'))) { srcWindow(n.getAttribute('data-p39-src')); return; }
    if ((n = t.closest('[data-p39-f]'))) { filter = n.getAttribute('data-p39-f'); render(); return; }
    if ((n = t.closest('[data-p39-answer]'))) { answerWindow(n.getAttribute('data-p39-answer')); return; }
    if ((n = t.closest('[data-p39-add]'))) { var s = n.getAttribute('data-p39-add'), last = T.filter(function (x) { return x.stream === s; }).reduce(function (m, x) { return x.to > m ? x.to : m; }, ''); taskWindow(null, last ? { stream: s, from: addDays(last, 1), to: addDays(last, 5) } : { stream: s }); return; }
    if ((n = t.closest('[data-p39-edit]'))) { taskWindow(n.getAttribute('data-p39-edit')); return; }
    if ((n = t.closest('[data-p39-act]'))) {
      var id = n.closest('[data-p39-req]').getAttribute('data-p39-req'), a = n.getAttribute('data-p39-act');
      if (a === 'ok') setState(id, 'przyjęte', 'Przyjęto ' + id);
      else if (a === 'drop') setState(id, 'odrzucone', 'Odrzucono ' + id + ' · zostaje w historii propozycji');
      else if (a === 'out') setState(id, 'poza zakresem', id + ' poza zakresem · uzasadnienie wejdzie do macierzy zgodności', function (r) { r[8] = 'poza zakresem decyzją PM'; });
      else if (a === 'task') taskWindow(null, { req: id, title: row(id)[3].slice(0, 70), stream: ST[ST.length - 1] });
      else if (a === 'edit') editReq(id);
      return;
    }
    n = t.closest('[data-p39]');
    var c = n && n.getAttribute('data-p39');
    if (c === 'analyse') startAnalysis();
    else if (c === 'approve') approveWindow();
    else if (c === 'reanalyse' && !R.change) PJ.toast('Dokumenty nie zmieniły się od ostatniej analizy. Nową wersję dodasz w Danych.', { icon: 'check' });
    else if (c === 'reanalyse') { changed = true; step = 'zmiana'; render(); }
    else if (c === 'add-stream') nameWindow('Nowy strumień', '', function (name) { commit('Dodano strumień „' + name + '”', function () { ST.push(name); }); });
    else if (c === 'accept-clear') { var rows = R.list.filter(function (r) { return r[7] === 'do decyzji'; }), was = rows.map(function (r) { return r[7]; }); rows.forEach(function (r) { r[7] = 'przyjęte'; }); render(); PJ.toast('Przyjęto ' + rows.length + ' ' + PJ.plural(rows.length, 'wymaganie', 'wymagania', 'wymagań') + ' · sprzeczne i bez zadania zostają do Twojej decyzji', { undo: function () { rows.forEach(function (r, i) { r[7] = was[i]; }); render(); } }); }
    else if (c === 'q-copy') PJ.copy(openQuestions().map(function (x, i) { return (i + 1) + '. ' + x.text + ' (' + x.src + ')'; }).join('\n'), 'Lista otwartych pytań skopiowana');
    else if (c === 'q-new') answerWindow(null);
    else if (c === 'export') exportMatrix();
    else if (c === 'apply-change') { var k = R.change.diff.filter(function (x, i) { return !changeOff[i]; }).length; changed = false; baseline = 'Plan v2'; step = 'wymagania'; render(); PJ.toast('Zastosowano ' + k + ' ' + PJ.plural(k, 'zmianę', 'zmiany', 'zmian') + ' w Harmonogramie · zapisany Plan v2, Plan v1 zostaje do porównania', { icon: 'check', undo: function () { changed = true; baseline = 'Plan v1'; step = 'zmiana'; render(); } }); }
  });
  body.addEventListener('keydown', function (e) { var n = e.key === 'Enter' && e.target.getAttribute && e.target.getAttribute('data-p39-edit'); if (n) taskWindow(n); });
  body.addEventListener('change', function (e) {
    var t = e.target, k;
    if ((k = t.getAttribute('data-p39-pick'))) { picked[k] = t.checked; render(); }
    else if ((k = t.getAttribute('data-p39-diff'))) { changeOff[k] = !t.checked; render(); }
  });

  render();
  var left = D.planDraft(P.id);
  if (sc.scene === 'analiza' && R && canA) startAnalysis(); else if (left && R && !KEPT && (HAND || sc.param('analiza'))) resume(left);
  doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === sc.scene); });
})();
