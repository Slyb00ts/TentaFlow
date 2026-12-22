// ===== File: p38.js - P38 Rytm zespołu: daily, the weekly report, the sprint in progress, the risk register =====
// The PM's working screen of a project. Daily and the weekly report are put together from what the project already
// records (task steps, MR, pipelines, test verdicts, the schedule); a person types only a note, a blocker or a risk, and
// a draft written by the local model is always accepted, edited or rejected by the PM. Levels come from the matrix
// function x module (PJ.level('rytm')): 'W' adds a note and a blocker on the own card and reports a risk, 'A' accepts the
// summary, runs the daily, approves and sends the report, closes the sprint and edits every risk.
// Scenes: daily | prowadzenie | developer | tydzien | sprint | zamkniecie | ryzyka | wdrozenie (project WD, no sprints).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  if (sc.scene === 'wdrozenie' && PJ.project().id !== 'wd') PJ.setProject('wd'); else PJ.setProject(PJ.project().id);
  PJ.setMe(sc.scene === 'developer' ? 'pz' : 'ak');

  var P = PJ.project(), bar = doc.querySelector('[data-p38="toolbar"]'), body = doc.querySelector('[data-p38="body"]');
  var lv = PJ.level('rytm'), canA = lv === 'A', canW = canA || lv === 'W';
  var daily = D.pm.daily[P.id], weekly = D.pm.weekly[P.id], sprint = D.pm.sprint[P.id];
  var hasSprint = !!sprint && P.modules.indexOf('sprinty') >= 0;
  var VIEWS = [['daily', 'Daily', 'sun'], ['tydzien', 'Tydzień', 'calendar']].concat(hasSprint ? [['sprint', 'Sprint', 'sprint']] : []).concat([['ryzyka', 'Ryzyka', 'alert']]);
  var view = { prowadzenie: 'daily', developer: 'daily', wdrozenie: 'tydzien', zamkniecie: 'sprint' }[sc.scene] || (VIEWS.some(function (v) { return v[0] === sc.scene; }) ? sc.scene : 'daily');
  // page state: the summary and the report start as drafts; notes and blockers typed here; the daily being run
  var st = { summary: 'szkic', report: 'szkic', notes: {}, run: null, riskFilter: 'otwarte' };
  var DAYS = ['niedziela', 'poniedziałek', 'wtorek', 'środa', 'czwartek', 'piątek', 'sobota'];

  function q(sel) { return body.querySelector(sel); }
  function dayName(iso) { return DAYS[new Date(iso + 'T12:00').getDay()]; }
  function secTitle(label, ic, n, right) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n != null ? '<span class="n">' + n + '</span>' : '') + (right ? '<span class="pj-spacer"></span>' + right : '') + '</div>'; }
  function taskRow(key) {
    var t = D.task(key);
    if (!t) return '';
    return '<button class="p38-task" type="button" data-entity="task:' + key + '"><span class="p38-key">' + key + '</span><span class="p38-task-t">' + esc(t.title) + '</span><span class="p38-step">' + esc(PJ.stepLabel(t.proc, t.step)) + '</span></button>';
  }
  function waitsLabel(w) {
    if (D.person(w)) return D.person(w).name;
    var e = D.entity(w); return e ? (e.num || e.key || e.name || e.title) : w;
  }
  function noAccess() { body.innerHTML = '<div class="pj-empty">' + icon('lock') + '<b>Brak dostępu do Rytmu zespołu</b><span>Twoja funkcja w tym projekcie nie ma poziomu odczytu w module. Macierz funkcja × moduł zmienia PM w Ustawieniach projektu.</span></div>'; }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function toolbar() {
    var act = '';
    if (view === 'daily' && daily) act = canA ? '<button class="btn btn-sm btn-primary" type="button" data-p38="run">' + icon('play') + 'Prowadź daily</button>' : '';
    else if (view === 'tydzien' && weekly) act = canA ? '<button class="btn btn-sm" type="button" data-p38="send"' + (st.report === 'szkic' ? ' aria-disabled="true" data-tip="Najpierw zatwierdź raport"' : '') + '>' + icon('send') + 'Wyślij</button><button class="btn btn-sm btn-primary" type="button" data-p38="approve"' + (st.report !== 'szkic' ? ' aria-disabled="true"' : '') + '>' + icon('check') + (st.report === 'szkic' ? 'Zatwierdź raport' : 'Zatwierdzony') + '</button>' : '';
    else if (view === 'sprint') act = '<a class="btn btn-sm" data-same-tab href="p05-zadania.html?scene=backlog">' + icon('sprint') + 'Planowanie następnego</a>' + (canA ? '<button class="btn btn-sm btn-primary" type="button" data-p38="close">' + icon('flag') + 'Zamknij sprint</button>' : '');
    else if (view === 'ryzyka') act = canW ? '<button class="btn btn-sm btn-primary" type="button" data-p38="risk-new">' + icon('plus') + 'Nowe ryzyko</button>' : '';
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok">' + VIEWS.map(function (v) { return '<button type="button" data-p38-view="' + v[0] + '"' + (v[0] === view ? ' class="active"' : '') + '>' + icon(v[2]) + v[1] + '</button>'; }).join('') + '</div>' +
      '<span class="pj-toolbar-meta">' + (canA ? '' : 'Twój poziom: ' + (canW ? 'zapis (własna notatka, blokada, ryzyko)' : 'odczyt')) + '</span><span class="pj-toolbar-spacer"></span>' + act;
  }

  // =============================================================================
  // Daily
  // =============================================================================
  function blockersOf(p) { return p.blockers.concat((st.notes[p.who] || []).filter(function (n) { return n.block; })).filter(function (b) { return !b.gone; }); }
  function personCard(p, i, focus) {
    var me = p.who === D.me, mayWrite = canA || (canW && me), x = D.person(p.who), blocks = blockersOf(p), notes = (st.notes[p.who] || []).filter(function (n) { return !n.block; });
    return '<article class="p38-card' + (blocks.length ? ' has-block' : '') + (focus ? ' is-focus' : '') + '" data-p38-card="' + p.who + '" style="--i:' + i + '"><header class="p38-card-head">' + PJ.avatar(p.who) +
      '<span class="cell-2"><span class="cell-title">' + esc(x.name) + (me ? ' <span class="pj-muted">(Ty)</span>' : '') + '</span><span class="cell-sub">' + esc(p.agent ? 'agent · ' + (x.model || 'model lokalny') : x.fn) + (p.absence ? ' · ' + esc(p.absence) : '') + '</span></span>' +
      (p.load ? '<span class="p38-load' + (p.load > 90 ? ' is-bad' : '') + '" data-tip="Obciążenie w tym tygodniu: wszystkie projekty">' + p.load + '%</span>' : '') + '</header>' +
      '<div class="p38-sec"><h4>Od wczoraj</h4>' + (p.since.length ? p.since.map(function (s) { return '<button class="p38-line" type="button" data-entity="' + s[2] + '">' + icon(s[0]) + '<span>' + esc(s[1]) + '</span></button>'; }).join('') : '<span class="pj-muted">bez zmian w historii</span>') + '</div>' +
      '<div class="p38-sec"><h4>Dziś w toku</h4>' + (p.now.map(taskRow).join('') || '<span class="pj-muted">' + esc(p.note || 'brak zadań w toku') + '</span>') + (p.now.length && p.note ? '<span class="pj-muted">' + esc(p.note) + '</span>' : '') + '</div>' +
      (blocks.length ? '<div class="p38-sec is-block"><h4>Blokady</h4>' + blocks.map(function (b) {
        return '<div class="p38-block">' + icon('alert') + '<span class="cell-2"><span class="cell-title">' + esc(b.text) + '</span><span class="cell-sub">czeka na: ' + esc(waitsLabel(b.waits)) + ' · od ' + F.date(b.since) + '</span></span>' +
          (canA || mayWrite ? '<button class="pj-icon-btn is-sm" type="button" data-menu="p38-block" data-ref="' + p.who + '|' + b.id + '" aria-label="Akcje blokady" aria-haspopup="menu">' + icon('more') + '</button>' : '') + '</div>';
      }).join('') + '</div>' : '') +
      (notes.length ? '<div class="p38-sec"><h4>Notatki</h4>' + notes.map(function (n) { return '<div class="p38-note">' + esc(n.text) + '</div>'; }).join('') + '</div>' : '') +
      (mayWrite && !p.agent ? '<footer class="p38-card-foot"><button class="btn btn-sm btn-ghost" type="button" data-p38-note="' + p.who + '">' + icon('note') + 'Dodaj notatkę</button><button class="btn btn-sm btn-ghost" type="button" data-p38-block="' + p.who + '">' + icon('alert') + 'Zgłoś blokadę</button></footer>' : '') + '</article>';
  }
  function summaryHtml() {
    var ok = st.summary === 'przyjete';
    // a draft of the model is the PM's to judge; the team reads the summary once it is accepted
    if (!canA && !ok) return '<section class="pj-box p38-sum"><div class="pj-box-title">' + icon('sparkles') + 'Streszczenie na dziś</div><div class="pj-box-text">Zobaczysz je, gdy PM je przyjmie. Niżej jest to, co wynika wprost z historii zadań.</div></section>';
    return '<section class="pj-box is-agent p38-sum"><div class="pj-box-title">' + icon('sparkles') + 'Streszczenie na dziś<span class="pj-spacer"></span><span class="p38-model">' + (ok ? 'przyjęte przez ' + esc(D.person(P.pm).name) + ' · widoczne dla zespołu' : 'szkic: ' + esc(daily.model) + ' · do decyzji PM') + '</span></div>' +
      '<ol class="p38-sum-list">' + daily.summary.map(function (s) { return '<li>' + PJ.md(s) + '</li>'; }).join('') + '</ol>' +
      (canA && !ok ? '<div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button" data-p38="sum-ok">' + icon('check') + 'Przyjmij</button><button class="btn btn-sm" type="button" data-p38="sum-edit">' + icon('edit') + 'Edytuj</button><span class="pj-muted">Przyjęte streszczenie zobaczy zespół na swoim daily i w Chacie projektu.</span></div>' : '') +
      '</section>';
  }
  function dailyHtml() {
    if (!daily) return '<div class="pj-empty">' + icon('sun') + '<b>Daily złoży się samo</b><span>Gdy w projekcie pojawią się zadania z historią kroków, zobaczysz tu każdą osobę: co ruszyło od wczoraj, co jest w toku i co blokuje.</span>' + (canW ? '<div class="pj-actions"><button class="btn btn-primary" type="button" data-cmd="new.task">' + icon('plus') + 'Utwórz pierwsze zadanie</button></div>' : '') + '</div>';
    var agents = daily.people.filter(function (p) { return p.agent; }).length, blocks = daily.people.reduce(function (n, p) { return n + blockersOf(p).length; }, 0);
    // the signed-in person reads their own card first
    var ppl = daily.people.slice().sort(function (a, b) { return (b.who === D.me) - (a.who === D.me); });
    return '<div class="p38-page"><header class="p38-head"><div><h1>Daily · ' + dayName(daily.day) + ' ' + F.date(daily.day) + '</h1><span class="pj-muted">od wczoraj (' + dayName(daily.prev) + ' ' + F.date(daily.prev) + ') · ' + (daily.people.length - agents) + ' ' + PJ.plural(daily.people.length - agents, 'osoba', 'osoby', 'osób') +
      (agents ? ' i ' + agents + ' ' + PJ.plural(agents, 'agent', 'agentów', 'agentów') : '') + ' · spotkanie o ' + daily.at + ' · składa się z historii zadań, MR i testów</span></div>' +
      '<div class="p38-head-st">' + PJ.st(blocks ? 'bad' : 'ok', blocks ? blocks + ' ' + PJ.plural(blocks, 'blokada', 'blokady', 'blokad') : 'bez blokad') + PJ.st(daily.stalled.length ? 'warn' : 'ok', daily.stalled.length + ' stoi ponad 3 dni') + '</div></header>' +
      summaryHtml() +
      '<div class="p38-cards">' + ppl.map(function (p, i) { return personCard(p, i); }).join('') + '</div>' +
      '<section class="p38-stalled">' + secTitle('Stoją w jednym kroku ponad 3 dni robocze', 'hourglass', daily.stalled.length) + daily.stalled.map(function (s) {
        var t = D.task(s[0]); return '<button class="pj-row" type="button" data-entity="task:' + s[0] + '"><span class="cell-ico">' + PJ.avatar(t && t.who, { size: 'sm' }) + '</span><span class="cell-2"><span class="cell-title">' + s[0] + ' · ' + esc(t ? t.title : '') + '</span><span class="cell-sub">krok „' + esc(s[2]) + '”</span></span><span class="pj-row-meta">' + PJ.st(s[1] > 4 ? 'bad' : 'warn', s[1] + ' dni') + '</span></button>';
      }).join('') + '</section></div>';
  }
  // "Prowadź daily": one person at a time, two minutes each
  function runHtml() {
    var r = st.run, p = daily.people[r.i], left = Math.max(0, 120 - r.sec);
    return '<div class="p38-run" role="dialog" aria-label="Prowadzenie daily"><div class="p38-run-bar"><b>Daily · ' + (r.i + 1) + ' z ' + daily.people.length + '</b><span class="p38-dots">' + daily.people.map(function (x, i) { return '<i class="' + (i < r.i ? 'is-done' : i === r.i ? 'is-now' : '') + '" data-tip="' + esc(D.person(x.who).name) + '"></i>'; }).join('') + '</span>' +
      '<span class="pj-spacer"></span><span class="p38-timer' + (left <= 20 ? ' is-low' : '') + '" data-p38="timer">' + Math.floor(left / 60) + ':' + ('0' + left % 60).slice(-2) + '</span><span class="pj-muted">2 minuty na osobę</span>' +
      '<button class="btn btn-sm" type="button" data-p38="run-next">' + (r.i < daily.people.length - 1 ? 'Następna osoba' + icon('chevron-r') : icon('check') + 'Zakończ daily') + '</button><button class="btn btn-sm btn-ghost" type="button" data-p38="run-stop">Przerwij</button></div>' +
      '<div class="p38-run-card">' + personCard(p, 0, true) + '</div></div>';
  }
  function tick() {
    if (!st.run) return;
    st.run.sec++;
    var t = q('[data-p38="timer"]'), left = Math.max(0, 120 - st.run.sec);
    if (t) { t.textContent = Math.floor(left / 60) + ':' + ('0' + left % 60).slice(-2); t.classList.toggle('is-low', left <= 20); }
  }
  function startRun() { st.run = { i: 0, sec: 0, t: setInterval(tick, 1000) }; render(); }
  function stopRun(done) {
    clearInterval(st.run.t); st.run = null; render();
    if (done) PJ.toast('Daily zakończone · ' + daily.people.reduce(function (n, p) { return n + blockersOf(p).length; }, 0) + ' blokad do zdjęcia, notatki zapisane przy osobach', { icon: 'check' });
  }
  function noteWindow(who, block) {
    var x = D.person(who), opts = D.tasksOf(P.id).filter(function (t) { return t.step !== 'gotowe'; }).slice(0, 14);
    var w = PJ.window({ title: (block ? 'Zgłoś blokadę' : 'Notatka do daily') + ' · ' + x.name, icon: block ? 'alert' : 'note', size: 'sm',
      body: '<div class="pj-form"><label for="p38-nt">' + (block ? 'Powód blokady' : 'Notatka') + '</label><textarea class="textarea" id="p38-nt" rows="3" autofocus placeholder="' + (block ? 'Co stoi i dlaczego' : 'Jedno zdanie, którego nie widać w historii zadań') + '"></textarea>' +
        (block ? '<label for="p38-nw">Czeka na</label><select class="select" id="p38-nw"><optgroup label="Osoba">' + (D.members[P.id] || []).map(function (m) { return '<option value="' + m[0] + '">' + esc(D.person(m[0]).name) + '</option>'; }).join('') + '<option value="klient">klient</option></optgroup><optgroup label="Zadanie">' + opts.map(function (t) { return '<option value="task:' + t.key + '">' + t.key + ' · ' + esc(t.title.slice(0, 40)) + '</option>'; }).join('') + '</optgroup></select>' : '') + '</div>' +
        (block ? '<p class="pj-form-hint">Blokadę zobaczy PM na daily i osoba, na którą czekasz, w swojej Skrzynce.</p>' : ''),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p38-save>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p38-save]').addEventListener('click', function () {
      var text = w.el.querySelector('#p38-nt').value.trim(), wt = w.el.querySelector('#p38-nw');
      if (!text) { w.el.querySelector('#p38-nt').focus(); return; }
      var n = { id: 'n-' + Date.now(), text: text, block: block, waits: wt ? wt.value : null, since: D.NOW.slice(0, 10) };
      (st.notes[who] = st.notes[who] || []).push(n);
      w.close(); render();
      PJ.toast(block ? 'Blokada zgłoszona · czeka na: ' + waitsLabel(n.waits) : 'Notatka dodana do daily', { undo: function () { st.notes[who].splice(st.notes[who].indexOf(n), 1); render(); } });
    });
  }
  function findBlock(ref) {
    var a = ref.split('|'), p = daily.people.filter(function (x) { return x.who === a[0]; })[0];
    return { p: p, b: blockersOf(p).filter(function (b) { return b.id === a[1]; })[0] };
  }
  PJ.registerMenu('p38-block', function (anchor, ref) {
    var f = findBlock(ref);
    return [
      { label: 'Odblokowane', icon: 'check', run: function () { f.b.gone = true; render(); PJ.toast('Blokada zdjęta: ' + f.b.text, { undo: function () { f.b.gone = false; render(); } }); } },
      { label: 'Przypomnij: ' + waitsLabel(f.b.waits), icon: 'bell', run: function () { PJ.toast('Przypomnienie trafiło do Skrzynki: ' + waitsLabel(f.b.waits), { icon: 'bell' }); } },
      { label: 'Zapisz jako ryzyko', icon: 'alert', disabled: canW ? undefined : 'Wymaga poziomu zapisu', run: function () { riskWindow(null, f.b.text); } }
    ];
  });

  // =============================================================================
  // Weekly report
  // =============================================================================
  function sparkHtml(v) {
    if (!v.length) return '';
    var max = Math.max.apply(null, v), min = Math.min.apply(null, v) - .4, w = 200, h = 44;
    var pts = v.map(function (x, i) { return (i * w / (v.length - 1)).toFixed(1) + ',' + (h - 4 - (x - min) / (max - min) * (h - 10)).toFixed(1); });
    return '<svg class="p38-spark" viewBox="0 0 ' + w + ' ' + h + '" preserveAspectRatio="none" aria-hidden="true"><polyline points="' + pts.join(' ') + '"/>' + pts.map(function (p, i) { var c = p.split(','); return '<circle cx="' + c[0] + '" cy="' + c[1] + '" r="' + (i === pts.length - 1 ? 3 : 1.8) + '"/>'; }).join('') + '</svg>';
  }
  function weeklyHtml() {
    if (!weekly) return '<div class="pj-empty">' + icon('calendar') + '<b>Raport tygodniowy powstanie w poniedziałek</b><span>Szkic składa się z zadań, terminów i ryzyk projektu. PM go zatwierdza i wysyła.</span>' + (canW ? '<div class="pj-actions"><button class="btn btn-primary" type="button" data-cmd="new.task">' + icon('plus') + 'Utwórz pierwsze zadanie</button></div>' : '') + '</div>';
    var approved = st.report !== 'szkic', risks = D.risks.filter(function (r) { return r.project === P.id && r.state !== 'zamknięte'; });
    return '<div class="p38-page"><header class="p38-head"><div><h1>Tydzień ' + weekly.week + ' · ' + F.date(weekly.from) + ' - ' + F.date(weekly.to) + '</h1><span class="pj-muted">' + esc(weekly.context) + ' · szkic z ' + F.dt(weekly.drafted) + ' · powstaje co poniedziałek z danych projektu</span></div>' +
      '<div class="p38-head-st">' + PJ.st(st.report === 'szkic' ? 'warn' : st.report === 'wyslany' ? 'ok' : 'info', st.report === 'szkic' ? 'szkic czeka na PM' : st.report === 'wyslany' ? 'wysłany' : 'zatwierdzony') + '</div></header>' +
      '<div class="pj-kpis">' + weekly.kpis.map(function (k) { return '<div class="pj-kpi' + (k[4] === 'ok' ? '' : ' is-' + k[4]) + '"><span class="pj-kpi-label">' + esc(k[0]) + '</span><span class="pj-kpi-value">' + k[1] + ' <small>' + esc(k[2]) + '</small></span><span class="pj-kpi-sub">' + esc(k[3]) + '</span></div>'; }).join('') + '</div>' +
      '<div class="p38-grid"><div class="p38-col">' +
      '<section class="pj-box is-agent"><div class="pj-box-title">' + icon('sparkles') + 'Podsumowanie<span class="pj-spacer"></span><span class="p38-model">' + (approved ? 'zatwierdzone przez ' + esc(D.person(P.pm).name) : 'szkic modelu lokalnego · sprawdź liczby i ton') + '</span></div>' +
      '<div class="p38-draft"' + (canA && !approved ? ' contenteditable="true" data-p38="draft" aria-label="Treść raportu"' : '') + '>' + weekly.draft.map(function (s) { return '<p>' + PJ.md(s) + '</p>'; }).join('') + '</div>' +
      '<div class="pj-box-acts"><span class="pj-muted">Kopiuj:</span><button class="btn btn-sm" type="button" data-p38-copy="tekst">' + icon('copy') + 'Tekst</button><button class="btn btn-sm" type="button" data-p38-copy="markdown">' + icon('code') + 'Markdown</button>' +
      (canA && !approved ? '<span class="pj-spacer"></span><span class="pj-muted">kliknij w tekst, żeby poprawić</span>' : '') + '</div></section>' +
      '<section>' + secTitle('Ryzyka projektu', 'alert', risks.length, '<button class="pj-link" type="button" data-p38-view="ryzyka">Rejestr ryzyk</button>') + (risks.map(function (r) { return riskRow(r); }).join('') || '<div class="pj-muted">Brak otwartych ryzyk.</div>') + '</section>' +
      '</div><aside class="p38-col">' +
      '<section class="pj-box"><div class="pj-box-title">' + icon('flag') + 'Najbliższy termin</div><button class="p38-ms" type="button" data-entity="' + weekly.milestone.ref + '"><b>' + esc(weekly.milestone.label) + '</b><span>' + F.date(weekly.milestone.date) + ' · za ' + Math.round((new Date(weekly.milestone.date) - new Date(D.NOW.slice(0, 10))) / 864e5) + ' dni</span></button></section>' +
      (weekly.cycle.length ? '<section class="pj-box"><div class="pj-box-title">' + icon('trending-up') + 'Czas realizacji · 6 tygodni</div>' + sparkHtml(weekly.cycle) + '<div class="pj-muted">od wejścia w realizację do „Gotowe”, w dniach roboczych; liczone dla zadań, nie dla osób</div></section>' : '') +
      (weekly.pingpong.length ? '<section class="pj-box"><div class="pj-box-title">' + icon('refresh') + 'Wracały z testów do kodu</div>' + weekly.pingpong.map(function (x) {
        return '<button class="p38-pp" type="button" data-entity="task:' + x[0] + '"><span class="p38-key">' + x[0] + '</span><span class="p38-rounds">' + x[2].map(function (r, i) { return '<i data-tip="Runda ' + (i + 1) + ': ' + esc(r) + '">' + (i + 1) + '</i>'; }).join('') + '</span><span class="pj-muted">' + x[1] + ' ' + PJ.plural(x[1], 'runda', 'rundy', 'rund') + '</span></button>';
      }).join('') + '</section>' : '') +
      '<section>' + secTitle('Poprzednie raporty', 'archive', weekly.archive.length) + weekly.archive.map(function (a) { return '<button class="pj-row" type="button" data-p38-old="' + a[0] + '"><span class="cell-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">Tydzień ' + a[0] + '</span><span class="cell-sub">' + F.date(a[1]) + ' · ' + esc(D.person(a[2]).name) + '</span></span><span class="pj-row-meta">' + PJ.st('ok', a[3]) + '</span></button>'; }).join('') + '</section>' +
      '</aside></div></div>';
  }
  function sendWindow() {
    var w = PJ.window({ title: 'Wyślij raport · tydzień ' + weekly.week, icon: 'send', size: 'sm',
      body: '<p>Raport wychodzi w zatwierdzonej treści. Wersja dla klienta to PDF bez liczb wewnętrznych (punkty, obciążenie, marża): klient nie ma konta w TentaFlow.</p><div class="p38-rcp">' + weekly.recipients.map(function (r, i) {
        return '<label class="p38-rcp-row"><input type="checkbox" data-p38-rcp="' + i + '"' + (r[2] ? ' checked' : '') + '>' + icon(r[1] === 'chat' ? 'message' : r[1] === 'client' ? 'file-text' : 'mail') + '<span>' + esc(r[0]) + '</span></label>'; }).join('') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p38-go>' + icon('send') + 'Wyślij</button>' });
    w.el.querySelector('[data-p38-go]').addEventListener('click', function () {
      var n = w.el.querySelectorAll('[data-p38-rcp]:checked').length;
      if (!n) return;
      w.close(); st.report = 'wyslany'; render();
      PJ.toast('Raport tygodnia ' + weekly.week + ' wysłany do ' + n + ' ' + PJ.plural(n, 'odbiorcy', 'odbiorców', 'odbiorców') + ' · zapisany w Dokumentacji projektu', { icon: 'send', undo: function () { st.report = 'zatwierdzony'; render(); } });
    });
  }

  // =============================================================================
  // Sprint in progress
  // =============================================================================
  function burnHtml() {
    var b = sprint.burn, n = b.length, top = sprint.committed + sprint.added, w = 560, h = 190, px = 34, py = 14, iw = w - px - 10, ih = h - py - 26;
    function x(i) { return px + i * iw / n; } function y(v) { return py + ih - v / top * ih; }
    var done = b.filter(function (v) { return v != null; }), act = 'M' + x(0) + ',' + y(sprint.committed) + done.map(function (v, i) { return ' L' + x(i + 1).toFixed(1) + ',' + y(v).toFixed(1); }).join('');
    var grid = [0, .5, 1].map(function (k) { return '<line class="p38-grid-l" x1="' + px + '" x2="' + (w - 10) + '" y1="' + y(top * k) + '" y2="' + y(top * k) + '"/><text class="p38-ax" x="' + (px - 6) + '" y="' + (y(top * k) + 3) + '" text-anchor="end">' + Math.round(top * k) + '</text>'; }).join('');
    var days = b.map(function (v, i) { return '<text class="p38-ax" x="' + x(i + 1) + '" y="' + (h - 8) + '" text-anchor="middle">' + (i + 1) + '</text>'; }).join('');
    var last = done.length;
    return '<svg class="p38-burn" viewBox="0 0 ' + w + ' ' + h + '" role="img" aria-label="Wykres spalania: zostało ' + done[last - 1] + ' z ' + top + ' punktów w dniu ' + last + ' z ' + n + '">' + grid + days +
      '<line class="p38-ideal" x1="' + x(0) + '" y1="' + y(sprint.committed) + '" x2="' + x(n) + '" y2="' + y(0) + '"/><path class="p38-actual" pathLength="1" d="' + act + '"/>' +
      done.map(function (v, i) { return '<circle class="p38-pt" cx="' + x(i + 1).toFixed(1) + '" cy="' + y(v).toFixed(1) + '" r="3" style="--i:' + i + '"><title>Dzień ' + (i + 1) + ': zostało ' + v + ' pkt</title></circle>'; }).join('') +
      '<text class="p38-now" x="' + (x(last) + 8) + '" y="' + (y(done[last - 1]) - 6) + '">' + done[last - 1] + ' pkt</text></svg>';
  }
  function sprintTasks() { return D.tasksOf(P.id).filter(function (t) { return t.sprint === sprint.name && t.type !== 'epic'; }); }
  function isDone(t) { return t.step === 'gotowe' || t.step === 'wydanie'; }
  function sprintHtml() {
    var s = P.sprint, tasks = sprintTasks(), open = tasks.filter(function (t) { return !isDone(t); }), left = sprint.burn.filter(function (v) { return v != null; }).pop(), total = sprint.committed + sprint.added;
    var avg = Math.round(sprint.velocity.filter(function (v) { return v[2] != null; }).slice(-3).reduce(function (a, v) { return a + v[2]; }, 0) / 3), vmax = Math.max.apply(null, sprint.velocity.map(function (v) { return Math.max(v[1], v[2] || 0); }));
    return '<div class="p38-page"><header class="p38-head"><div><h1>' + esc(s.name) + ' · dzień ' + s.day + ' z ' + s.days + '</h1><span class="pj-muted">' + F.date(s.from) + ' - ' + F.date(s.to) + ' · kończy się jutro · następny: ' + esc(P.nextSprint.name) + ' od ' + F.date(P.nextSprint.from) + '</span></div>' +
      '<div class="p38-head-st">' + (st.closed ? PJ.st('muted', 'zamknięty') : PJ.st(left > total * .3 ? 'warn' : 'ok', 'zostało ' + left + ' z ' + total + ' pkt')) + '</div></header>' +
      '<section class="pj-box p38-goal"><div class="pj-box-title">' + icon('target') + 'Cel sprintu' + (canA ? '<span class="pj-spacer"></span><button class="pj-link" type="button" data-p38="goal">Zmień</button>' : '') + '</div><div class="p38-goal-text">' + esc(sprint.goal) + '</div></section>' +
      '<div class="p38-grid"><div class="p38-col"><section class="pj-box"><div class="pj-box-title">' + icon('trending-up') + 'Spalanie<span class="pj-spacer"></span><span class="p38-legend"><i class="is-ideal"></i>idealne<i class="is-actual"></i>zostało</span></div>' + burnHtml() +
      '<div class="pj-muted">Zobowiązanie ' + sprint.committed + ' pkt, w trakcie dodano ' + sprint.added + ' pkt. Do końca brakuje ' + left + ' pkt w ' + open.length + ' ' + PJ.plural(open.length, 'zadaniu', 'zadaniach', 'zadaniach') + '.</div></section>' +
      '<section>' + secTitle('Niedokończone', 'board', open.length, '<a class="pj-link" data-same-tab href="p05-zadania.html">Tablica sprintu</a>') + open.map(function (t) {
        return '<button class="pj-row" type="button" data-entity="task:' + t.key + '"><span class="cell-ico">' + PJ.avatar(t.who, { size: 'sm' }) + '</span><span class="cell-2"><span class="cell-title">' + t.key + ' · ' + esc(t.title) + '</span><span class="cell-sub">' + esc(PJ.stepLabel(t.proc, t.step)) + (t.due ? ' · termin ' + F.date(t.due) : '') + '</span></span><span class="pj-row-meta"><b>' + (t.points || '-') + ' pkt</b></span></button>';
      }).join('') + '</section></div><aside class="p38-col">' +
      '<section class="pj-box"><div class="pj-box-title">' + icon('gauge') + 'Prędkość<span class="pj-spacer"></span><span class="p38-model">średnia 3 sprintów: ' + avg + ' pkt</span></div><div class="p38-vel">' + sprint.velocity.map(function (v, i) {
        return '<div class="p38-vel-col" style="--i:' + i + '" data-tip="' + v[0] + ': plan ' + v[1] + ' pkt' + (v[2] != null ? ', dowiezione ' + v[2] + ' pkt' : ', w toku') + '"><span class="p38-vel-bars"><i class="is-plan" style="--h:' + v[1] / vmax + '"></i><i class="is-done' + (v[2] == null ? ' is-now' : '') + '" style="--h:' + (v[2] == null ? (total - left) / vmax : v[2] / vmax) + '"></i></span><span class="p38-ax-l">' + v[0] + '</span></div>';
      }).join('') + '</div><div class="pj-muted">Zobowiązanie Sprintu 49 (' + sprint.committed + ' pkt) jest o ' + Math.round((sprint.committed / avg - 1) * 100) + '% wyższe niż średnia prędkość.</div></section>' +
      '<section>' + secTitle('Zmiany zakresu w trakcie', 'plus', sprint.scope.length) + sprint.scope.map(function (c) { return '<button class="pj-row" type="button" data-entity="task:' + c[1] + '"><span class="cell-ico">' + icon('plus') + '</span><span class="cell-2"><span class="cell-title">' + c[1] + ' dodane ' + c[2] + '</span><span class="cell-sub">' + esc(c[3]) + '</span></span></button>'; }).join('') + '</section>' +
      '<section>' + secTitle('Ustalenia z retrospektyw', 'history', sprint.retro.length, canW ? '<button class="pj-link" type="button" data-p38="retro-new">Dodaj</button>' : '') + sprint.retro.map(function (r) {
        return '<div class="p38-retro">' + PJ.avatar(r.owner, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(r.text) + '</span><span class="cell-sub">' + esc(r.from) + ' · ' + esc(D.person(r.owner).name) + '</span></span>' +
          (r.task ? '<button class="pj-link" type="button" data-entity="task:' + r.task + '">' + r.task + '</button>' : canW ? '<button class="btn btn-sm" type="button" data-p38-retro="' + r.id + '">' + icon('plus') + 'Zadanie</button>' : PJ.st('muted', 'bez zadania')) + '</div>';
      }).join('') + '</section></aside></div></div>';
  }
  function closeWindow() {
    var open = sprintTasks().filter(function (t) { return !isDone(t); }), next = P.nextSprint.name;
    var w = PJ.window({ title: 'Zamknij ' + sprint.name, icon: 'flag', size: 'md',
      body: '<p>Dowiezione: <b>' + (sprint.committed + sprint.added - sprint.burn.filter(function (v) { return v != null; }).pop()) + ' z ' + (sprint.committed + sprint.added) + ' pkt</b>. Wskaż, dokąd idą niedokończone zadania; ich historia i czas zostają.</p>' +
        '<table class="pj-matrix p38-close"><thead><tr><th>Zadanie</th><th>Krok</th><th class="is-num">Pkt</th><th>Przenieś do</th></tr></thead><tbody>' + open.map(function (t) {
          var far = ['do-zrobienia', 'wymagania', 'projekt-ui'].indexOf(t.step) >= 0;
          return '<tr><td><b>' + t.key + '</b> ' + esc(t.title.slice(0, 44)) + '</td><td>' + esc(PJ.stepLabel(t.proc, t.step)) + '</td><td class="is-num">' + (t.points || '-') + '</td><td><select class="select" data-p38-move="' + t.key + '"><option value="' + esc(next) + '"' + (far ? '' : ' selected') + '>' + esc(next) + '</option><option value="Backlog"' + (far ? ' selected' : '') + '>Backlog</option></select></td></tr>';
        }).join('') + '</tbody></table><div class="pj-form p38-close-form"><label for="p38-rev">Notatka do przeglądu</label><textarea class="textarea" id="p38-rev" rows="3" placeholder="Co pokazaliśmy, czego zabrakło do celu sprintu"></textarea></div>' +
        '<p class="pj-form-hint">Zadania nieruszone trafiają domyślnie do Backlogu, rozpoczęte do ' + esc(next) + '. Zamknięcie liczy prędkość sprintu i otwiera retrospektywę.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p38-go>' + icon('flag') + 'Zamknij sprint</button>' });
    w.el.querySelector('[data-p38-go]').addEventListener('click', function () {
      var moved = {}, was = {};
      w.el.querySelectorAll('[data-p38-move]').forEach(function (s) { var t = D.task(s.getAttribute('data-p38-move')); was[t.key] = t.sprint; t.sprint = s.value; moved[s.value] = (moved[s.value] || 0) + 1; });
      w.close(); st.closed = true; render();
      PJ.toast(sprint.name + ' zamknięty · ' + Object.keys(moved).map(function (k) { return moved[k] + ' do: ' + k; }).join(', '), { icon: 'flag', undo: function () { Object.keys(was).forEach(function (k) { D.task(k).sprint = was[k]; }); st.closed = false; render(); } });
    });
  }

  // =============================================================================
  // Risk register
  // =============================================================================
  var LEVEL = { high: ['bad', 'wysokie'], medium: ['warn', 'średnie'], low: ['info', 'niskie'] }, PI = ['', 'małe', 'średnie', 'duże'], STATES = ['otwarte', 'ograniczone', 'zmaterializowane', 'zamknięte'];
  function levelOf(prob, impact) { var s = prob * impact; return s >= 6 ? 'high' : s >= 3 ? 'medium' : 'low'; }
  function myRisks() { return D.risks.filter(function (r) { return r.project === P.id; }); }
  function riskRow(r) {
    return '<button class="pj-row p38-risk" type="button" data-p38-risk="' + r.id + '"><span class="cell-ico">' + PJ.avatar(r.owner, { size: 'sm' }) + '</span><span class="cell-2"><span class="cell-title">' + esc(r.title) + '</span><span class="cell-sub">' + esc(r.plan || '') + '</span></span>' +
      '<span class="pj-row-meta">' + PJ.st(LEVEL[r.level][0], LEVEL[r.level][1]) + '<span>przegląd ' + F.date(r.review) + '</span></span></button>';
  }
  function risksHtml() {
    var all = myRisks(), list = all.filter(function (r) { return st.riskFilter === 'wszystkie' || (st.riskFilter === 'otwarte' ? r.state !== 'zamknięte' : r.state === st.riskFilter); });
    var due = all.filter(function (r) { return r.state !== 'zamknięte' && r.review <= D.NOW.slice(0, 10); }).length;
    var cells = '';
    for (var p = 3; p >= 1; p--) for (var i = 1; i <= 3; i++) {
      var here = all.filter(function (r) { return r.prob === p && r.impact === i && r.state !== 'zamknięte'; });
      cells += '<div class="p38-mx-cell is-' + levelOf(p, i) + '" data-tip="Prawdopodobieństwo ' + PI[p] + ', wpływ ' + PI[i] + '">' + here.map(function (r) { return '<button type="button" data-p38-risk="' + r.id + '" data-tip="' + esc(r.title) + '">' + PJ.avatar(r.owner, { size: 'sm' }) + '</button>'; }).join('') + '</div>';
    }
    return '<div class="p38-page"><header class="p38-head"><div><h1>Rejestr ryzyk</h1><span class="pj-muted">' + all.length + ' w projekcie · wchodzi do raportu tygodniowego i do „Mojej pracy” PM-a · ryzyko może zgłosić każdy z poziomem zapisu</span></div>' +
      '<div class="p38-head-st">' + (due ? PJ.st('warn', due + ' do przeglądu dziś lub wcześniej') : PJ.st('ok', 'przeglądy w terminie')) + '</div></header>' +
      '<div class="p38-grid"><div class="p38-col"><div class="p38-chips">' + [['otwarte', 'Otwarte'], ['ograniczone', 'Ograniczone'], ['zmaterializowane', 'Zmaterializowane'], ['zamknięte', 'Zamknięte'], ['wszystkie', 'Wszystkie']].map(function (c) {
        return '<button class="pj-fchip' + (st.riskFilter === c[0] ? ' is-on' : '') + '" type="button" data-p38-rf="' + c[0] + '">' + c[1] + '</button>'; }).join('') + '</div>' +
      '<table class="pj-matrix p38-risks"><thead><tr><th>Ryzyko</th><th>Poziom</th><th>Właściciel</th><th>Plan działania</th><th>Przegląd</th><th>Stan</th></tr></thead><tbody>' + (list.map(function (r) {
        return '<tr data-p38-risk="' + r.id + '" tabindex="0"><td><b>' + esc(r.title) + '</b>' + (r.ref ? '<button class="pj-link p38-ref" type="button" data-entity="' + r.ref + '">' + icon('link') + 'powiązane</button>' : '') + '</td><td>' + PJ.st(LEVEL[r.level][0], LEVEL[r.level][1]) + '<span class="p38-pi">P ' + PI[r.prob] + ' · W ' + PI[r.impact] + '</span></td><td>' + PJ.who(r.owner, { short: true }) + '</td><td>' + esc(r.plan) + '</td>' +
          '<td' + (r.review <= D.NOW.slice(0, 10) && r.state !== 'zamknięte' ? ' class="is-due"' : '') + '>' + F.date(r.review) + '</td><td>' + PJ.st(r.state === 'otwarte' ? 'warn' : r.state === 'zmaterializowane' ? 'bad' : r.state === 'zamknięte' ? 'muted' : 'info', r.state) + '</td></tr>';
      }).join('') || '<tr><td colspan="6" class="pj-muted">Brak ryzyk w tym stanie.</td></tr>') + '</tbody></table></div>' +
      '<aside class="p38-col"><section class="pj-box"><div class="pj-box-title">' + icon('table') + 'Prawdopodobieństwo × wpływ</div><div class="p38-mx"><span class="p38-mx-y">prawdopodobieństwo</span><div class="p38-mx-grid">' + cells + '</div><span class="p38-mx-x">wpływ</span></div>' +
      '<div class="pj-muted">Poziom wynika z iloczynu: 6-9 wysokie, 3-4 średnie, 1-2 niskie. Klik w awatar otwiera ryzyko.</div></section></aside></div></div>';
  }
  function riskWindow(id, preset) {
    var r = id ? D.risks.filter(function (x) { return x.id === id; })[0] : { title: preset || '', prob: 2, impact: 2, owner: D.me, plan: '', review: '2026-12-10', state: 'otwarte', project: P.id };
    var mine = r.owner === D.me, may = canA || (canW && (!id || mine));
    function sel(idn, val, opts) { return '<select class="select" id="' + idn + '"' + (may ? '' : ' disabled') + '>' + opts.map(function (o) { return '<option value="' + o[0] + '"' + (String(o[0]) === String(val) ? ' selected' : '') + '>' + esc(o[1]) + '</option>'; }).join('') + '</select>'; }
    var w = PJ.window({ title: id ? 'Ryzyko' : 'Nowe ryzyko', icon: 'alert', size: 'sm',
      body: '<div class="pj-form"><label for="p38-rt">Ryzyko</label><textarea class="textarea" id="p38-rt" rows="2" autofocus' + (may ? '' : ' disabled') + ' placeholder="Co może pójść źle i z jakim skutkiem">' + esc(r.title) + '</textarea>' +
        '<label for="p38-rp">Prawdopodobieństwo</label>' + sel('p38-rp', r.prob, [[1, 'małe'], [2, 'średnie'], [3, 'duże']]) + '<label for="p38-ri">Wpływ</label>' + sel('p38-ri', r.impact, [[1, 'mały'], [2, 'średni'], [3, 'duży']]) +
        '<label for="p38-ro">Właściciel</label>' + sel('p38-ro', r.owner, (D.members[P.id] || []).map(function (m) { return [m[0], D.person(m[0]).name]; })) +
        '<label for="p38-rl">Plan działania</label><textarea class="textarea" id="p38-rl" rows="2"' + (may ? '' : ' disabled') + ' placeholder="Co robimy, żeby ryzyko zmalało, i plan B">' + esc(r.plan) + '</textarea>' +
        '<label for="p38-rr">Przegląd</label><input class="input" id="p38-rr" type="date" value="' + r.review + '"' + (may ? '' : ' disabled') + '>' + (id ? '<label for="p38-rs">Stan</label>' + sel('p38-rs', r.state, STATES.map(function (s) { return [s, s]; })) : '') + '</div>' +
        (may ? '' : '<p class="pj-form-hint">Ryzyko zmienia jego właściciel albo PM.</p>'),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>' + (may ? 'Anuluj' : 'Zamknij') + '</button>' + (may ? '<button class="btn btn-primary" type="button" data-p38-go>' + icon('check') + 'Zapisz</button>' : '') });
    if (!may) return;
    w.el.querySelector('[data-p38-go]').addEventListener('click', function () {
      var g = function (k) { return w.el.querySelector('#' + k); }, title = g('p38-rt').value.trim();
      if (!title) { g('p38-rt').focus(); return; }
      var snap = JSON.stringify(r), was = D.risks.slice();
      r.title = title; r.prob = +g('p38-rp').value; r.impact = +g('p38-ri').value; r.level = levelOf(r.prob, r.impact); r.owner = g('p38-ro').value; r.plan = g('p38-rl').value.trim(); r.review = g('p38-rr').value || r.review;
      if (g('p38-rs')) r.state = g('p38-rs').value;
      if (!id) { r.id = 'r-' + Date.now(); r.kind = 'risk'; r.since = D.NOW.slice(0, 10); D.risks.push(r); }
      w.close(); if (view !== 'ryzyka' && !id) view = 'ryzyka'; render();
      PJ.toast((id ? 'Zapisano ryzyko' : 'Dodano ryzyko') + ' · poziom ' + LEVEL[r.level][1], { undo: function () { if (id) { var o = JSON.parse(snap); for (var k in o) r[k] = o[k]; } else D.risks.splice(D.risks.indexOf(r), 1); render(); } });
    });
  }

  // =============================================================================
  // Render and events
  // =============================================================================
  // what each view is built from, with the screens that hold the source data
  function fromHtml() {
    var tasks = '<a class="pj-link" data-same-tab href="p05-zadania.html' + (P.id === 'nextapp' ? '' : '?projekt=' + P.id) + '">Zadania</a>', time = '<a class="pj-link" data-same-tab href="p24-czas.html">Czas</a>';
    var txt = { daily: 'Składa się z tego, co projekt już zapisuje: ruchy zadań między krokami procedury (aktywność w karcie zadania), merge requesty i pipeline\'y z <a class="pj-link" data-same-tab href="p22-repozytoria.html">Repozytoriów</a>, wyniki testów i terminy z ' + (P.id === 'wd' ? '<a class="pj-link" data-same-tab href="p07-roadmapa.html?projekt=wd">Harmonogramu</a>' : '<a class="pj-link" data-same-tab href="p07-roadmapa.html">Roadmapy</a>') + '. Ręcznie dopisujesz tylko notatkę i blokadę przy karcie osoby.',
      tydzien: 'Szkic raportu układa model lokalny z historii zadań w ' + tasks + ', czasu zalogowanego w ' + time + ' i terminów; PM go poprawia, zatwierdza i wysyła. Wysłane raporty trafiają do Dokumentacji projektu.',
      sprint: 'Spalanie i lista niedokończonych liczą się z punktów i kroków zadań sprintu (' + tasks + ', widok Sprinty i backlog). Cel sprintu i ustalenia z retrospektywy wpisuje PM.',
      ryzyka: 'Rejestr prowadzi PM; ryzyko może zgłosić każdy z prawem zapisu w tym module. Ocena (wysokie, średnie) i właściciel ryzyka są ustawiane przy ryzyku.' };
    return '<p class="p38-from">' + txt[view] + '</p>';
  }
  function render() {
    toolbar();
    if (lv === '-') { noAccess(); return; }
    body.innerHTML = '<div class="pj-body-scroll">' + fromHtml() + (view === 'daily' ? dailyHtml() : view === 'tydzien' ? weeklyHtml() : view === 'sprint' ? sprintHtml() : risksHtml()) + '</div>' + (st.run ? runHtml() : '');
    PJ.setHomeTab({ title: { daily: 'Daily', tydzien: 'Tydzień', sprint: 'Sprint', ryzyka: 'Ryzyka' }[view] });
    PJ.hydrate(body);
  }
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p38-view]'))) { if (st.run) stopRun(false); view = n.getAttribute('data-p38-view'); render(); return; }
    if ((n = t.closest('[data-p38-note]'))) { noteWindow(n.getAttribute('data-p38-note'), false); return; }
    if ((n = t.closest('[data-p38-block]'))) { noteWindow(n.getAttribute('data-p38-block'), true); return; }
    if ((n = t.closest('[data-p38-risk]')) && !t.closest('[data-entity]')) { riskWindow(n.getAttribute('data-p38-risk')); return; }
    if ((n = t.closest('[data-p38-rf]'))) { st.riskFilter = n.getAttribute('data-p38-rf'); render(); return; }
    if ((n = t.closest('[data-p38-copy]'))) { PJ.copy(weekly.draft.join('\n\n'), 'Raport skopiowany jako ' + n.getAttribute('data-p38-copy')); return; }
    if ((n = t.closest('[data-p38-old]'))) { PJ.toast('Raport tygodnia ' + n.getAttribute('data-p38-old') + ' leży w Dokumentacji projektu (typ: raport tygodniowy)', { tone: 'info', icon: 'file-text' }); return; }
    if ((n = t.closest('[data-p38-retro]'))) {
      var r = sprint.retro.filter(function (x) { return x.id === n.getAttribute('data-p38-retro'); })[0];
      var key = D.nextTaskKey(P.id), tp = (D.taskTypes.byProjectType[P.type] || ['task']).filter(function (k) { return k !== 'epic'; })[0], proc = PJ.procOfType(tp);
      D.addTask({ key: key, project: P.id, type: tp, title: r.text, proc: proc ? proc.id : null, step: proc ? proc.steps[0].id : null, who: r.owner, sprint: 'Backlog', createdBy: D.me, desc: 'Ustalenie z retrospektywy ' + r.from + '.' });
      r.task = key; render(); PJ.toast('Utworzono zadanie ' + key + ' z ustalenia retrospektywy · Backlog, właściciel: ' + D.person(r.owner).name, { action: { label: 'Otwórz zadanie', run: function () { location.href = 'p06-zadanie.html?zadanie=' + key; } }, undo: function () { D.removeTask(key); r.task = null; render(); } }); return;
    }
    n = t.closest('[data-p38]');
    var a = n && n.getAttribute('data-p38');
    if (a === 'run') startRun();
    else if (a === 'run-stop') stopRun(false);
    else if (a === 'run-next') { if (st.run.i < daily.people.length - 1) { st.run.i++; st.run.sec = 0; render(); } else stopRun(true); }
    else if (a === 'sum-ok') { st.summary = 'przyjete'; render(); PJ.toast('Streszczenie przyjęte · zespół widzi je na daily i w Chacie projektu', { undo: function () { st.summary = 'szkic'; render(); } }); }
    else if (a === 'sum-edit') textWindow('Streszczenie na dziś', daily.summary.join('\n'), function (v) { daily.summary = v.split('\n').map(function (s) { return s.trim(); }).filter(Boolean); st.summary = 'przyjete'; }, 'Każda linia to jeden punkt. Zapis przyjmuje streszczenie.');
    else if (a === 'approve') { var d = q('[data-p38="draft"]'); if (d) weekly.draft = Array.prototype.map.call(d.querySelectorAll('p'), function (p) { return p.textContent.trim(); }).filter(Boolean); st.report = 'zatwierdzony'; render(); PJ.toast('Raport tygodnia ' + weekly.week + ' zatwierdzony · możesz go wysłać', { action: { label: 'Wyślij', run: sendWindow }, undo: function () { st.report = 'szkic'; render(); } }); }
    else if (a === 'send') sendWindow();
    else if (a === 'close') closeWindow();
    else if (a === 'goal') textWindow('Cel sprintu', sprint.goal, function (v) { sprint.goal = v.trim() || sprint.goal; }, 'Jedno zdanie: po czym poznamy, że sprint się udał.');
    else if (a === 'risk-new') riskWindow(null);
    else if (a === 'retro-new') textWindow('Ustalenie z retrospektywy', '', function (v) { if (v.trim()) sprint.retro.unshift({ id: 'ra-' + Date.now(), text: v.trim(), owner: D.me, task: null, from: sprint.name }); }, 'Ustalenie bez zadania wraca na każdej retrospektywie, aż ktoś je zamknie.');
  });
  function textWindow(title, value, save, hint) {
    var w = PJ.window({ title: title, icon: 'edit', size: 'sm', body: '<textarea class="textarea p38-text" rows="6" autofocus>' + esc(value) + '</textarea><p class="pj-form-hint">' + esc(hint) + '</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p38-go>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p38-go]').addEventListener('click', function () { save(w.el.querySelector('textarea').value); w.close(); render(); PJ.toast('Zapisano: ' + title.toLowerCase()); });
  }
  body.addEventListener('keydown', function (e) { var n = e.target.closest && e.target.closest('tr[data-p38-risk]'); if (n && e.key === 'Enter') riskWindow(n.getAttribute('data-p38-risk')); });

  render();
  if (sc.scene === 'prowadzenie' && daily && canA) { startRun(); if (reduce) clearInterval(st.run.t); }
  if (sc.scene === 'zamkniecie' && hasSprint && canA) closeWindow();
  doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === sc.scene); });
})();
