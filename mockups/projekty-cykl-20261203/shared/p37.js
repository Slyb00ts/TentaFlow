// ===== File: p37.js - P37 Karta szansy: the full card of one deal of Sprzedaż =====
// One deal on a whole screen: the path of stages in the colours of the funnel, value and probability, the next step,
// offer versions, a timeline built from activities and the dates of the deal, client people, the deal team, the project
// and who sees the deal by the organisation structure. The card is where the deal is worked: entries of the timeline
// (note, call, meeting, e-mail, planned step), closing a step with its result and the step after it, editing the fields,
// adding client people and team members. The first tab of the entry box takes a free account of what happened, typed or
// dictated, and the assistant splits it into an entry, the next step and changes of the deal; nothing is saved before the
// person ticks and confirms it. "Podpowiedzi" above it are the rules of sales.js. Records are PJ_DATA (D.deals, D.offers, D.activities); every change is made on
// a working copy of the deal and confirmed by a toast with "Cofnij".
// Scenes pick a deal: oferta | lead | commit | wygrana | projekt | przegrana. Deep link: ?szansa=<deal id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document, SL = PJ.sales;
  var sc = PJ.scene();
  var bar = doc.querySelector('[data-p37="toolbar"]'), body = doc.querySelector('[data-p37="body"]');
  var SCENES = { oferta: 'sz-bms', lead: 'bank-soc', commit: 'pol-tentaflow', wygrana: 'pol-pilot', projekt: 'en-aneks2', przegrana: 'ciep-audyt' };
  var FUNNEL = SL.STAGES.slice(0, 5), TODAY = SL.TODAY, STUCK = 30;
  var TYPE_ICON = { ai: 'sparkles', email: 'mail', meeting: 'users', call: 'phone', note: 'note', task: 'check-square' };
  var TYPE_LABEL = { email: 'e-mail', meeting: 'spotkanie', call: 'telefon', note: 'notatka', task: 'zaplanowany krok' };
  var KINDS = [['ai', 'Opowiedz', 'Powiedz albo napisz własnymi słowami, co się działo i co dalej. Asystent rozpisze to na wpis, następny krok i zmiany w szansie.'], ['note', 'Notatka', 'Co się wydarzyło, co ustalono, czego potrzebuje klient'], ['call', 'Telefon', 'Z kim i o czym była rozmowa'], ['meeting', 'Spotkanie', 'Kto był i co ustalono'],
    ['email', 'E-mail', 'Czego dotyczyła wiadomość'], ['task', 'Zaplanuj krok', 'Co trzeba zrobić, np. Telefon: decyzja zarządu']];
  var STEP_TYPES = [['call', 'Telefon'], ['meeting', 'Spotkanie'], ['email', 'E-mail'], ['task', 'Inny krok']];
  var SOURCES = ['polecenie', 'zapytanie', 'targi', 'przetarg', 'odnowienie'];
  var src = D.deal(sc.param('szansa') || SCENES[sc.scene] || SCENES.oferta);
  // the working copy: edits on the card never reach the shared records of the mockup
  var d = src ? JSON.parse(JSON.stringify(src)) : null;
  var ov = {};   // stage, lostWhy, next (null = done), done (activity refs closed here) set on this screen
  var log = [];  // entries written on this screen: {at, type, title, note, who, by, plan}
  var comp = { type: 'ai', text: '', due: '2026-12-10', who: '', prop: null };
  var snoozed = {}, rec = null;   // hints put aside on this screen; the running dictation

  function money(n) { return F.int(n) + ' zł'; }
  function pct(n) { return String(n).replace('.', ',') + '%'; }
  function days(iso) { return Math.round((new Date(iso.slice(0, 10)) - new Date(TODAY)) / 864e5); }
  function inDays(n) { return n === 0 ? 'dziś' : n > 0 ? 'za ' + n + ' ' + PJ.plural(n, 'dzień', 'dni', 'dni') : -n + ' ' + PJ.plural(-n, 'dzień', 'dni', 'dni') + ' po terminie'; }
  function canFinance() { var me = PJ.me(); return !!me && (me.functions || []).some(function (f) { return D.financeFunctions.indexOf(f) >= 0; }); }
  function stage() { return ov.stage || d.stage; }
  function isOpen() { return stage() !== 'wygrana' && stage() !== 'przegrana'; }
  function prob() { return stage() === 'wygrana' ? 100 : stage() === 'przegrana' ? 0 : d.probability; }
  function next() { return 'next' in ov ? ov.next : d.next; }
  function lostWhy() { return ov.lostWhy || d.lostWhy || null; }
  // the stage a lost deal stopped at: the one it had before the loss
  function lostAt() { return ov.stage === 'przegrana' ? (d.stage === 'przegrana' ? d.lostAt : d.stage) : d.lostAt || 'lead'; }
  function offers() { return d.offers.map(function (id) { return D.offer(id); }); }
  function lastOffer() { var o = offers(); return o[o.length - 1] || null; }
  function pending() { var o = lastOffer(); return !!(o && o.approval && o.approval.state === 'czeka'); }
  function age() { return ov.stage ? 0 : SL.age(d); }
  function color() { return SL.stage(stage()).color; }
  function secTitle(label, ic, n, right) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n != null ? '<span class="n">' + n + '</span>' : '') + (right ? '<span class="pj-spacer"></span>' + right : '') + '</div>'; }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function projectAction() {
    if (d.project) return '<a class="btn btn-sm" href="p02-projekty.html?projekt=' + d.project + '">' + icon('folder') + '<span class="pj-btn-text">Projekt</span></a>';
    var why = stage() !== 'wygrana' ? 'Projekt z szansy powstaje po wygranej' + (pending() ? ' i akceptacji budżetu oferty ' + lastOffer().version : '') + '. Projekt niezależny od szansy założysz w Projektach.' : '';
    return why ? '<button class="btn btn-sm" type="button" aria-disabled="true" data-tip="' + esc(why) + '">' + icon('rocket') + '<span class="pj-btn-text">Utwórz projekt</span></button>'
      : '<a data-same-tab class="btn btn-sm btn-primary" href="p35-nowy-projekt.html?szansa=' + d.id + '">' + icon('rocket') + '<span class="pj-btn-text">Utwórz projekt</span></a>';
  }
  function toolbar() {
    bar.innerHTML = '<a data-same-tab class="btn btn-ghost btn-sm" href="p30-szanse.html" data-tip="Wróć do tablicy szans">' + icon('chevron-l') + '<span class="pj-btn-text">Szanse</span></a>' + SL.chip(stage()) +
      '<span class="pj-toolbar-meta">' + esc(D.company(d.company).short) + ' · ' + money(d.value) + '</span><span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-sm" type="button" data-menu="p37-stage" aria-haspopup="menu">' + icon('board') + '<span class="pj-btn-text">Zmień etap</span>' + icon('chevron-d') + '</button>' +
      '<button class="btn btn-sm" type="button" data-p37="offer-new">' + icon('file-text') + '<span class="pj-btn-text">Nowa oferta</span></button>' + projectAction() +
      '<button class="pj-icon-btn" type="button" data-menu="p37-more" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>';
  }

  // =============================================================================
  // Card
  // =============================================================================
  function pathHtml() {
    var st = stage(), lost = st === 'przegrana', at = lost ? SL.stageIdx(lostAt()) : SL.stageIdx(st);
    var steps = FUNNEL.map(function (s, i) {
      var cls = i < at ? 'is-done' : i === at ? (lost ? 'is-stopped' : 'is-now') : 'is-next';
      var sub = i < at || (i === at && st === 'wygrana') ? icon('check') + (i === at ? 'wygrana ' + F.date(d.close) : 'zaliczony')
        : i === at ? (lost ? 'tu się zatrzymała' : age() + ' ' + PJ.plural(age(), 'dzień', 'dni', 'dni') + ' w etapie') : '';
      return '<li class="p37-step ' + cls + '" style="--c:' + s.color + ';--i:' + i + '"><button type="button" data-p37-stage="' + s.id + '" data-tip="' + (i === at && !lost ? 'Obecny etap' : 'Przenieś do etapu ' + esc(s.label)) + '"><b>' + esc(s.label) + '</b><span>' + sub + '</span></button></li>';
    }).join('');
    if (lost) steps += '<li class="p37-step is-lost" style="--c:var(--s-przegrana);--i:5"><button type="button" data-p37-stage="przegrana"><b>Przegrana</b><span>' + esc(lostWhy() || 'bez powodu') + '</span></button></li>';
    return '<ol class="p37-path" aria-label="Etapy szansy">' + steps + '</ol>';
  }
  // a figure of an open deal is edited by a click on its tile
  function edit(field) { return isOpen() ? ' data-p37="edit" data-focus="' + field + '" role="button" tabindex="0" data-tip="Kliknij, żeby zmienić"' : ''; }
  function kpisHtml() {
    var p = prob(), c = days(d.close), a = age(), open = isOpen();
    return '<div class="pj-kpis p37-kpis">' +
      '<div class="pj-kpi"' + edit('p37-ev') + '><span class="pj-kpi-label">' + icon('wallet') + 'Wartość</span><span class="pj-kpi-value">' + F.int(d.value) + ' <small>zł' + (d.valueNote ? '/rok' : '') + '</small></span><span class="pj-kpi-sub">' + (lastOffer() ? 'z oferty ' + esc(lastOffer().version) : 'szacunek handlowca') + '</span></div>' +
      '<div class="pj-kpi p37-kpi-prob"' + edit('p37-ep') + '><span class="pj-kpi-label">' + icon('target') + 'Prawdopodobieństwo</span><span class="pj-kpi-value">' + p + '<small>%</small></span><span class="pj-kpi-sub">' + (open ? 'typowe dla etapu „' + esc(SL.stage(stage()).label) + '”' : stage() === 'wygrana' ? 'szansa wygrana' : 'szansa przegrana') + '</span><i class="p37-ring" style="--p:' + p + '"></i></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('gauge') + 'Wartość ważona</span><span class="pj-kpi-value">' + F.int(Math.round(d.value * p / 100)) + ' <small>zł</small></span><span class="pj-kpi-sub">' + (open ? 'wchodzi do prognozy' : stage() === 'wygrana' ? 'sprzedaż zrealizowana' : 'poza prognozą') + '</span></div>' +
      '<div class="pj-kpi' + (open && c < 0 ? ' is-bad' : '') + '"' + edit('p37-ec') + '><span class="pj-kpi-label">' + icon('calendar') + (open ? 'Planowane zamknięcie' : 'Zamknięta') + '</span><span class="pj-kpi-value">' + F.date(d.close) + '</span><span class="pj-kpi-sub">' + (open ? inDays(c) : stage() === 'wygrana' ? 'wygrana' : 'przegrana') + '</span></div>' +
      '<div class="pj-kpi' + (open && a > STUCK ? ' is-warn' : '') + '"><span class="pj-kpi-label">' + icon('hourglass') + 'W etapie</span><span class="pj-kpi-value">' + (open ? a + ' <small>' + PJ.plural(a, 'dzień', 'dni', 'dni') + '</small>' : '-') + '</span><span class="pj-kpi-sub">' + (!open ? 'szansa zamknięta' : a > STUCK ? 'stoi ponad ' + STUCK + ' dni' : 'od ' + F.date(d.since || TODAY)) + '</span></div></div>';
  }
  // The contract of a won deal lives in Umowy i SLA (Projekty); the deal only points at it, so the chain stays deal -> contract -> project.
  function contractLine() {
    var k = D.contracts.filter(function (c) { return c.commercial && c.commercial.deal === 'deal:' + d.id; })[0];
    return '<div class="pj-box-text">' + (k ? 'Umowa: <a class="pj-link" href="p14-umowy.html?umowa=' + k.id + '">' + esc(k.id) + '</a>.'
      : 'Umowa: brak. Zapisz ją w Umowach i SLA (część serwisowa wymaga planu SLA), potem utwórz projekt. <a class="pj-link" href="p14-umowy.html?scene=nowa&firma=' + String(d.company).replace(/^company:/, '') + '&szansa=' + d.id + '">Dodaj umowę</a>') + '</div>';
  }
  function statusHtml() {
    var st = stage(), n = next(), o = lastOffer();
    if (st === 'przegrana') return '<div class="pj-box is-bad"><div class="pj-box-title">' + icon('x-circle') + 'Przegrana na etapie „' + esc(SL.stage(lostAt()).label) + '”</div><div class="pj-box-text">Powód: ' + esc(lostWhy() || 'nie podano') + '. Szansa zostaje w historii firmy i w analizie lejka (rozbicie „Powód przegranej”).</div></div>';
    if (st === 'wygrana') {
      return d.project ? '<div class="pj-box p37-won"><div class="pj-box-title">' + icon('check-circle') + 'Wygrana ' + F.date(d.close) + ' · projekt w realizacji</div><div class="pj-box-text">Z tej szansy powstał projekt ' + esc(D.project(d.project).fullName) + '.</div></div>'
        : '<div class="pj-box p37-won"><div class="pj-box-title">' + icon('check-circle') + 'Wygrana ' + F.date(d.close) + ' · bez projektu</div><div class="pj-box-text">„Utwórz projekt” otworzy kreator wypełniony z szansy: klient, zespół i nazwa' + (o ? ', a oferta ' + esc(o.version) + ' zostanie zamrożona jako budżet bazowy' : '') + '. Projekt nie jest obowiązkowy.</div>' + contractLine() +
          '<div class="pj-box-acts"><a data-same-tab class="btn btn-sm btn-primary" href="p35-nowy-projekt.html?szansa=' + d.id + '">' + icon('rocket') + 'Utwórz projekt</a></div></div>';
    }
    var wait = pending() ? '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('hourglass') + 'Oferta ' + esc(o.version) + ' czeka na akceptację budżetu</div><div class="pj-box-text">Zatwierdza ' + esc(D.person(o.approval.approver).name) + ' (przełożony ze struktury), wniosek od ' + F.dt(o.approval.since) + '. Bez akceptacji szansa nie przejdzie do etapu Commit.</div>' +
      '<div class="pj-box-acts"><a data-same-tab class="btn btn-sm" href="p31-oferty.html?oferta=' + o.id + '">' + icon('file-text') + 'Otwórz kartę oferty</a></div></div>' : '';
    if (!n) return wait + '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('alert') + 'Brak następnego kroku</div><div class="pj-box-text">Szansa bez zaplanowanego ruchu wypada z widoku „Na dziś” i starzeje się w etapie.</div><div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button" data-p37="next-plan">' + icon('calendar') + 'Zaplanuj krok</button></div></div>';
    var act = n.ref && n.ref.indexOf('activity:') === 0 ? D.entity(n.ref) : null, late = days(n.due) < 0;
    return wait + '<div class="pj-box p37-next' + (late ? ' is-bad' : '') + '"><div class="pj-box-title">' + icon(TYPE_ICON[n.type || (act && act.type)] || 'check-square') + esc(n.what) + '</div>' +
      '<div class="pj-box-text">Następny krok · ' + F.date(n.due) + ' · <b>' + inDays(days(n.due)) + '</b> · ' + esc(D.person(d.owner).name) + '</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p37="next-done">' + icon('check') + 'Wykonany</button><button class="btn btn-sm" type="button" data-p37="next-edit">' + icon('edit') + 'Zmień</button><button class="btn btn-sm" type="button" data-p37="next-plan">' + icon('calendar') + 'Zaplanuj inny</button></div></div>';
  }
  // the deal as the rules of sales.js should see it: with the stage, the step and the entries of this screen
  function hintList() {
    var v = JSON.parse(JSON.stringify(d)), done = log.filter(function (e) { return !e.plan; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; })[0];
    v.stage = stage(); v.next = next(); if (ov.stage) v.since = TODAY;
    return SL.hints(v, { contact: done ? { at: done.at, title: done.title } : null }).filter(function (h) { return h.id !== 'no-step' && !snoozed[h.id]; });
  }
  var HINT_ACTS = {
    'step-late': [['next-done', 'check', 'Wykonany'], ['next-edit', 'calendar', 'Przesuń termin']],
    quiet: [['dictate', 'mic', 'Podyktuj, co się działo'], ['plan-call', 'phone', 'Zaplanuj telefon']],
    'offer-quiet': [['plan-call', 'phone', 'Zaplanuj telefon'], ['dictate', 'mic', 'Podyktuj odpowiedź klienta']],
    'close-past': [['edit-close', 'calendar', 'Zmień datę']], 'close-early': [['edit-close', 'calendar', 'Zmień datę']],
    'draft-old': [['offer-open', 'file-text', 'Otwórz ofertę']], stuck: [['dictate', 'mic', 'Podyktuj, co blokuje']]
  };
  function hintsHtml() {
    var list = hintList();
    if (!list.length) return '';
    return '<section class="p37-hints">' + secTitle('Podpowiedzi', 'sparkles', list.length, '<span class="pj-muted p37-hints-note">z reguł, na podstawie tego, co zapisane w szansie</span>') + list.map(function (h) {
      var acts = (HINT_ACTS[h.id] || []).map(function (a) { return '<button class="btn btn-sm" type="button" data-p37="' + a[0] + '">' + icon(a[1]) + a[2] + '</button>'; }).join('') +
        (h.id === 'no-decider' ? '<button class="btn btn-sm" type="button" data-menu="p37-person-add" aria-haspopup="menu">' + icon('user-plus') + 'Wskaż decydenta</button>' : '');
      return '<div class="p37-hint is-' + h.tone + '"><span class="p37-hint-ico">' + icon(h.icon) + '</span><span class="cell-2"><span class="cell-title">' + esc(h.title) + '</span><span class="cell-sub">' + esc(h.why) + '</span></span>' +
        '<span class="p37-hint-acts">' + acts + '<button class="pj-icon-btn is-sm" type="button" data-p37-snooze="' + h.id + '" aria-label="Odłóż podpowiedź" data-tip="Odłóż: wróci jutro">' + icon('clock') + '</button></span></div>';
    }).join('') + '</section>';
  }
  function offersHtml() {
    var list = offers(), fin = canFinance();
    var head = secTitle('Oferty', 'file-text', list.length, '<button class="pj-link" type="button" data-p37="offer-new">Nowa ' + (list.length ? 'wersja' : 'oferta') + '</button>');
    if (!list.length) return '<section>' + head + '<div class="pj-muted p37-note">Brak oferty. Oferta ma wersje z kalkulacją; etapy Commit i Wygrana wymagają oferty z zaakceptowanym budżetem.</div></section>';
    return '<section>' + head + '<div class="p37-list">' + list.slice().reverse().map(function (o, i) {
      var wait = o.approval && o.approval.state === 'czeka';
      return '<a data-same-tab class="pj-row p37-offer' + (i ? '' : ' is-latest') + '" href="p31-oferty.html?oferta=' + o.id + '"><span class="cell-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">Oferta ' + esc(o.version) + (i ? '' : ' · aktualna') + '</span>' +
        '<span class="cell-sub">' + F.date(o.date) + ' · ' + esc(D.person(o.author).name) + (o.changes ? ' · ' + esc(o.changes) : '') + '</span></span>' +
        '<span class="pj-row-meta"><b class="p37-money">' + money(o.revenue) + '</b>' + (fin ? '<span>marża ' + pct(o.margin) + '</span>' : '') + '</span>' +
        (wait ? PJ.st('warn', 'czeka na akceptację') : o.approval ? PJ.st('ok', 'budżet zaakceptowany') : PJ.st(o.state === 'wysłana' ? 'info' : 'muted', o.state)) + '</a>';
    }).join('') + '</div>' + (fin ? '' : '<div class="pj-muted p37-note">Marżę i koszty kalkulacji widzą funkcje z dostępem do finansów.</div>') + '</section>';
  }
  // the timeline joins activities of the deal with the dates the deal itself carries, so it is never an empty list
  function events() {
    var out = [], st = stage(), n = next();
    log.forEach(function (e, li) {
      var who = e.who ? D.entity(e.who) : null;
      out.push({ at: e.at, ic: TYPE_ICON[e.type] || 'note', title: e.title, note: e.note, sub: (e.plan ? 'zaplanowany krok' : TYPE_LABEL[e.type]) + (e.by ? ' · ' + D.person(e.by).name : '') + (who ? ' · z: ' + who.name : ''), plan: e.plan, c: 'var(--accent-2)', fresh: true, li: li });
    });
    D.activities.filter(function (a) { return a.ref === 'deal:' + d.id || a.deal === d.id || d.offers.some(function (o) { return a.ref === 'offer:' + o; }); }).forEach(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      out.push({ at: a.at, ic: TYPE_ICON[a.type] || 'activity', title: a.title, sub: (TYPE_LABEL[a.type] || a.type) + (who ? ' · ' + who.name : ''), ref: 'activity:' + a.id, plan: a.state === 'zaplanowana' && (ov.done || []).indexOf('activity:' + a.id) < 0 });
    });
    offers().forEach(function (o) {
      out.push({ at: o.date, ic: 'file-text', title: 'Oferta ' + o.version + ' zapisana · ' + money(o.revenue), sub: D.person(o.author).name, ref: 'offer:' + o.id, c: 'var(--s-oferta)' });
      if (o.approval) out.push({ at: o.approval.since, ic: 'workflow', title: 'Wniosek o akceptację budżetu oferty ' + o.version, sub: 'zatwierdza ' + D.person(o.approval.approver).name + ' · ' + o.approval.state, ref: 'offer:' + o.id, c: 'var(--s-commit)' });
    });
    if (d.since && st === d.stage && isOpen()) out.push({ at: d.since, ic: 'flag', title: 'Wejście w etap „' + SL.stage(st).label + '”', sub: d.source ? 'źródło: ' + d.source : '', c: SL.stage(st).color });
    if (n && isOpen() && !(n.ref && n.ref.indexOf('activity:') === 0)) out.push({ at: n.due, ic: TYPE_ICON[n.type] || 'check-square', title: n.what, sub: 'następny krok', plan: true });
    if (isOpen()) out.push({ at: d.close, ic: 'calendar', title: 'Planowane zamknięcie', sub: money(d.value) + ' · ' + prob() + '%', plan: true });
    else out.push({ at: d.close, ic: st === 'wygrana' ? 'check-circle' : 'x-circle', title: st === 'wygrana' ? 'Wygrana' : 'Przegrana: ' + (lostWhy() || 'bez powodu'), sub: money(d.value), c: SL.stage(st).color });
    return out.sort(function (a, b) { return a.at < b.at ? 1 : -1; });
  }
  // the entry box above the timeline: what happened goes in as a note, call, meeting or e-mail; "Zaplanuj krok" plans a step
  function composerHtml() {
    var ppl = d.people.map(function (x) { return D.entity(x[0]); }).filter(Boolean);
    return '<div class="p37-composer"><div class="p37-ctabs" role="tablist" aria-label="Rodzaj wpisu">' + KINDS.map(function (k) { return '<button type="button" role="tab" data-p37-kind="' + k[0] + '">' + icon(k[0] === 'task' ? 'calendar' : TYPE_ICON[k[0]]) + '<span>' + k[1] + '</span></button>'; }).join('') + '</div>' +
      '<textarea class="textarea" data-p37-text rows="2" aria-label="Treść wpisu">' + esc(comp.text) + '</textarea>' + proposalHtml() +
      '<div class="p37-cfoot"><label class="p37-cdue">Termin<input class="input" type="date" data-p37-due value="' + comp.due + '"></label>' +
      (ppl.length ? '<select class="select" data-p37-who aria-label="Osoba klienta"><option value="">bez osoby klienta</option>' + ppl.map(function (x) { return '<option value="person:' + x.id + '"' + (comp.who === 'person:' + x.id ? ' selected' : '') + '>' + esc(x.name) + '</option>'; }).join('') + '</select>' : '') +
      '<button class="btn btn-sm p37-mic" type="button" data-p37="mic" data-tip="W makiecie dyktowanie odgrywa przykładową wypowiedź; własny tekst możesz też wpisać albo wkleić">' + icon('mic') + '<span data-p37-micl>Dyktuj</span><i class="p37-wave"><i></i><i></i><i></i><i></i></i></button>' +
      '<span class="pj-muted p37-chint" data-p37-hintl></span><span class="pj-spacer"></span><button class="btn btn-sm btn-primary" type="button" data-p37="log-save">' + icon('check') + '<span data-p37-savel></span></button></div></div>';
  }
  function syncComposer() {
    var box = body.querySelector('.p37-composer'), k = KINDS.filter(function (x) { return x[0] === comp.type; })[0];
    box.setAttribute('data-type', comp.type);
    box.querySelectorAll('[data-p37-kind]').forEach(function (b) { b.setAttribute('aria-selected', String(b.getAttribute('data-p37-kind') === comp.type)); });
    box.querySelector('[data-p37-text]').placeholder = k[2];
    box.querySelector('[data-p37-savel]').textContent = comp.type === 'task' ? 'Zaplanuj' : comp.type === 'ai' ? (comp.prop ? 'Rozpisz ponownie' : 'Rozpisz') : 'Zapisz wpis';
    box.querySelector('[data-p37-hintl]').textContent = comp.type === 'ai' ? 'nic nie zapisze się bez Twojego potwierdzenia · Ctrl+Enter rozpisuje' : 'pierwsza linia to tytuł · Ctrl+Enter zapisuje';
    box.classList.toggle('has-prop', !!comp.prop && comp.type === 'ai');
  }
  function timelineHtml() {
    var ev = events();
    return '<section>' + secTitle('Oś czasu', 'history', ev.length) + composerHtml() + '<ol class="p37-tl">' + ev.map(function (e, i) {
      var inner = '<span class="p37-tl-dot">' + icon(e.ic) + '</span><span class="cell-2"><span class="cell-title">' + esc(e.title) + '</span><span class="cell-sub">' + (e.at.length > 10 ? F.dt(e.at) : F.date(e.at)) + (e.sub ? ' · ' + esc(e.sub) : '') + '</span>' + (e.note ? '<span class="p37-tl-note">' + esc(e.note) + '</span>' : '') + '</span>' + (e.plan ? PJ.st('info', 'plan') : '') +
        (e.li != null ? '<span class="p37-tl-acts"><button class="pj-icon-btn is-sm" type="button" data-p37-log-edit="' + e.li + '" aria-label="Edytuj wpis" data-tip="Edytuj wpis">' + icon('edit') + '</button><button class="pj-icon-btn is-sm" type="button" data-p37-log-del="' + e.li + '" aria-label="Usuń wpis" data-tip="Usuń wpis">' + icon('trash') + '</button></span>' : '');
      return '<li class="p37-tl-item' + (e.plan ? ' is-plan' : '') + (e.fresh ? ' is-fresh' : '') + '" style="--c:' + (e.c || 'var(--text-3)') + ';--i:' + Math.min(i, 12) + '">' + (e.ref ? '<button type="button" data-entity="' + e.ref + '">' + inner + '</button>' : '<div>' + inner + '</div>') + '</li>';
    }).join('') + '</ol></section>';
  }
  function detailsHtml() {
    var co = D.company(d.company), u = SL.homeUnit(d.owner), p = d.project ? D.project(d.project) : null;
    return '<section>' + secTitle('Szczegóły', 'info', null, '<button class="pj-link" type="button" data-p37="edit">Edytuj</button>') + '<dl class="pj-props">' +
      '<dt>Firma</dt><dd><button class="pj-link" type="button" data-entity="' + esc(d.company) + '" data-peek="' + esc(d.company) + '">' + esc(co.name) + '</button></dd>' +
      '<dt>Właściciel</dt><dd>' + PJ.who(d.owner) + '</dd>' + (u ? '<dt>Jednostka</dt><dd>' + esc(u.name) + '</dd>' : '') +
      (d.source ? '<dt>Źródło</dt><dd>' + esc(d.source) + '</dd>' : '') + (d.signal ? '<dt>Sygnał</dt><dd>' + esc(d.signal) + '</dd>' : '') +
      '<dt>Projekt</dt><dd>' + (p ? '<a class="pj-link" href="p02-projekty.html?projekt=' + p.id + '">' + esc(p.fullName) + '</a>' : '<span class="pj-muted">brak; powstanie po wygranej albo niezależnie</span>') + '</dd></dl></section>';
  }
  function peopleHtml() {
    var ppl = d.people || [];
    return '<section>' + secTitle('Osoby klienta', 'contact', ppl.length, '<button class="pj-link" type="button" data-menu="p37-person-add" aria-haspopup="menu">Dodaj</button>') + (ppl.map(function (x, i) { return '<div class="p37-prow">' + PJ.rowHtml(x[0], { why: x[1] }) + '<button class="pj-icon-btn is-sm" type="button" data-menu="p37-person" data-ref="' + i + '" aria-label="Rola i usunięcie" aria-haspopup="menu">' + icon('more') + '</button></div>'; }).join('') || '<div class="pj-muted p37-note">Brak osób klienta. Decydenta i osoby wpływu dodasz z Kontaktów firmy.</div>') + '</section>';
  }
  function teamHtml() {
    return '<section>' + secTitle('Zespół szansy', 'users', d.team.length, '<button class="pj-link" type="button" data-menu="p37-team-add" aria-haspopup="menu">Dodaj</button>') + d.team.map(function (t, i) {
      return '<div class="p37-person">' + PJ.avatar(t[0], { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(t[0]).name) + '</span><span class="cell-sub">' + (t[0] === d.owner ? 'właściciel szansy' : 'członek zespołu szansy') + '</span></span>' + PJ.st('info', t[1]) + '<button class="pj-icon-btn is-sm" type="button" data-menu="p37-member" data-ref="' + i + '" aria-label="Funkcja i usunięcie" aria-haspopup="menu">' + icon('more') + '</button></div>';
    }).join('') + '</section>';
  }
  // the same rule as every screen of Sprzedaż (sales.js): the owner, the heads of the units above them and the deal team
  function accessHtml() {
    var chain = SL.chain(d.owner), extra = d.team.filter(function (t) { return !chain.some(function (c) { return c.person === t[0]; }); });
    return '<section>' + secTitle('Kto widzi tę szansę', 'sitemap', chain.length + extra.length) + '<ol class="p37-chain">' + chain.map(function (c, i) {
      return '<li style="--i:' + i + '">' + PJ.avatar(c.person, { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(c.person).name) + '</span><span class="cell-sub">' + (c.unit ? 'kieruje: ' + esc(c.unit.name) : 'właściciel') + '</span></span></li>';
    }).join('') + '</ol>' + (extra.length ? '<div class="p37-extra">' + extra.map(function (t) { return PJ.avatar(t[0], { size: 'sm' }); }).join('') + '<span class="pj-muted">oraz zespół szansy spoza tej gałęzi struktury</span></div>' : '') +
      '<div class="pj-muted p37-note">Widoczność wynika ze struktury organizacyjnej: przełożony widzi szanse wszystkich pod sobą. Kwoty tej szansy wchodzą do lejka i prognozy każdej osoby z tej listy.</div></section>';
  }
  function render() {
    toolbar();
    var co = D.company(d.company);
    body.innerHTML = '<div class="p37-wrap" style="--c:' + color() + '"><header class="p37-hero"><span class="p37-ico">' + icon('trending-up') + '</span><div class="p37-hero-main"><span class="pj-page-kicker">Szansa · ' + esc(co.name) + (d.source ? ' · źródło: ' + esc(d.source) : '') + '</span><h1>' + esc(d.title) + '</h1></div>' +
      '<div class="p37-hero-owner">' + PJ.who(d.owner) + '</div></header>' + pathHtml() + kpisHtml() +
      '<div class="p37-grid"><div class="p37-col">' + hintsHtml() + statusHtml() + offersHtml() + timelineHtml() + '</div><aside class="p37-col">' + detailsHtml() + peopleHtml() + teamHtml() + accessHtml() + '</aside></div></div>';
    syncComposer();
    PJ.setHomeTab({ title: d.title });
    PJ.hydrate(body);
  }

  // =============================================================================
  // Actions
  // =============================================================================
  // the fields of the card that other screens of Sprzedaż and Projekty read are written to the deal itself
  function sync() {
    var closed = stage() === 'wygrana' || stage() === 'przegrana', f = { title: d.title, value: d.value, probability: stage() === 'wygrana' ? 100 : stage() === 'przegrana' ? 0 : d.probability, close: ov.stage && closed ? TODAY : d.close, source: d.source, next: next(), stage: stage(), lostWhy: lostWhy() };
    if (ov.stage) { f.since = TODAY; if (ov.stage === 'przegrana') f.lostAt = lostAt(); }
    d.close = f.close; d.probability = f.probability;
    D.patchDeal(d.id, f);
  }
  function change(fn, text, undone) {
    var snap = JSON.stringify({ d: d, ov: ov, log: log });
    fn();
    sync();
    render();
    PJ.toast(text, { undo: function () { var s = JSON.parse(snap); d = s.d; ov = s.ov; log = s.log; if (undone) undone(); sync(); render(); } });
  }
  function apply(patch, text) { change(function () { for (var k in patch) ov[k] = patch[k]; }, text); }
  // ----- "Opowiedz": a free account of what happened, split into records the person confirms -----
  function plain(s) { return s.toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/ł/g, 'l'); }
  function iso(dt) { return dt.getFullYear() + '-' + ('0' + (dt.getMonth() + 1)).slice(-2) + '-' + ('0' + dt.getDate()).slice(-2); }
  function plus(n) { var x = new Date(TODAY + 'T12:00'); x.setDate(x.getDate() + n); return iso(x); }
  var WEEKDAYS = [['niedziel', 0], ['poniedzial', 1], ['wtor', 2], ['srod', 3], ['czwart', 4], ['piat', 5], ['sobot', 6]];
  var MONTHS = ['styczn', 'lut', 'marc', 'kwie', 'maj', 'czerw', 'lip', 'sierp', 'wrzes', 'pazdz', 'listopad', 'grud'];
  // a date said in words: jutro, w piątek, za tydzień, do końca miesiąca, 18 grudnia, 18.12
  function when(s) {
    var p = plain(s), m, now = new Date(TODAY + 'T12:00'), i;
    if (/pojutrze/.test(p)) return plus(2);
    if (/jutro/.test(p)) return plus(1);
    if ((m = p.match(/za (\d+) dni/))) return plus(+m[1]);
    if (/za dwa tygodnie|za 2 tygodnie/.test(p)) return plus(14);
    if (/za tydzien/.test(p)) return plus(7);
    if (/przyszlym tygodniu|przyszly tydzien/.test(p)) return plus(((8 - now.getDay()) % 7) || 7);
    if (/konca tygodnia|koniec tygodnia/.test(p)) return plus((5 - now.getDay() + 7) % 7);
    if (/konca miesiaca|koniec miesiaca/.test(p)) return iso(new Date(now.getFullYear(), now.getMonth() + 1, 0, 12));
    if (/konca roku|koniec roku/.test(p)) return now.getFullYear() + '-12-31';
    for (i = 0; i < WEEKDAYS.length; i++) if (p.indexOf(WEEKDAYS[i][0]) >= 0) return plus(((WEEKDAYS[i][1] - now.getDay() + 7) % 7) || 7);
    function fit(day, month) { var y = now.getFullYear(), x = new Date(y, month, day, 12); if (iso(x) < TODAY) x = new Date(y + 1, month, day, 12); return iso(x); }
    if ((m = p.match(/(\d{1,2})\.(\d{1,2})(?!\d)/)) && +m[2] >= 1 && +m[2] <= 12) return fit(+m[1], +m[2] - 1);
    if ((m = p.match(/(\d{1,2}) ([a-z]+)/g))) for (i = 0; i < m.length; i++) { var q = m[i].split(' '), mi = MONTHS.map(function (x) { return q[1].indexOf(x) === 0; }).indexOf(true); if (mi >= 0) return fit(+q[0], mi); }
    if (/dzis|dzisiaj/.test(p)) return TODAY;
    return null;
  }
  function sentenceCase(s) { s = s.trim().replace(/[.!?]+$/, ''); return s.charAt(0).toUpperCase() + s.slice(1); }
  function understand(text) {
    var p = plain(text), parts = text.split(/(?<=[.!?])\s+|\n+/).map(function (s) { return s.trim(); }).filter(Boolean), out = [];
    var kind = /dzwon|rozmawial|telefon|oddzwoni/.test(p) ? 'call' : /spotka|bylem u|bylam u|demo|prezentacj|warsztat/.test(p) ? 'meeting' : /mail|napisal|odpisal/.test(p) ? 'email' : 'note';
    // a person is recognised by the stem of the surname, so "z Sikorą" finds Sikora
    var known = D.persons.filter(function (x) { return 'company:' + x.company === d.company; }), have = d.people.map(function (x) { return x[0]; });
    var said = known.filter(function (x) { var sur = plain(x.name.split(' ').pop()); return sur.length > 3 && p.indexOf(sur.slice(0, Math.max(4, sur.length - 2))) >= 0; });
    var who = said[0] || null;
    var stepAt = parts.map(function (s) { return /zadzwoni|oddzwoni|wysl|przesl|umowi|spotkamy|przygotuj|musze|trzeba|wroce|odezw|potwierdz|dosl/.test(plain(s)) && !/(l|la|lem|lam|li)$/.test(plain(s).split(/\s+/)[0]); }).indexOf(true);
    var riskAt = parts.map(function (s) { return /konkurenc|za drog|rabat|obiekcj|ryzyk|opozni|wstrzym|problem|waha|nizsz[a-z]* cen|tansz/.test(plain(s)); }).indexOf(true);
    var closeAt = parts.map(function (s, i) { return i !== stepAt && /decyzj|podpis|zamkni|rozstrzygn|zarzad/.test(plain(s)) && !!when(s); }).indexOf(true);
    var label = TYPE_LABEL[kind].charAt(0).toUpperCase() + TYPE_LABEL[kind].slice(1);
    out.push({ key: 'entry', icon: TYPE_ICON[kind], label: 'Wpis w osi czasu', kind: kind, title: who && kind !== 'note' ? label + ': ' + who.name : sentenceCase(parts[0] || text).slice(0, 90), note: text.trim(), who: who ? 'person:' + who.id : '' });
    if (stepAt >= 0) { var sp = plain(parts[stepAt]); out.push({ key: 'step', icon: 'calendar', label: 'Następny krok', what: sentenceCase(parts[stepAt]), due: when(parts[stepAt]) || plus(3), type: /zadzwoni|oddzwoni|telefon/.test(sp) ? 'call' : /spotka|umowi/.test(sp) ? 'meeting' : /wysl|przesl|mail|dosl/.test(sp) ? 'email' : 'task' }); }
    if (closeAt >= 0 && when(parts[closeAt]) !== d.close) out.push({ key: 'close', icon: 'flag', label: 'Planowane zamknięcie', close: when(parts[closeAt]), text: F.date(d.close) + ' → ' + F.date(when(parts[closeAt])) });
    var pm = p.match(/(\d{1,3}) ?(%|proc)/);
    if (pm && +pm[1] <= 100 && +pm[1] !== d.probability) out.push({ key: 'prob', icon: 'target', label: 'Prawdopodobieństwo', prob: +pm[1], text: d.probability + '% → ' + pm[1] + '%' });
    var vm = p.match(/(?:budzet|wartosc|kwot|zamowieni)[^.]*?(\d[\d ]*) ?(tys|k\b|mln)/);
    if (vm) { var val = +vm[1].replace(/ /g, '') * (vm[2] === 'mln' ? 1e6 : 1e3); if (val !== d.value) out.push(lastOffer() ? { key: 'offer', icon: 'file-text', label: 'Nowa wersja oferty', off: true, text: 'padła kwota ' + money(val) + '; wartość szansy zmienia kalkulacja oferty' } : { key: 'value', icon: 'wallet', label: 'Wartość', value: val, text: money(d.value) + ' → ' + money(val) }); }
    if (riskAt >= 0) out.push({ key: 'signal', icon: 'alert', label: 'Sygnał ryzyka', signal: sentenceCase(parts[riskAt]), text: sentenceCase(parts[riskAt]) });
    said.filter(function (x) { return have.indexOf('person:' + x.id) < 0; }).forEach(function (x) { out.push({ key: 'person', icon: 'user-plus', label: 'Osoba klienta', person: 'person:' + x.id, text: x.name + ' (' + x.role + ') · dodać do szansy jako influencer' }); });
    out.forEach(function (x) { x.on = !x.off; });
    return out;
  }
  function proposalHtml() {
    if (!comp.prop || comp.type !== 'ai') return '';
    return '<div class="p37-prop"><div class="p37-prop-head">' + icon('sparkles') + '<b>Asystent proponuje</b><span class="pj-muted">odznacz to, czego nie chcesz zapisać; pola możesz poprawić</span></div>' + comp.prop.map(function (x, i) {
      var val = x.key === 'entry' ? '<span class="p37-prop-kind">' + esc(TYPE_LABEL[x.kind]) + '</span><input class="input" data-p37-prop="' + i + '" data-f="title" value="' + esc(x.title) + '" aria-label="Tytuł wpisu">'
        : x.key === 'step' ? '<input class="input" data-p37-prop="' + i + '" data-f="what" value="' + esc(x.what) + '" aria-label="Następny krok"><input class="input p37-prop-date" type="date" data-p37-prop="' + i + '" data-f="due" value="' + x.due + '" aria-label="Termin kroku">'
        : '<span class="p37-prop-text">' + esc(x.text) + '</span>';
      return '<label class="p37-prop-row' + (x.on ? '' : ' is-off') + '" style="--i:' + i + '"><input type="checkbox" data-p37-propon="' + i + '"' + (x.on ? ' checked' : '') + '><span class="p37-prop-ico">' + icon(x.icon) + '</span><span class="p37-prop-label">' + esc(x.label) + '</span><span class="p37-prop-val">' + val + '</span></label>';
    }).join('') + '<div class="p37-prop-foot"><button class="btn btn-sm btn-ghost" type="button" data-p37="prop-drop">Odrzuć</button><span class="pj-spacer"></span><button class="btn btn-sm btn-primary" type="button" data-p37="prop-save">' + icon('check') + 'Zapisz zaznaczone</button></div></div>';
  }
  function analyse() {
    var text = comp.text.trim(), field = body.querySelector('[data-p37-text]');
    if (!text) { PJ.toast('Powiedz albo napisz, co się działo', { tone: 'warn', icon: 'mic' }); field.focus(); return; }
    comp.prop = understand(text);
    render();
  }
  function saveProposal() {
    var on = comp.prop.filter(function (x) { return x.on; }), text = comp.text;
    if (!on.length) { PJ.toast('Zaznacz chociaż jedną pozycję', { tone: 'warn', icon: 'check-square' }); return; }
    comp.prop = null; comp.text = '';
    change(function () {
      on.forEach(function (x) {
        if (x.key === 'entry') log.push({ at: D.NOW, type: x.kind, title: x.title.trim() || 'Wpis', note: x.note, who: x.who, by: D.me });
        else if (x.key === 'step') { var n = next(); if (n && !(n.ref && n.ref.indexOf('activity:') === 0)) log.push({ at: n.due, type: n.type || 'task', title: n.what, plan: true }); ov.next = { what: x.what.trim(), due: x.due, type: x.type }; }
        else if (x.key === 'close') d.close = x.close;
        else if (x.key === 'prob') d.probability = x.prob;
        else if (x.key === 'value') d.value = x.value;
        else if (x.key === 'signal') d.signal = x.signal;
        else if (x.key === 'person') d.people.push([x.person, 'influencer']);
      });
    }, 'Zapisano z opowiedzianego: ' + on.map(function (x) { return x.label.toLowerCase(); }).join(', '), function () { comp.text = text; });
    if (on.some(function (x) { return x.key === 'offer'; })) location.href = 'p31-oferty.html?nowa=' + d.id;
  }
  // the mockup has no microphone: "Dyktuj" plays an account that fits the deal, word by word, then splits it
  function sample() {
    var x = d.people[0] && D.entity(d.people[0][0]), o = lastOffer();
    return (x ? 'Przed chwilą telefon, dzwoni ' + x.name + '. ' : 'Byłem dziś na spotkaniu u klienta. ') + (o ? 'Oferta ' + o.version + ' jest u zarządu, decyzja ma zapaść do 18 grudnia. ' : 'Budżet potwierdzony, chcą ofertę jeszcze w tym roku. ') +
      'Konkurencja dała niższą cenę za wdrożenie, pytają o rabat. Zadzwonię w piątek potwierdzić termin spotkania z zarządem.';
  }
  function stopMic(run) {
    if (!rec) return;
    clearInterval(rec.t); rec = null;
    var b = body.querySelector('[data-p37="mic"]');
    if (b) { b.classList.remove('is-rec'); b.querySelector('[data-p37-micl]').textContent = 'Dyktuj'; }
    if (run && comp.text.trim()) analyse();
  }
  function dictate() {
    if (rec) { stopMic(true); return; }
    comp.type = 'ai'; comp.prop = null; render();
    var field = body.querySelector('[data-p37-text]'), b = body.querySelector('[data-p37="mic"]'), words = sample().split(' '), i = 0, base = comp.text ? comp.text.replace(/\s*$/, ' ') : '';
    field.scrollIntoView({ block: 'center', behavior: 'smooth' });
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) { comp.text = base + words.join(' '); analyse(); return; }
    b.classList.add('is-rec'); b.querySelector('[data-p37-micl]').textContent = 'Słucham... zakończ';
    rec = { t: setInterval(function () {
      comp.text = base + words.slice(0, ++i).join(' '); field.value = comp.text; field.scrollTop = field.scrollHeight;
      if (i >= words.length) stopMic(true);
    }, 85) };
  }
  function saveEntry() {
    if (comp.type === 'ai') { analyse(); return; }
    var text = comp.text.trim(), type = comp.type, who = comp.who, due = comp.due, field = body.querySelector('[data-p37-text]');
    if (!text) { PJ.toast(type === 'task' ? 'Wpisz, co trzeba zrobić' : 'Wpisz, co się wydarzyło', { tone: 'warn', icon: 'edit' }); field.focus(); return; }
    var lines = text.split('\n'), title = lines[0].trim().slice(0, 120), note = lines.slice(1).join('\n').trim();
    comp.text = '';
    change(function () {
      if (type !== 'task') { log.push({ at: D.NOW, type: type, title: title, note: note, who: who, by: D.me }); return; }
      // the earliest planned step is the next step of the deal; a later one waits in the timeline
      var n = next();
      if (n && due > n.due) { log.push({ at: due, type: 'task', title: title, note: note, plan: true }); return; }
      if (n && !(n.ref && n.ref.indexOf('activity:') === 0)) log.push({ at: n.due, type: n.type || 'task', title: n.what, plan: true });
      ov.next = { what: title, due: due, type: 'task' };
    }, type === 'task' ? 'Zaplanowano: ' + title + ' · ' + F.date(due) : 'Zapisano w osi szansy: ' + TYPE_LABEL[type] + ' · widać go też w karcie firmy', function () { comp.text = text; });
  }
  // one window for "plan a step" and "the step is done": closing a step asks for its result and for the step after it
  function stepWindow(done, edit, preset) {
    var n = next();
    var act = n && n.ref && n.ref.indexOf('activity:') === 0 ? D.entity(n.ref) : null, was = edit ? { what: n.what, type: n.type || (act && act.type) || 'task', due: n.due } : { what: preset || '', type: 'call', due: '2026-12-10' };
    var w = PJ.window({ title: done ? 'Krok wykonany' : edit ? 'Zmień następny krok' : 'Zaplanuj następny krok', icon: done ? 'check' : edit ? 'edit' : 'calendar', size: 'sm',
      body: (done ? '<p>„' + esc(n.what) + '” · termin ' + F.date(n.due) + '</p>' : n && !edit ? '<p>Nowy krok zastąpi obecny: „' + esc(n.what) + '” (' + F.date(n.due) + ').</p>' : '') + '<div class="pj-form">' +
        (done ? '<label for="p37-res">Co ustalono</label><textarea class="textarea" id="p37-res" rows="3" autofocus placeholder="Wynik trafi do osi czasu szansy"></textarea>' : '') +
        '<label for="p37-nw">' + (done ? 'Następny krok' : 'Co') + '</label><input class="input" id="p37-nw"' + (done ? '' : ' autofocus') + ' value="' + esc(was.what) + '" placeholder="np. Telefon: decyzja zarządu">' +
        '<label for="p37-nt">Rodzaj</label><select class="select" id="p37-nt">' + STEP_TYPES.map(function (t) { return '<option value="' + t[0] + '"' + (t[0] === was.type ? ' selected' : '') + '>' + t[1] + '</option>'; }).join('') + '</select>' +
        '<label for="p37-nd">Termin</label><input class="input" id="p37-nd" type="date" value="' + was.due.slice(0, 10) + '"></div>' +
        (done ? '<p class="pj-form-hint">Puste pole „Następny krok” zostawi szansę bez zaplanowanego ruchu.</p>' : ''),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p37-step>' + icon('check') + (done || edit ? 'Zapisz' : 'Zaplanuj') + '</button>' });
    w.el.querySelector('[data-p37-step]').addEventListener('click', function () {
      var what = w.el.querySelector('#p37-nw').value.trim(), res = done ? w.el.querySelector('#p37-res').value.trim() : '', step = what ? { what: what, due: w.el.querySelector('#p37-nd').value || '2026-12-10', type: w.el.querySelector('#p37-nt').value } : null;
      if (!done && !step) { w.el.querySelector('#p37-nw').focus(); return; }
      w.close();
      change(function () {
        if (done) {
          var act = n.ref && n.ref.indexOf('activity:') === 0 ? D.entity(n.ref) : null;
          log.push({ at: D.NOW, type: n.type || (act && act.type) || 'task', title: 'Wykonano: ' + n.what, note: res, by: D.me });
          if (act) ov.done = (ov.done || []).concat(n.ref);
        }
        ov.next = step;
      }, done ? 'Krok wykonany' + (step ? ' · następny: ' + step.what + ' (' + F.date(step.due) + ')' : '. Szansa została bez następnego kroku.') : (edit ? 'Zmieniono krok: ' : 'Zaplanowano: ') + step.what + ' · ' + F.date(step.due));
    });
  }
  function editWindow(focus) {
    var off = lastOffer();
    var w = PJ.window({ title: 'Edytuj szansę', icon: 'edit', size: 'sm',
      body: '<div class="pj-form"><label for="p37-et">Nazwa</label><input class="input" id="p37-et" value="' + esc(d.title) + '">' +
        '<label for="p37-ev">Wartość (zł)</label><input class="input" id="p37-ev" type="number" min="0" step="1000" value="' + d.value + '"' + (off ? ' disabled' : '') + '>' +
        '<label for="p37-ep">Prawdopodobieństwo (%)</label><input class="input" id="p37-ep" type="number" min="0" max="100" step="5" value="' + d.probability + '">' +
        '<label for="p37-ec">Planowane zamknięcie</label><input class="input" id="p37-ec" type="date" value="' + d.close + '">' +
        '<label for="p37-es">Źródło</label><select class="select" id="p37-es"><option value="">nie podano</option>' + SOURCES.map(function (s) { return '<option' + (s === d.source ? ' selected' : '') + '>' + s + '</option>'; }).join('') + '</select></div>' +
        (off ? '<p class="pj-form-hint">Wartość pochodzi z oferty ' + esc(off.version) + '; zmienia ją nowa wersja oferty.</p>' : ''),
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p37-edit-go>' + icon('check') + 'Zapisz</button>' });
    var q = function (id) { return w.el.querySelector('#' + id); }, f = focus && q(focus);
    if (f && !f.disabled) { f.focus(); if (f.select) f.select(); }
    w.el.querySelector('[data-p37-edit-go]').addEventListener('click', function () {
      var title = q('p37-et').value.trim() || d.title, value = Math.max(0, +q('p37-ev').value || 0), p = Math.max(0, Math.min(100, Math.round(+q('p37-ep').value || 0))), close = q('p37-ec').value || d.close, source = q('p37-es').value;
      w.close();
      change(function () { d.title = title; d.value = value; d.probability = p; d.close = close; d.source = source || null; }, 'Zapisano zmiany szansy · ważona ' + money(Math.round(value * p / 100)));
    });
  }
  var CLIENT_ROLES = ['decydent', 'influencer', 'zakupy', 'użytkownik'], TEAM_ROLES = ['Handlowiec', 'PM', 'Developer (presales)', 'Obserwator'];
  // an entry of the timeline written on the card stays editable: its kind, text, date of a planned step
  function entryWindow(i) {
    var e = log[i], ppl = d.people.map(function (x) { return D.entity(x[0]); }).filter(Boolean);
    var w = PJ.window({ title: e.plan ? 'Edytuj zaplanowany krok' : 'Edytuj wpis', icon: 'edit', size: 'sm',
      body: '<div class="pj-form">' + (e.plan ? '<label for="p37-xd">Termin</label><input class="input" id="p37-xd" type="date" value="' + e.at.slice(0, 10) + '">'
          : '<label for="p37-xk">Rodzaj</label><select class="select" id="p37-xk">' + KINDS.filter(function (k) { return k[0] !== 'task'; }).map(function (k) { return '<option value="' + k[0] + '"' + (k[0] === e.type ? ' selected' : '') + '>' + k[1] + '</option>'; }).join('') + '</select>') +
        '<label for="p37-xt">Tytuł</label><input class="input" id="p37-xt" value="' + esc(e.title) + '" autofocus><label for="p37-xn">Treść</label><textarea class="textarea" id="p37-xn" rows="4">' + esc(e.note || '') + '</textarea>' +
        (ppl.length && !e.plan ? '<label for="p37-xw">Osoba klienta</label><select class="select" id="p37-xw"><option value="">bez osoby klienta</option>' + ppl.map(function (x) { return '<option value="person:' + x.id + '"' + (e.who === 'person:' + x.id ? ' selected' : '') + '>' + esc(x.name) + '</option>'; }).join('') + '</select>' : '') + '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p37-entry>' + icon('check') + 'Zapisz</button>' });
    w.el.querySelector('[data-p37-entry]').addEventListener('click', function () {
      var q = function (id) { return w.el.querySelector('#' + id); }, title = q('p37-xt').value.trim() || e.title, note = q('p37-xn').value.trim(), kind = q('p37-xk'), due = q('p37-xd'), who = q('p37-xw');
      w.close();
      change(function () { var x = log[i]; x.title = title; x.note = note; if (kind) x.type = kind.value; if (due && due.value) x.at = due.value; if (who) x.who = who.value; }, 'Zapisano zmiany wpisu');
    });
  }
  PJ.registerMenu('p37-person', function (anchor, ref) {
    var x = d.people[+ref], name = D.entity(x[0]).name;
    return [{ header: 'Rola w szansie' }].concat(CLIENT_ROLES.map(function (r) { return { label: r, checked: r === x[1], run: function () { change(function () { d.people[+ref][1] = r; }, name + ': rola ' + r); } }; }))
      .concat([{ sep: true }, { label: 'Usuń z szansy', icon: 'trash', danger: true, run: function () { change(function () { d.people.splice(+ref, 1); if (comp.who === x[0]) comp.who = ''; }, 'Usunięto osobę klienta z szansy: ' + name); } }]);
  });
  PJ.registerMenu('p37-member', function (anchor, ref) {
    var t = d.team[+ref], name = D.person(t[0]).name;
    return [{ header: 'Funkcja w zespole szansy' }].concat(TEAM_ROLES.map(function (r) { return { label: r, checked: r === t[1], run: function () { change(function () { d.team[+ref][1] = r; }, name + ': funkcja ' + r); } }; }))
      .concat([{ sep: true }, { label: 'Usuń z zespołu', icon: 'trash', danger: true, disabled: t[0] === d.owner ? 'Właściciel szansy zostaje w zespole' : undefined, run: function () { change(function () { d.team.splice(+ref, 1); }, 'Usunięto z zespołu szansy: ' + name); } }]);
  });
  PJ.registerMenu('p37-person-add', function () {
    var have = d.people.map(function (x) { return x[0]; }), list = D.persons.filter(function (p) { return 'company:' + p.company === d.company && have.indexOf('person:' + p.id) < 0; });
    return [{ header: 'Osoby z Kontaktów firmy' }].concat(list.length ? list.map(function (p) {
      return { label: p.name, icon: 'user', items: CLIENT_ROLES.map(function (r) { return { label: r, run: function () { change(function () { d.people.push(['person:' + p.id, r]); }, 'Dodano osobę klienta: ' + p.name + ' · ' + r); } }; }) };
    }) : [{ note: 'W Kontaktach tej firmy nie ma więcej osób.' }]).concat([{ sep: true }, { label: 'Nowa osoba w Kontaktach', icon: 'user-plus', run: function () { PJ.toast('Nowa osoba powstaje w Kontaktach firmy i wraca tutaj z rolą w szansie', { tone: 'info', icon: 'contact' }); } }]);
  });
  PJ.registerMenu('p37-team-add', function () {
    var have = d.team.map(function (t) { return t[0]; });
    return [{ header: 'Członek zespołu widzi szansę i jej kwoty' }].concat(D.people.filter(function (p) { return have.indexOf(p.id) < 0; }).map(function (p) {
      return { label: p.name, icon: 'user', items: TEAM_ROLES.map(function (r) { return { label: r, run: function () { change(function () { d.team.push([p.id, r]); }, 'Dodano do zespołu szansy: ' + p.name + ' · ' + r); } }; }) };
    }));
  });
  function moveStage(to) {
    var o = lastOffer(), label = SL.stage(to).label;
    if (to === stage()) return;
    if ((to === 'commit' || to === 'wygrana') && !o) { PJ.toast('Etap „' + label + '” wymaga oferty z kalkulacją', { tone: 'warn', icon: 'lock' }); return; }
    if ((to === 'commit' || to === 'wygrana') && pending()) { PJ.toast('Etap „' + label + '” wymaga zaakceptowanego budżetu oferty ' + o.version + ' (zatwierdza: ' + D.person(o.approval.approver).name + ')', { tone: 'warn', icon: 'lock' }); return; }
    if (to === 'przegrana') { lostWindow(); return; }
    apply({ stage: to, lostWhy: null }, 'Etap: ' + SL.stage(stage()).label + ' → ' + label + ' · ' + d.title);
  }
  function lostWindow() {
    var w = PJ.window({ title: 'Oznacz szansę jako przegraną', icon: 'x-circle', size: 'sm',
      body: '<p>„' + esc(d.title) + '” zostanie przegrana na etapie „' + esc(SL.stage(stage()).label) + '”. Powód trafia do analizy lejka; szansa zostaje w historii firmy.</p><div class="pj-form"><label for="p37-why">Powód</label><select class="select" id="p37-why"><option>cena</option><option>wybór konkurencji</option><option>brak budżetu po stronie klienta</option><option>projekt wstrzymany przez klienta</option><option>inny</option></select></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-p37-lost>' + icon('x-circle') + 'Oznacz jako przegraną</button>' });
    w.el.querySelector('[data-p37-lost]').addEventListener('click', function () {
      var why = w.el.querySelector('#p37-why').value;
      w.close();
      apply({ stage: 'przegrana', lostWhy: why }, 'Przegrana: ' + d.title + ' · powód: ' + why);
    });
  }
  PJ.registerMenu('p37-stage', function () {
    return SL.STAGES.map(function (s) { return { label: s.label, labelHtml: SL.chip(s.id), checked: s.id === stage(), run: function () { moveStage(s.id); } }; });
  });
  PJ.registerMenu('p37-more', function () {
    return [
      { label: 'Edytuj szansę', icon: 'edit', run: function () { editWindow(); } },
      { label: 'Pokaż na tablicy szans', icon: 'board', href: 'p30-szanse.html?szansa=' + d.id },
      { label: 'Karta firmy', icon: 'building', href: 'p34-firma.html?firma=' + D.company(d.company).id },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(new URL('p37-szansa.html?szansa=' + d.id, location.href).href, 'Link do szansy skopiowany'); } },
      { sep: true },
      { label: 'Oznacz jako przegraną', icon: 'x-circle', danger: true, disabled: stage() === 'przegrana' ? 'Szansa jest już przegrana' : undefined, run: lostWindow }
    ];
  });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p37-stage]'))) { moveStage(n.getAttribute('data-p37-stage')); return; }
    n = t.closest('[data-p37]');
    var a = n && n.getAttribute('data-p37');
    var kind = t.closest('[data-p37-kind]');
    if (kind) { stopMic(false); comp.type = kind.getAttribute('data-p37-kind'); if (comp.prop) { render(); body.querySelector('[data-p37-text]').focus(); return; } syncComposer(); body.querySelector('[data-p37-text]').focus(); return; }
    var le = t.closest('[data-p37-log-edit]'), ld = t.closest('[data-p37-log-del]');
    if (le) { entryWindow(+le.getAttribute('data-p37-log-edit')); return; }
    if (ld) { var gone = log[+ld.getAttribute('data-p37-log-del')]; change(function () { log.splice(log.indexOf(gone), 1); }, 'Usunięto wpis: ' + gone.title); return; }
    var sn = t.closest('[data-p37-snooze]');
    if (sn) { snoozed[sn.getAttribute('data-p37-snooze')] = true; render(); PJ.toast('Podpowiedź odłożona do jutra', { undo: function () { delete snoozed[sn.getAttribute('data-p37-snooze')]; render(); } }); return; }
    if (a === 'mic' || a === 'dictate') dictate();
    else if (a === 'prop-save') saveProposal();
    else if (a === 'prop-drop') { comp.prop = null; render(); body.querySelector('[data-p37-text]').focus(); }
    else if (a === 'plan-call') { var dec = d.people[0] && D.entity(d.people[0][0]); stepWindow(false, false, 'Telefon: ' + (dec ? dec.name : D.company(d.company).short)); }
    else if (a === 'edit-close') editWindow('p37-ec');
    else if (a === 'offer-open') location.href = 'p31-oferty.html?oferta=' + lastOffer().id;
    else if (a === 'next-done') stepWindow(true);
    else if (a === 'next-edit') stepWindow(false, true);
    else if (a === 'next-plan') stepWindow(false);
    else if (a === 'log-save') saveEntry();
    else if (a === 'edit') editWindow(n.getAttribute('data-focus'));
    else if (a === 'offer-new') location.href = 'p31-oferty.html?nowa=' + d.id;
  });

  body.addEventListener('input', function (e) {
    var pi = e.target.getAttribute('data-p37-prop'), po = e.target.getAttribute('data-p37-propon');
    if (pi != null) { comp.prop[+pi][e.target.getAttribute('data-f')] = e.target.value; return; }
    if (po != null) { comp.prop[+po].on = e.target.checked; e.target.closest('.p37-prop-row').classList.toggle('is-off', !e.target.checked); return; }
    if (e.target.matches('[data-p37-text]')) comp.text = e.target.value;
    else if (e.target.matches('[data-p37-due]')) comp.due = e.target.value || comp.due;
    else if (e.target.matches('[data-p37-who]')) comp.who = e.target.value;
  });
  body.addEventListener('keydown', function (e) {
    if (e.target.matches('[data-p37-text]') && e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); saveEntry(); }
    else if (e.target.matches('[data-p37="edit"]') && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); editWindow(e.target.getAttribute('data-focus')); }
  });

  if (!d || !SL.visible(d)) {
    bar.innerHTML = '<a data-same-tab class="btn btn-ghost btn-sm" href="p30-szanse.html">' + icon('chevron-l') + 'Szanse</a>';
    body.innerHTML = '<div class="pj-empty">' + icon('lock') + '<b>Szansa niedostępna</b><span>Ta szansa nie istnieje albo nie leży w Twojej gałęzi struktury organizacyjnej i nie jesteś w jej zespole.</span></div>';
    return;
  }
  render();
  if (sc.param('dyktuj')) dictate();
  doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', !sc.param('szansa') && a.getAttribute('data-scene-set') === sc.scene); });
})();
