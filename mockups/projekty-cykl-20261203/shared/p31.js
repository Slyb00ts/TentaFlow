// ===== File: p31.js - P31 Oferty: offer versions of the project's deals from Sprzedaż, calculation with margin, v1/v2 comparison, PDF from a template, budget approval as a procedure, sending as an activity =====
// Offers are PJ_DATA (D.offers, calculation lines [what, qty, unit, unit cost, unit price]); this module shows them and never copies them.
// Margin and costs are visible only to functions with access to finances (PM, Handlowiec, Dyrektor Działu Realizacji; założenia 22.5).
// Budget approval is the BPMN procedure "Akceptacja budżetu": the approver comes from the chain of the organisation structure and decides in
// the application (no token link). The procedure is not in PJ_DATA.procedures yet (asked of the coordinator); it is defined here and served to
// the shared diagram viewer through D.proc. Scenes: domyslna | porownanie | pdf | akceptacja (MK decides) | wysylka (after approval, KW sends)
// | bez-finansow (PZ, Developer: no margin). Deep links: ?projekt=<id>, ?oferta=<offer id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();

  var pid = PJ.project().id;
  if (['porownanie', 'pdf', 'akceptacja', 'wysylka', 'bez-finansow'].indexOf(sc.scene) >= 0) pid = 'sb';
  PJ.setProject(pid);
  if (sc.scene === 'akceptacja') PJ.setMe('mk');
  else if (sc.scene === 'wysylka') PJ.setMe('kw');
  else if (sc.scene === 'bez-finansow') PJ.setMe('pz');

  var bar = doc.querySelector('[data-p31="toolbar"]'), body = doc.querySelector('[data-p31="body"]');

  // the procedure "Akceptacja budżetu" is PJ_DATA.procedures (drawing procesy/akceptacja-budzetu.svg)
  var PROC = D.proc('akceptacja-budzetu');

  // =============================================================================
  // Model
  // =============================================================================
  var FIN = D.financeFunctions;
  var decisions = {};   // offer id -> {state: 'zaakceptowana' | 'odrzucona', by, at, note}
  var sent = [];        // activities written by sending from this screen
  var actState = {};    // activity id -> state changed here (the planned step "send the offer" becomes done)
  var TYPE_ICON = { email: 'mail', meeting: 'users', call: 'phone', note: 'note', task: 'check-square' };
  var TYPE_LABEL = { email: 'e-mail', meeting: 'spotkanie', call: 'telefon', note: 'notatka', task: 'zaplanowany krok' };
  var VIEWS = [['kalkulacja', 'Kalkulacja', 'table'], ['porownanie', 'Porównanie', 'diff'], ['pdf', 'PDF', 'file-pdf']];
  var view = sc.scene === 'porownanie' ? 'porownanie' : sc.scene === 'pdf' ? 'pdf' : 'kalkulacja';
  var selId = null;

  function money(n) { return F.int(n) + ' zł'; }
  function pct(n) { return (Math.round(n * 10) / 10).toString().replace('.', ',') + '%'; }
  function toast(t, o) { return PJ.toast(t, o); }
  function project() { return PJ.project(); }
  function me() { return PJ.me(); }
  function canFinance() { var m = me(); return !!m && (m.functions || []).some(function (f) { return FIN.indexOf(f) >= 0; }); }
  function myFunction() { var m = me(); return m ? (m.functions || [m.fn])[0] : ''; }
  function dealsWithOffers() { return D.dealsOf(project().id, true).filter(function (d) { return d.offers && d.offers.length; }); }
  function offersOf(d) { return d.offers.map(function (id) { return D.offer(id); }); }
  function sel() { return selId ? D.offer(selId) : null; }
  function dealOf(o) { return D.deal(o.deal); }
  function isLatest(o) { var d = dealOf(o); return d.offers[d.offers.length - 1] === o.id; }
  // state of an offer with the decisions taken here
  function stateOf(o) {
    var dc = decisions[o.id];
    if (dc) return dc.state;
    if (o.approval && o.approval.state === 'czeka') return 'czeka';
    return o.state;
  }
  function approver(o) { return o.approval ? D.person(o.approval.approver) : null; }
  function stepOf(o) {
    var s = stateOf(o);
    if (s === 'czeka') return 'akceptacja';
    if (s === 'odrzucona') return 'kalkulacja';
    if (s === 'zaakceptowana') return sent.some(function (a) { return a.ref === 'offer:' + o.id; }) ? 'decyzja' : 'wysylka';
    return 'decyzja';
  }
  function stateChip(o) {
    var s = stateOf(o);
    if (s === 'czeka') return PJ.st('warn', 'czeka na akceptację budżetu');
    if (s === 'zaakceptowana') return PJ.st('ok', 'budżet zaakceptowany');
    if (s === 'odrzucona') return PJ.st('bad', 'budżet odrzucony');
    return PJ.st('muted', s);
  }
  function lineCost(l) { return l.qty * l.cost; }
  function lineRev(l) { return l.qty * l.price; }
  function lineMargin(l) { var r = lineRev(l); return r ? (r - lineCost(l)) / r * 100 : 0; }
  function activitiesOf(o) {
    var d = dealOf(o);
    return D.activities.filter(function (a) { return a.project === d.project && a.company === d.company; }).concat(sent.filter(function (a) { return a.project === d.project; }))
      .map(function (a) { if (!actState[a.id]) return a; var c = {}; for (var k in a) c[k] = a[k]; c.state = actState[a.id]; return c; })
      .sort(function (a, b) { return a.at < b.at ? 1 : -1; });
  }
  function remindAt(o) { return D.time.addWork(o.approval.since, 480, 'pl-8-16'); }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function sendState(o) {
    if (!o) return 'Brak oferty';
    if (!isLatest(o)) return 'Wersja ' + o.version + ' jest zastąpiona przez nowszą';
    var s = stateOf(o);
    if (s === 'czeka') return 'Wysyłka po akceptacji budżetu (zatwierdza: ' + approver(o).name + ')';
    if (s === 'odrzucona') return 'Budżet odrzucony: popraw kalkulację w Sprzedaży';
    if (sent.some(function (a) { return a.ref === 'offer:' + o.id; })) return 'Oferta ' + o.version + ' została już wysłana';
    return '';
  }
  function toolbar() {
    var p = project(), o = sel();
    if (p.modules.indexOf('oferty') < 0) { bar.innerHTML = '<span class="pj-toolbar-title">Oferty</span><span class="pj-toolbar-meta">moduł wyłączony w projekcie ' + esc(p.name) + '</span>'; return; }
    if (!o) { bar.innerHTML = '<span class="pj-toolbar-title">Oferty</span><span class="pj-toolbar-spacer"></span>'; return; }
    var d = dealOf(o), mine = me() && o.approval && o.approval.approver === me().id && stateOf(o) === 'czeka';
    var primary = mine ? '<button class="btn btn-primary" type="button" data-p31-approve="' + o.id + '">' + icon('check') + '<span class="pj-btn-text">Zatwierdź budżet</span></button>'
      : (function () { var why = sendState(o); return '<button class="btn btn-primary" type="button" data-p31-send="' + o.id + '"' + (why ? ' aria-disabled="true" data-tip="' + esc(why) + '"' : '') + '>' + icon('send') + '<span class="pj-btn-text">Wyślij klientowi</span></button>'; })();
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok">' + VIEWS.map(function (v) { return '<button type="button" data-p31-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p31-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      '<button class="pj-fchip is-on p31-deal-chip" type="button" data-menu="p31-deal" aria-haspopup="menu">' + icon('trending-up') + 'Szansa: <b>' + esc(d.title) + '</b>' + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-p31-sales="' + o.id + '" data-tip="Kalkulację edytuje Sprzedaż">' + icon('external') + '<span class="pj-btn-text">Edytuj w Sprzedaży</span></button>' + primary;
  }

  // =============================================================================
  // Body: versions and activities on the left, the chosen view on the right
  // =============================================================================
  function render() {
    var p = project();
    toolbar();
    if (p.modules.indexOf('oferty') < 0) {
      body.innerHTML = '<div class="pj-empty">' + icon('file-text') + '<b>Moduł Oferty jest wyłączony</b><span>Projekt ' + esc(p.fullName) + ' nie pokazuje ofert Sprzedaży. ' + (p.modules.indexOf('szanse') >= 0 ? 'Szanse projektu są w module Szanse.' : '') + '</span>' +
        '<div class="pj-actions">' + (p.modules.indexOf('szanse') >= 0 ? '<a class="btn btn-sm" href="p30-szanse.html?projekt=' + p.id + '">' + icon('trending-up') + 'Szanse</a>' : '') + '<a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
      return;
    }
    var o = sel();
    if (!o) {
      body.innerHTML = '<div class="pj-empty">' + icon('file-text') + '<b>Brak ofert w projekcie ' + esc(p.fullName) + '</b><span>Oferta z kalkulacją powstaje w Sprzedaży przy szansie projektu.</span><div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-p31-sales="">' + icon('plus') + 'Nowa oferta w Sprzedaży</button></div></div>';
      return;
    }
    body.innerHTML = '<div class="p31-layout"><aside class="p31-side" aria-label="Wersje oferty">' + sideHtml(o) + '</aside><div class="p31-main" data-p31="main">' + mainHtml(o) + '</div></div>';
    PJ.hydrate(body);
    markScene();
  }
  function sideHtml(o) {
    var d = dealOf(o), fin = canFinance(), acts = activitiesOf(o);
    var out = '<div class="p31-sec"><div class="pj-sec-title">' + icon('trending-up') + 'Szansa</div><a class="p31-deal" href="p30-szanse.html?projekt=' + d.project + '&szansa=' + d.id + '"><b>' + esc(d.title) + '</b><span>' + esc(D.company(d.company).name) + ' · etap ' + esc(d.stage) + ' · ' + money(d.value) + '</span></a></div>';
    out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('layers') + 'Wersje<span class="n">' + d.offers.length + '</span></div>' + offersOf(d).slice().reverse().map(function (x) {
      return '<div class="p31-ver' + (x.id === o.id ? ' is-active' : '') + '" role="button" tabindex="0" data-p31-ver="' + x.id + '"><div class="p31-ver-top"><b>' + esc(x.version) + '</b><span>' + F.date(x.date) + ' · ' + esc(D.person(x.author).initials) + '</span><span class="pj-spacer"></span><button class="pj-icon-btn is-sm" type="button" data-menu="p31-ver" data-ref="' + x.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div>' +
        '<div class="p31-ver-val">' + money(x.revenue) + (fin ? '<span class="pj-muted"> · marża ' + pct(x.margin) + '</span>' : '') + '</div>' + stateChip(x) + '</div>';
    }).join('') + '<button class="btn btn-ghost btn-sm p31-newver" type="button" data-p31-newver="' + d.id + '">' + icon('plus') + 'Nowa wersja w Sprzedaży</button></div>';
    out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('activity') + 'Aktywności<span class="n">' + acts.length + '</span><span class="pj-spacer"></span><a class="pj-link" href="p32-aktywnosci.html?projekt=' + d.project + '">Oś</a></div>' + acts.map(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      return '<button class="p31-act" type="button" data-p31-act="' + a.id + '">' + icon(TYPE_ICON[a.type] || 'activity') + '<span class="cell-2"><span class="cell-title">' + esc(a.title) + '</span><span class="cell-sub">' + esc(TYPE_LABEL[a.type]) + (a.dir === 'out' ? ' wysłany' : '') + ' · ' + F.dt(a.at) + (who ? ' · ' + esc(who.name) : '') + '</span>' + (a.state === 'zaplanowana' ? '<span class="p31-act-st">' + PJ.st('info', 'zaplanowana') + '</span>' : '') + '</span></button>';
    }).join('') + '</div>';
    return out;
  }
  function procBar(o) {
    if (!o.approval) return '';
    var step = stepOf(o), at = PROC.steps.map(function (s) { return s.id; }).indexOf(step), ap = approver(o), dc = decisions[o.id], due = dealOf(o).next && dealOf(o).next.ref === 'offer:' + o.id ? dealOf(o).next.due : null;
    var who = step === 'akceptacja' ? ap.id : step === 'wysylka' || step === 'kalkulacja' ? o.author : null;
    var steps = PROC.steps.map(function (s, i) {
      if (i < at) return '<span class="pj-step is-done" data-tip="' + esc(s.label) + ' · zakończony">' + icon('check') + '</span>';
      if (i === at) return '<span class="pj-step is-current">' + (who ? PJ.avatar(who, { size: 'sm' }) : icon('user')) + '<span>' + esc(s.label) + '</span></span>';
      return '<span class="pj-step is-next" data-tip="' + esc(s.label) + '"></span>';
    }).join('');
    var foot = step === 'akceptacja' ? 'Akceptacja budżetu · ' + ap.name + ' (z łańcucha struktury) · w aplikacji' : dc ? (dc.state === 'zaakceptowana' ? 'Zaakceptowany przez ' + D.person(dc.by).name + ' ' + F.dt(dc.at) : 'Odrzucony przez ' + D.person(dc.by).name + ': ' + dc.note) : PROC.steps[at].label;
    return '<button class="pj-proc p31-proc" type="button" data-p31-proc="' + step + '"' + (due ? ' data-p31-due="' + due + '"' : '') + '>' +
      '<span class="pj-proc-head">' + icon('workflow') + '<b>' + esc(PROC.name) + '</b> ' + PROC.version + ' ' + (PROC.mandatory ? icon('lock') : '') + '<span class="pj-spacer"></span>krok ' + (at + 1) + ' z ' + PROC.steps.length + '</span>' +
      '<span class="pj-proc-steps">' + steps + '</span><span class="pj-proc-foot"><span>' + esc(foot) + '</span><span class="pj-spacer"></span>' + (due && step === 'akceptacja' ? '<span class="pj-muted">termin ' + F.date(due) + '</span>' : '') + icon('chevron-r') + '</span></button>';
  }
  function decisionBox(o) {
    if (stateOf(o) !== 'czeka') return '';
    var ap = approver(o), mine = me() && me().id === ap.id, author = D.person(o.author);
    var acts = mine
      ? '<button class="btn btn-sm" type="button" data-p31-approve="' + o.id + '">' + icon('check') + 'Zatwierdź budżet</button><button class="btn btn-sm" type="button" data-p31-changes="' + o.id + '">' + icon('edit') + 'Poproś o zmiany</button><button class="btn btn-sm btn-danger" type="button" data-p31-reject="' + o.id + '">' + icon('x') + 'Odrzuć</button>'
      : '<button class="btn btn-sm" type="button" aria-disabled="true" data-tip="Zatwierdza ' + esc(ap.name) + ' (łańcuch struktury organizacyjnej); autor kalkulacji (' + esc(author.name) + ') nie zatwierdza własnej oferty">' + icon('lock') + 'Zatwierdź budżet</button><button class="btn btn-sm" type="button" data-p31-remind="' + o.id + '">' + icon('bell') + 'Przypomnij</button><button class="btn btn-sm btn-ghost" type="button" data-p31-approval="' + o.id + '">' + icon('panel-right') + 'Szczegóły akceptacji</button>';
    return '<div class="pj-box ' + (mine ? 'p31-mine' : 'is-warn') + '"><div class="pj-box-title">' + icon(mine ? 'check-square' : 'hourglass') + (mine ? 'Do Twojej decyzji: budżet oferty ' + esc(o.version) : 'Czeka na decyzję: ' + esc(ap.name)) + '</div>' +
      '<div class="pj-box-text">' + (mine ? esc(author.name) + ' prosi o akceptację budżetu od ' + F.dt(o.approval.since) + '. Decyzja w aplikacji zapisze się w procedurze i w historii szansy; e-mail tylko powiadamia.'
        : 'Wniosek od ' + F.dt(o.approval.since) + ' (' + esc(author.name) + '). Przypomnienie poszło ' + F.dt(remindAt(o)) + ' do Skrzynki i e-mailem z odnośnikiem do aplikacji, bez linku z tokenem.') + '</div><div class="pj-box-acts">' + acts + '</div></div>';
  }
  function head(o) {
    var d = dealOf(o);
    return '<div class="p31-head"><div class="p31-title"><span class="pj-page-kicker">' + icon('file-text') + 'Oferta ' + esc(o.version) + ' · ' + F.date(o.date) + ' · ' + esc(D.person(o.author).name) + '</span><h3>' + esc(d.title) + '</h3></div>' + stateChip(o) + '</div>';
  }
  function mainHtml(o) {
    if (view === 'porownanie') return compareHtml(o);
    if (view === 'pdf') return pdfHtml(o);
    return calcHtml(o);
  }
  function finLock() {
    return '<div class="pj-box p31-lock"><div class="pj-box-title">' + icon('lock') + 'Marża i koszty kalkulacji są ukryte</div><div class="pj-box-text">Widzą je funkcje z dostępem do finansów (PM, Handlowiec, Dyrektor Działu Realizacji). Twoja funkcja: ' + esc(myFunction()) + '. Ceny dla klienta są widoczne, bo trafiają do PDF oferty.</div></div>';
  }
  function calcHtml(o) {
    var fin = canFinance();
    var kpis = '<div class="pj-kpis p31-kpis"><div class="pj-kpi"><span class="pj-kpi-label">' + icon('wallet') + 'Przychód planowany</span><span class="pj-kpi-value">' + F.int(o.revenue) + ' <small>zł</small></span><span class="pj-kpi-sub">cena dla klienta, netto</span></div>' +
      (fin ? '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('receipt') + 'Koszt planowany</span><span class="pj-kpi-value">' + F.int(o.cost) + ' <small>zł</small></span><span class="pj-kpi-sub">' + o.lines.length + ' pozycji kalkulacji</span></div>' +
        '<div class="pj-kpi is-ok"><span class="pj-kpi-label">' + icon('trending-up') + 'Marża planowana</span><span class="pj-kpi-value">' + pct(o.margin) + '</span><span class="pj-kpi-sub">' + money(o.revenue - o.cost) + '</span></div>' : '') + '</div>';
    var rows = o.lines.map(function (l, i) {
      return '<tr><td><span class="p31-ln">' + (i + 1) + '</span>' + esc(l.what) + '</td><td class="is-num p31-opt">' + F.int(l.qty) + ' ' + esc(l.unit) + '</td><td class="is-num p31-unit">' + money(l.price) + '</td><td class="is-num"><b>' + money(lineRev(l)) + '</b></td>' +
        (fin ? '<td class="is-num p31-unit">' + money(l.cost) + '</td><td class="is-num">' + money(lineCost(l)) + '</td><td class="is-num">' + marginBar(lineMargin(l)) + '</td>' : '') + '</tr>';
    }).join('');
    var table = '<div class="p31-tablewrap"><table class="pj-matrix p31-calc"><thead><tr><th>Pozycja</th><th class="is-num p31-opt">Ilość</th><th class="is-num p31-unit">Cena jedn.</th><th class="is-num">Przychód</th>' + (fin ? '<th class="is-num p31-unit">Koszt jedn.</th><th class="is-num">Koszt</th><th class="is-num">Marża</th>' : '') + '</tr></thead><tbody>' + rows + '</tbody>' +
      '<tfoot><tr><td>Razem netto</td><td class="p31-opt"></td><td class="p31-unit"></td><td class="is-num"><b>' + money(o.revenue) + '</b></td>' + (fin ? '<td class="p31-unit"></td><td class="is-num"><b>' + money(o.cost) + '</b></td><td class="is-num"><b>' + pct(o.margin) + '</b></td>' : '') + '</tr></tfoot></table></div>';
    return '<div class="p31-pane">' + head(o) + procBar(o) + decisionBox(o) + kpis + (fin ? '' : finLock()) + '<section><div class="pj-sec-title">' + icon('table') + 'Kalkulacja' + (fin ? '' : ' (ceny)') + '<span class="pj-spacer"></span><button class="pj-link" type="button" data-p31-sales="' + o.id + '">Edytuj w Sprzedaży</button></div>' + table + '</section>' +
      (o.changes ? '<div class="pj-muted p31-note">' + icon('diff') + 'Zmiany względem poprzedniej wersji: ' + esc(o.changes) + '. <button class="pj-link" type="button" data-p31-view="porownanie">Porównaj</button></div>' : '') + '</div>';
  }
  function marginBar(m) { return '<span class="p31-mbar"><span class="pj-progress ' + (m >= 50 ? 'is-ok' : m >= 30 ? '' : 'is-warn') + '"><i style="--p:' + Math.max(0, Math.min(1, m / 100)).toFixed(3) + '"></i></span>' + pct(m) + '</span>'; }
  // a rising cost is the unwelcome direction (costUp), a rising revenue or margin the welcome one
  function delta(a, b, unit, costUp) {
    var dlt = b - a;
    if (!dlt) return '<span class="pj-muted">bez zmian</span>';
    var good = costUp ? dlt < 0 : dlt > 0;
    return '<span class="p31-delta ' + (good ? 'is-good' : 'is-bad') + '">' + icon(dlt > 0 ? 'arrow-up' : 'arrow-down') + (dlt > 0 ? '+' : '-') + (unit === '%' ? pct(Math.abs(dlt)).replace('%', '') + ' pp' : money(Math.abs(dlt))) + '</span>';
  }
  function compareHtml(o) {
    var d = dealOf(o), list = offersOf(d), fin = canFinance(), i = list.indexOf(o), a = i > 0 ? list[i - 1] : null, b = a ? o : null;
    if (!a) { var nx = list[i + 1]; if (nx) { a = o; b = nx; } }
    if (!a) return '<div class="p31-pane">' + head(o) + '<div class="pj-empty">' + icon('diff') + '<b>Jedna wersja</b><span>Porównanie pokaże się, gdy w Sprzedaży powstanie kolejna wersja oferty.</span></div></div>';
    var rows = a.lines.map(function (la, k) {
      var lb = b.lines[k];
      var qty = la.qty !== lb.qty ? '<span class="p31-chg">' + F.int(la.qty) + ' → ' + F.int(lb.qty) + ' ' + esc(lb.unit) + '</span>' : '<span class="pj-muted">' + F.int(lb.qty) + ' ' + esc(lb.unit) + '</span>';
      var price = la.price !== lb.price ? '<span class="p31-chg">' + money(la.price) + ' → ' + money(lb.price) + '</span>' : '<span class="pj-muted">' + money(lb.price) + '</span>';
      return '<tr' + (lineRev(la) !== lineRev(lb) || lineCost(la) !== lineCost(lb) ? ' class="is-changed"' : '') + '><td>' + esc(lb.what) + '<div class="p31-sub">' + qty + ' · ' + price + '</div></td><td class="is-num p31-opt">' + money(lineRev(la)) + '</td><td class="is-num"><b>' + money(lineRev(lb)) + '</b></td><td class="is-num">' + delta(lineRev(la), lineRev(lb)) + '</td>' +
        (fin ? '<td class="is-num p31-opt">' + delta(lineCost(la), lineCost(lb), '', true) + '</td>' : '') + '</tr>';
    }).join('');
    var sum = '<div class="p31-cmp-kpis">' +
      cmpTile('Przychód', money(a.revenue), money(b.revenue), delta(a.revenue, b.revenue)) +
      (fin ? cmpTile('Koszt', money(a.cost), money(b.cost), delta(a.cost, b.cost, '', true)) + cmpTile('Marża', pct(a.margin), pct(b.margin), delta(a.margin, b.margin, '%')) : '') + '</div>';
    return '<div class="p31-pane">' + head(b) + sum + (fin ? '' : finLock()) +
      (b.changes ? '<div class="pj-box"><div class="pj-box-title">' + icon('edit') + 'Co zmienił ' + esc(D.person(b.author).name) + ' w ' + esc(b.version) + '</div><div class="pj-box-text">' + esc(b.changes) + '</div></div>' : '') +
      '<section><div class="pj-sec-title">' + icon('diff') + esc(a.version) + ' (' + F.date(a.date) + ') → ' + esc(b.version) + ' (' + F.date(b.date) + ')</div><div class="p31-tablewrap"><table class="pj-matrix p31-calc p31-cmp"><thead><tr><th>Pozycja</th><th class="is-num p31-opt">' + esc(a.version) + '</th><th class="is-num">' + esc(b.version) + '</th><th class="is-num">Zmiana przychodu</th>' + (fin ? '<th class="is-num p31-opt">Zmiana kosztu</th>' : '') + '</tr></thead><tbody>' + rows + '</tbody></table></div></section>' +
      (d.value !== b.revenue ? '<div class="pj-muted p31-note">' + icon('info') + 'Wartość szansy w Sprzedaży (' + money(d.value) + ') różni się od oferty ' + esc(b.version) + ' (' + money(b.revenue) + '); aktualizuje ją handlowiec w Sprzedaży.</div>' : '') + '</div>';
  }
  function cmpTile(label, va, vb, dl) { return '<div class="p31-cmp-tile"><span class="pj-kpi-label">' + esc(label) + '</span><span class="p31-cmp-v"><span class="pj-muted">' + va + '</span>' + icon('arrow-r') + '<b>' + vb + '</b></span>' + dl + '</div>'; }
  var TEMPLATES = [['oferta-v3', 'Oferta handlowa Solutio (v3)'], ['oferta-en', 'Commercial offer Solutio (EN)'], ['oferta-prosta', 'Oferta skrócona (1 strona)']];
  var tpl = 'oferta-v3';
  function pdfItem(o) { return D.itemsOf(dealOf(o).project).filter(function (it) { return it.name.indexOf('Oferta ' + o.version) === 0; })[0] || null; }
  function pdfHtml(o) {
    var d = dealOf(o), comp = D.company(d.company), it = pdfItem(o), signer = D.person(o.author);
    var ppl = (d.people || []).map(function (x) { return D.entity(x[0]); }).filter(Boolean);
    var page1 = '<div class="p31-paper"><div class="p31-p-head"><b>Solutio sp. z o.o.</b><span>Oferta ' + esc(o.version) + ' · ' + F.date(o.date) + '.2026</span></div><h4>' + esc(d.title.replace(/^[^-]+- /, '').replace(/^./, function (c) { return c.toUpperCase(); })) + '</h4>' +
      '<p>Zamawiający: ' + esc(comp.name) + ', NIP ' + esc(comp.nip) + '</p><p>Do: ' + esc(ppl.map(function (x) { return x.name + ', ' + x.title; }).join('; ')) + '</p>' +
      '<table class="p31-p-table"><thead><tr><th>Pozycja</th><th>Ilość</th><th>Cena netto</th><th>Wartość netto</th></tr></thead><tbody>' + o.lines.map(function (l) { return '<tr><td>' + esc(l.what) + '</td><td>' + F.int(l.qty) + ' ' + esc(l.unit) + '</td><td>' + money(l.price) + '</td><td>' + money(lineRev(l)) + '</td></tr>'; }).join('') +
      '</tbody><tfoot><tr><td colspan="3">Razem netto</td><td>' + money(o.revenue) + '</td></tr></tfoot></table>' +
      '<p class="p31-p-small">Ważność oferty: 30 dni. Utrzymanie w planie Standard 8x5 według umowy ' + esc(comp.contract) + '. Ceny nie zawierają VAT.</p><div class="p31-p-sign">' + esc(signer.name) + '<span>' + esc(signer.functions[0]) + ', Solutio sp. z o.o.</span></div></div>';
    return '<div class="p31-pane p31-pdf"><div class="p31-pdf-side">' + head(o) +
      '<div class="pj-form p31-pdf-form"><label for="p31-tpl">Szablon</label><select class="select" id="p31-tpl" data-p31-tpl>' + TEMPLATES.map(function (t) { return '<option value="' + t[0] + '"' + (t[0] === tpl ? ' selected' : '') + '>' + esc(t[1]) + '</option>'; }).join('') + '</select>' +
      '<label>Zawartość</label><span class="p31-pdf-what">pozycje i ceny, warunki, osoby klienta z szansy; <b>bez kosztów i marży</b></span>' +
      '<label>Plik</label><span>' + (it ? '<a class="pj-link" href="p03-dane.html?projekt=' + d.project + '">' + esc(it.name) + '</a> <span class="pj-muted">w Danych projektu · ' + F.bytes(it.bytes) + '</span>' : '<span class="pj-muted">jeszcze nie wygenerowany</span>') + '</span></div>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p31-pdf="' + o.id + '">' + icon('refresh') + 'Generuj z szablonu</button><button class="btn btn-sm" type="button" data-p31-download="' + o.id + '">' + icon('download') + 'Pobierz PDF</button></div>' +
      '<div class="pj-muted p31-note">' + icon('info') + 'PDF renderuje usługa Plików z szablonu organizacji; plik dostaje jeden identyfikator i powiązania z szansą i projektem.</div></div>' +
      '<div class="p31-pdf-view" aria-label="Podgląd PDF">' + page1 + '<div class="pj-muted p31-pdf-meta">Podgląd strony 1 z 2 · szablon „' + esc(TEMPLATES.filter(function (t) { return t[0] === tpl; })[0][1]) + '”</div></div></div>';
  }

  // =============================================================================
  // Context panel: an activity of the offer, the approval instance
  // =============================================================================
  function activityCtx(id) {
    var a = activitiesOf(sel()).filter(function (x) { return x.id === id; })[0];
    if (!a) return;
    var who = a.who ? D.entity(a.who) : null;
    PJ.ctx({ type: 'Aktywność · ' + TYPE_LABEL[a.type], icon: TYPE_ICON[a.type], title: a.title, sub: PJ.st(a.state === 'zaplanowana' ? 'info' : 'ok', a.state) + '<span>' + F.dt(a.at) + '</span>',
      openTab: { id: 'p32act:' + a.id, icon: 'activity', title: a.title, href: 'p32-aktywnosci.html?projekt=' + a.project + '&aktywnosc=' + a.id },
      menu: function () { return [{ label: 'Otwórz w Aktywnościach', icon: 'external', run: function () { window.open('p32-aktywnosci.html?projekt=' + a.project + '&aktywnosc=' + a.id, '_blank', 'noopener'); } }, { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?projekt=' + a.project, 'Link skopiowany'); } }]; },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<dl class="pj-props"><dt>Rodzaj</dt><dd>' + esc(TYPE_LABEL[a.type]) + (a.dir ? ' · ' + (a.dir === 'out' ? 'wychodzący' : 'przychodzący') : '') + '</dd><dt>Kiedy</dt><dd>' + F.dt(a.at) + '</dd>' +
          (who ? '<dt>Osoba klienta</dt><dd><span class="pj-link" data-peek="' + esc(a.who) + '" tabindex="0">' + esc(who.name) + '</span></dd>' : '') + (a.by ? '<dt>Prowadzi</dt><dd>' + PJ.who(a.by) + '</dd>' : '') +
          '<dt>Projekt</dt><dd>' + esc(D.project(a.project).fullName) + '</dd>' + (a.ref ? '<dt>Dotyczy</dt><dd>' + esc((PJ.entityInfo(a.ref) || { title: a.ref }).title) + '</dd>' : '') + (a.note ? '<dt>Notatka</dt><dd>' + esc(a.note) + '</dd>' : '') + '</dl>' +
          (a.attach ? '<div class="pj-box"><div class="pj-box-title">' + icon('file-pdf') + esc(a.attach) + '</div><div class="pj-box-text">załącznik wiadomości (usługa Plików)</div></div>' : '') +
          '<div class="pj-muted p31-note">Aktywność należy do usługi Aktywności; widać ją w osi projektu, szansy i karcie firmy.</div>';
      } }] });
  }
  function approvalCtx(oid) {
    var o = D.offer(oid), ap = approver(o), author = D.person(o.author), dc = decisions[o.id];
    var hist = [[o.date, 'Kalkulacja ' + o.version + ' zapisana w Sprzedaży', o.author], [o.approval.since, 'Wniosek o akceptację budżetu: ' + money(o.revenue), o.author], [remindAt(o), 'Przypomnienie dla: ' + ap.name + ' (Skrzynka i e-mail z odnośnikiem do aplikacji)', null]];
    if (dc) hist.push([dc.at, (dc.state === 'zaakceptowana' ? 'Budżet zaakceptowany' : 'Budżet odrzucony: ' + dc.note), dc.by]);
    PJ.ctx({ type: 'Procedura · Akceptacja budżetu', icon: 'workflow', title: 'Akceptacja budżetu: oferta ' + o.version, sub: stateChip(o),
      menu: function () { return [{ label: 'Pokaż diagram', icon: 'workflow', run: function () { openDiagram(o); } }, { label: 'Przypomnij zatwierdzającemu', icon: 'bell', disabled: stateOf(o) !== 'czeka' ? 'Decyzja już zapadła' : undefined, run: function () { remind(o); } }]; },
      tabs: [{ id: 'przebieg', label: 'Przebieg', render: function () {
        return procBar(o) + '<dl class="pj-props"><dt>Zatwierdza</dt><dd>' + PJ.who(ap.id) + '</dd><dt>Łańcuch</dt><dd>' + esc(author.name) + ' (' + esc(author.functions[0]) + ') → ' + esc(ap.name) + ' (' + esc(ap.functions[0]) + ')</dd>' +
          '<dt>Rozdział obowiązków</dt><dd>autor kalkulacji nie zatwierdza własnej oferty</dd><dt>Kanał</dt><dd>decyzja w aplikacji; e-mail tylko powiadamia, bez linku z tokenem</dd></dl>' +
          '<section><div class="pj-sec-title">' + icon('history') + 'Historia</div>' + hist.map(function (h) { return '<div class="pj-row p31-hist">' + (h[2] ? PJ.avatar(h[2], { size: 'sm' }) : '<span class="pj-av is-none is-sm">' + icon('bell') + '</span>') + '<span class="cell-2"><span class="cell-title">' + esc(h[1]) + '</span><span class="cell-sub">' + F.dt(h[0]) + '</span></span></div>'; }).join('') + '</section>';
      } }] });
  }

  // =============================================================================
  // Actions: approve, reject, ask for changes, remind, PDF, send (always an activity), new version in Sprzedaż
  // =============================================================================
  function salesToast(what) { toast('Sprzedaż: ' + what + ' (aplikacja Sprzedaż nie ma ekranu w tym zestawie mockupów)', { tone: 'info', icon: 'external' }); }
  function openDiagram(o) { var due = dealOf(o).next && dealOf(o).next.ref === 'offer:' + o.id ? dealOf(o).next.due : null; PJ.procDiagram(PROC.id, stepOf(o), { deadline: PROC.steps.filter(function (s) { return s.id === stepOf(o); })[0].label + (stepOf(o) === 'akceptacja' ? ' · ' + approver(o).initials + (due ? ' · termin ' + F.date(due) : '') : '') }); }
  function nowIso() { return D.NOW; }
  function decide(oid, state, note) {
    var prev = decisions[oid];
    decisions[oid] = { state: state, by: me().id, at: nowIso(), note: note || '' };
    render(); refreshApproval(oid);
    toast((state === 'zaakceptowana' ? 'Zaakceptowano budżet oferty ' : 'Odrzucono budżet oferty ') + D.offer(oid).version + ' · ' + money(D.offer(oid).revenue) + (state === 'zaakceptowana' ? '. Handlowiec może wysłać ofertę.' : ''), { undo: function () { if (prev) decisions[oid] = prev; else delete decisions[oid]; render(); refreshApproval(oid); } });
  }
  function refreshApproval(oid) { var t = doc.querySelector('.pj-ctx-title'); if (t && /Akceptacja budżetu/.test(t.textContent)) approvalCtx(oid); }
  function reasonWindow(oid, kind) {
    var o = D.offer(oid), changes = kind === 'zmiany';
    var w = PJ.window({ title: (changes ? 'Poproś o zmiany: oferta ' : 'Odrzuć budżet: oferta ') + o.version, icon: changes ? 'edit' : 'x-circle', size: 'sm',
      body: '<p>' + (changes ? 'Kalkulacja wraca do autora (' + esc(D.person(o.author).name) + ') z Twoim komentarzem; po poprawce wniosek przyjdzie ponownie.' : 'Odrzucenie kończy wniosek; handlowiec musi przygotować nową wersję w Sprzedaży.') + '</p>' +
        '<div class="pj-form"><label for="p31-why">Komentarz</label><textarea class="textarea" id="p31-why" autofocus>' + (changes ? 'Proszę o wariant z 4 dniami szkoleń i rabatem na licencję.' : 'Marża integracji poniżej progu działu.') + '</textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn ' + (changes ? 'btn-primary' : 'btn-danger') + '" type="button" data-p31-why-go>' + icon(changes ? 'send' : 'x') + (changes ? 'Wyślij do autora' : 'Odrzuć budżet') + '</button>' });
    w.el.querySelector('[data-p31-why-go]').addEventListener('click', function () { var note = w.el.querySelector('#p31-why').value.trim() || '-'; w.close(); decide(oid, 'odrzucona', changes ? 'prośba o zmiany: ' + note : note); });
  }
  function remind(o) { toast('Przypomnienie do ' + approver(o).name + ': Skrzynka i e-mail z odnośnikiem do aplikacji (bez linku z tokenem)', { icon: 'bell' }); }
  function sendWindow(oid) {
    var o = D.offer(oid), d = dealOf(o), comp = D.company(d.company), ppl = (d.people || []).map(function (x) { return [D.entity(x[0]), x[1]]; }).filter(function (x) { return x[0]; });
    var it = pdfItem(o), from = me();
    var w = PJ.window({ title: 'Wyślij ofertę ' + o.version + ' klientowi', icon: 'send', size: 'lg',
      body: '<div class="p31-send"><div class="pj-form"><label for="p31-to">Do</label><select class="select" id="p31-to">' + ppl.map(function (x) { return '<option value="' + x[0].id + '">' + esc(x[0].name + ' <' + x[0].email + '> · ' + x[1]) + '</option>'; }).join('') + '</select>' +
        '<label for="p31-cc">DW</label><select class="select" id="p31-cc"><option value="">-</option>' + ppl.map(function (x, i) { return '<option value="' + x[0].id + '"' + (i === 1 ? ' selected' : '') + '>' + esc(x[0].name + ' <' + x[0].email + '>') + '</option>'; }).join('') + '</select>' +
        '<label>Od</label><span>' + esc(from.name) + ' · usługa e-mail organizacji</span>' +
        '<label for="p31-subj">Temat</label><input class="input" id="p31-subj" value="Oferta ' + esc(o.version) + ': ' + esc(d.title) + '">' +
        '<label for="p31-msg" class="p31-top">Treść</label><textarea class="textarea p31-msg" id="p31-msg">Szanowny Panie,\n\nw załączniku przesyłam ofertę ' + esc(o.version) + ' na moduł BMS NextApp. Uwzględniliśmy uwagi z rozmowy z 25.11: sześć dni szkoleń administratorów i operatorów oraz integrację Modbus i BACnet dla 8 budynków po wizji lokalnej.\n\nZ poważaniem\n' + esc(from.name) + '</textarea>' +
        '<label>Załącznik</label><span class="p31-attach">' + icon('file-pdf') + esc(it ? it.name : 'Oferta ' + o.version + '.pdf') + (it ? ' <span class="pj-muted">' + F.bytes(it.bytes) + '</span>' : '') + '</span></div>' +
        '<div class="pj-box p31-actnote"><div class="pj-box-title">' + icon('activity') + 'Wysyłka zapisze się jako aktywność</div><div class="pj-box-text">E-mail wychodzący z załącznikiem trafi do osi szansy, projektu ' + esc(D.project(d.project).name) + ' i karty firmy (usługa Aktywności). Zaplanowany krok „Wysłać ofertę ' + esc(o.version) + ' po akceptacji budżetu” zostanie oznaczony jako wykonany.</div></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p31-send-go>' + icon('send') + 'Wyślij</button>' });
    w.el.querySelector('[data-p31-send-go]').addEventListener('click', function () {
      var to = D.person(w.el.querySelector('#p31-to').value), subj = w.el.querySelector('#p31-subj').value.trim() || 'Oferta ' + o.version;
      var act = { id: 'p31-sent-' + (sent.length + 1), kind: 'activity', type: 'email', project: d.project, company: d.company, at: nowIso(), who: 'person:' + to.id, by: me().id, dir: 'out', title: subj, ref: 'offer:' + o.id, state: 'wykonana', attach: it ? it.name : null };
      sent.push(act);
      var step = D.activities.filter(function (x) { return x.ref === 'offer:' + o.id && x.state === 'zaplanowana'; })[0];
      if (step) actState[step.id] = 'wykonana';
      w.close(); render();
      toast('Oferta wysłana (do: ' + to.name + ') · zapisano jako aktywność e-mail w osi szansy i projektu', { icon: 'mail', action: { label: 'Pokaż', run: function () { activityCtx(act.id); } } });
    });
  }

  // =============================================================================
  // Menus and events
  // =============================================================================
  PJ.registerMenu('p31-ver', function (anchor, ref) {
    var o = D.offer(ref), list = offersOf(dealOf(o));
    return [
      { label: 'Pokaż wersję', icon: 'eye', run: function () { selId = o.id; render(); } },
      { label: 'Porównaj z poprzednią', icon: 'diff', disabled: list.length < 2 ? 'Jedna wersja' : undefined, run: function () { selId = o.id; view = 'porownanie'; render(); } },
      { label: 'Podgląd PDF', icon: 'file-pdf', run: function () { selId = o.id; view = 'pdf'; render(); } },
      { label: 'Przebieg akceptacji', icon: 'workflow', disabled: o.approval ? undefined : 'Wersja bez procedury akceptacji', run: function () { approvalCtx(o.id); } },
      { sep: true },
      { label: 'Otwórz w Sprzedaży', icon: 'external', run: function () { salesToast('oferta ' + o.version); } },
      { label: 'Nowa wersja na podstawie ' + o.version, icon: 'copy', run: function () { salesToast('nowa wersja oferty na podstawie ' + o.version); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?projekt=' + dealOf(o).project + '&oferta=' + o.id, 'Link do oferty skopiowany'); } }
    ];
  });
  PJ.registerMenu('p31-deal', function () {
    return [{ header: 'Szanse projektu z ofertami' }].concat(dealsWithOffers().map(function (d) { var o = sel(); return { label: d.title, icon: 'trending-up', checked: o && o.deal === d.id, run: function () { selId = d.offers[d.offers.length - 1]; render(); } }; }))
      .concat([{ sep: true }, { label: 'Szanse projektu', icon: 'external', run: function () { window.open('p30-szanse.html?projekt=' + project().id, '_blank', 'noopener'); } }]);
  });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p31-view]'))) { view = n.getAttribute('data-p31-view'); render(); return; }
    if ((n = t.closest('[data-p31-approve]'))) { decide(n.getAttribute('data-p31-approve'), 'zaakceptowana'); return; }
    if ((n = t.closest('[data-p31-reject]'))) { reasonWindow(n.getAttribute('data-p31-reject'), 'odrzuc'); return; }
    if ((n = t.closest('[data-p31-changes]'))) { reasonWindow(n.getAttribute('data-p31-changes'), 'zmiany'); return; }
    if ((n = t.closest('[data-p31-remind]'))) { remind(D.offer(n.getAttribute('data-p31-remind'))); return; }
    if ((n = t.closest('[data-p31-approval]'))) { approvalCtx(n.getAttribute('data-p31-approval')); return; }
    if ((n = t.closest('[data-p31-send]'))) { sendWindow(n.getAttribute('data-p31-send')); return; }
    if ((n = t.closest('[data-p31-sales]'))) { var so = D.offer(n.getAttribute('data-p31-sales')); salesToast(so ? 'kalkulacja oferty ' + so.version : 'nowa oferta'); return; }
    if ((n = t.closest('[data-p31-newver]'))) { salesToast('nowa wersja oferty dla „' + D.deal(n.getAttribute('data-p31-newver')).title + '”'); return; }
    if ((n = t.closest('[data-p31-proc]'))) { openDiagram(sel()); return; }
    if ((n = t.closest('[data-p31-pdf]'))) { var po = D.offer(n.getAttribute('data-p31-pdf')), pit = pdfItem(po); toast('PDF z szablonu „' + TEMPLATES.filter(function (x) { return x[0] === tpl; })[0][1] + '” zapisany' + (pit ? ' jako nowa wersja pliku ' + pit.name : '') + ' w Danych projektu', { icon: 'file-pdf', undo: function () {} }); return; }
    if ((n = t.closest('[data-p31-download]'))) { toast('Pobieranie PDF oferty ' + D.offer(n.getAttribute('data-p31-download')).version + ' (podpisany adres, ważny 5 min)', { icon: 'download', tone: 'info' }); return; }
    if ((n = t.closest('[data-p31-act]'))) { body.querySelectorAll('.p31-act.is-active').forEach(function (x) { x.classList.remove('is-active'); }); n.classList.add('is-active'); activityCtx(n.getAttribute('data-p31-act')); return; }
    if (t.closest('[data-menu]')) return;
    if ((n = t.closest('[data-p31-ver]'))) { selId = n.getAttribute('data-p31-ver'); render(); }
  });
  body.addEventListener('keydown', function (e) {
    var v = e.target.closest && e.target.closest('[data-p31-ver]');
    if (v && e.target === v && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); selId = v.getAttribute('data-p31-ver'); render(); }
  });
  body.addEventListener('change', function (e) { if (e.target.matches('[data-p31-tpl]')) { tpl = e.target.value; render(); } });
  function markScene() {
    var s = ['akceptacja', 'wysylka', 'bez-finansow'].indexOf(sc.scene) >= 0 ? sc.scene : view === 'porownanie' ? 'porownanie' : view === 'pdf' ? 'pdf' : 'domyslna';
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === s); });
  }

  // =============================================================================
  // Scenes
  // =============================================================================
  var deals = dealsWithOffers();
  var deep = sc.param('oferta');
  if (deep && D.offer(deep) && deals.some(function (d) { return d.id === D.offer(deep).deal; })) selId = deep;
  else if (deals.length) selId = deals[0].offers[deals[0].offers.length - 1];
  if (sc.scene === 'wysylka' && selId) decisions[selId] = { state: 'zaakceptowana', by: 'mk', at: '2026-12-03T09:12', note: '' };
  render();
  if (sc.scene === 'wysylka' && selId) sendWindow(selId);
  if (sc.scene === 'akceptacja' && selId) approvalCtx(selId);
})();
