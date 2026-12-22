// ===== File: p31.js - P31 Oferty: the list of offers of Sprzedaż and the card of one offer - versions, calculation with margin, v1/v2 comparison, PDF from a template, budget approval as a procedure, sending as an activity =====
// Offers are PJ_DATA (D.offers, calculation lines {what, qty, unit, cost, price}). A draft version is edited in place: lines typed by hand or
// taken from the price list (D.priceList); a version that left the draft state is changed by making the next version (D.addOffer).
// Margin and costs are visible only to functions with access to finances (PM, Handlowiec, Dyrektor Działu Realizacji; założenia 22.5).
// Budget approval is the BPMN procedure "Akceptacja budżetu": the approver comes from the chain of the organisation structure and decides in
// the application (no token link). The procedure is not in PJ_DATA.procedures yet (asked of the coordinator); it is defined here and served to
// the shared diagram viewer through D.proc. Scenes: domyslna | porownanie | pdf | akceptacja (MK decides) | wysylka (after approval, KW sends)
// | bez-finansow (PZ, Developer: no margin) | lista (every offer the person sees by the structure). Deep link: ?oferta=<offer id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();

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
  var selId = null, mode = 'karta', table = null;

  function money(n) { return F.int(n) + ' zł'; }
  function pct(n) { return (Math.round(n * 10) / 10).toString().replace('.', ',') + '%'; }
  function toast(t, o) { return PJ.toast(t, o); }
  function me() { return PJ.me(); }
  function canFinance() { var m = me(); return !!m && (m.functions || []).some(function (f) { return FIN.indexOf(f) >= 0; }); }
  function myFunction() { var m = me(); return m ? (m.functions || [m.fn])[0] : ''; }
  function dealsWithOffers() { return D.deals.filter(PJ.sales.inScope).filter(function (d) { return d.offers && d.offers.length; }); }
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
    return D.activities.filter(function (a) { return a.deal === d.id; }).concat(sent.filter(function (a) { return d.offers.indexOf(a.ref.slice(6)) >= 0; }))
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
    if (s === 'odrzucona') return 'Budżet odrzucony: popraw kalkulację i wyślij ją ponownie do akceptacji';
    if (s === 'robocza') return 'Wersja robocza: najpierw poproś o akceptację budżetu';
    if (sent.some(function (a) { return a.ref === 'offer:' + o.id; })) return 'Oferta ' + o.version + ' została już wysłana';
    return '';
  }
  function toolbar() {
    var o = sel();
    if (mode === 'lista') {
      var rows = listRows(), wait = rows.filter(function (x) { return stateOf(x) === 'czeka'; }).length;
      bar.innerHTML = PJ.sales.pickerHtml() + '<span class="pj-toolbar-meta">' + rows.length + ' ' + PJ.plural(rows.length, 'oferta', 'oferty', 'ofert') + ' · <b>' + money(rows.reduce(function (a, x) { return a + x.revenue; }, 0)) + '</b>' + (wait ? ' · ' + wait + ' czeka na akceptację' : '') + '</span>' +
        '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p31-search placeholder="Szukaj oferty" aria-label="Szukaj oferty" autocomplete="off" spellcheck="false"></label>' +
        '<span class="pj-toolbar-spacer"></span><button class="btn btn-primary" type="button" data-menu="p31-new" aria-haspopup="menu">' + icon('plus') + '<span class="pj-btn-text">Nowa oferta</span></button>';
      return;
    }
    if (!o) { bar.innerHTML = '<span class="pj-toolbar-title">Oferty</span><span class="pj-toolbar-spacer"></span>'; return; }
    var d = dealOf(o), mine = me() && o.approval && o.approval.approver === me().id && stateOf(o) === 'czeka';
    var primary = mine ? '<button class="btn btn-primary" type="button" data-p31-approve="' + o.id + '">' + icon('check') + '<span class="pj-btn-text">Zatwierdź budżet</span></button>'
      : (function () { var why = sendState(o); return '<button class="btn btn-primary" type="button" data-p31-send="' + o.id + '"' + (why ? ' aria-disabled="true" data-tip="' + esc(why) + '"' : '') + '>' + icon('send') + '<span class="pj-btn-text">Wyślij klientowi</span></button>'; })();
    bar.innerHTML = '<button class="btn btn-ghost btn-sm" type="button" data-p31-list data-tip="Wróć do listy ofert">' + icon('chevron-l') + '<span class="pj-btn-text">Oferty</span></button><div class="segmented" role="group" aria-label="Widok">' + VIEWS.map(function (v) { return '<button type="button" data-p31-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p31-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      '<button class="pj-fchip is-on p31-deal-chip" type="button" data-menu="p31-deal" aria-haspopup="menu">' + icon('trending-up') + 'Szansa: <b>' + esc(d.title) + '</b>' + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-spacer"></span>' +
      (editable(o) ? '<button class="btn btn-sm" type="button" data-p31-pricelist>' + icon('list') + '<span class="pj-btn-text">Cennik</span></button><button class="btn btn-primary" type="button" data-p31-request="' + o.id + '"' + (o.lines.length ? '' : ' aria-disabled="true" data-tip="Dodaj przynajmniej jedną pozycję"') + '>' + icon('send') + '<span class="pj-btn-text">Poproś o akceptację</span></button>'
        : (isLatest(o) ? '<button class="btn btn-sm" type="button" data-p31-newver="' + d.id + '" data-tip="Zmiany w kalkulacji wprowadza nowa wersja">' + icon('copy') + '<span class="pj-btn-text">Nowa wersja</span></button>' : '') + primary);
  }

  // =============================================================================
  // Body: versions and activities on the left, the chosen view on the right
  // =============================================================================
  // the list shows the current version of the offer of every deal in the scope; older versions live on the card
  function listRows() { return dealsWithOffers().map(function (d) { return D.offer(d.offers[d.offers.length - 1]); }); }
  function renderList() {
    var fin = canFinance(), rows = listRows();
    body.innerHTML = '<div class="p31-listwrap"></div>';
    table = PJ.table(body.firstChild, {
      name: 'oferty', label: 'Oferty', rows: rows, id: function (o) { return o.id; },
      columns: [
        { key: 'title', label: 'Oferta', flex: 260, ideal: 340, priority: 1, sort: function (o) { return dealOf(o).title; }, render: function (o) { var d = dealOf(o); return '<span class="cell-ico p31-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">' + esc(d.title) + '</span><span class="cell-sub">' + esc(D.company(d.company).name) + '</span></span>'; } },
        { key: 'version', label: 'Wersja', width: 92, priority: 2, sort: function (o) { return dealOf(o).offers.length; }, render: function (o) { var n = dealOf(o).offers.length; return '<b>' + esc(o.version) + '</b>' + (n > 1 ? '<span class="pj-muted">&nbsp;z ' + n + '</span>' : ''); } },
        { key: 'stage', label: 'Etap szansy', width: 132, priority: 3, sort: function (o) { return PJ.sales.stageIdx(dealOf(o).stage); }, render: function (o) { return PJ.sales.chip(dealOf(o).stage); } },
        { key: 'revenue', label: 'Wartość', width: 120, align: 'end', priority: 1, sort: function (o) { return o.revenue; }, render: function (o) { return '<span class="pj-num">' + money(o.revenue) + '</span>'; } }
      ].concat(fin ? [{ key: 'margin', label: 'Marża', width: 132, align: 'end', priority: 3, sort: function (o) { return o.margin; }, render: function (o) { return marginBar(o.margin); } }] : []).concat([
        { key: 'state', label: 'Stan', width: 210, priority: 1, sort: function (o) { return stateOf(o); }, render: stateChip },
        { key: 'date', label: 'Data', width: 84, priority: 4, sort: function (o) { return o.date; }, render: function (o) { return F.date(o.date); } },
        { key: 'author', label: 'Autor', width: 60, priority: 5, sort: function (o) { return o.author; }, render: function (o) { return PJ.avatar(o.author, { size: 'sm' }); } }
      ]),
      search: function (o) { var d = dealOf(o); return d.title + ' ' + D.company(d.company).name; },
      onOpen: function (o) { openOffer(o.id); },
      foot: function (vis) { return vis.length + ' ' + PJ.plural(vis.length, 'oferta', 'oferty', 'ofert') + ' · wartość ' + money(vis.reduce(function (a, o) { return a + o.revenue; }, 0)); },
      empty: function () { return '<div class="pj-empty">' + icon('file-text') + '<b>Brak ofert</b><span>W tym zakresie struktury nie ma szans z ofertą.</span></div>'; }
    });
    PJ.hydrate(body);
    markScene();
  }
  function openOffer(id) { selId = id; mode = 'karta'; view = 'kalkulacja'; render(); }
  PJ.sales.onChange = function () { if (mode === 'karta' && sel() && !PJ.sales.inScope(dealOf(sel()))) mode = 'lista'; render(); };
  function render() {
    toolbar();
    if (mode === 'lista') { renderList(); return; }
    table = null;
    var o = sel();
    if (!o) {
      body.innerHTML = '<div class="pj-empty">' + icon('file-text') + '<b>Brak ofert</b><span>Oferta z kalkulacją powstaje przy szansie i ma wersje.</span><div class="pj-actions"><button class="btn btn-sm btn-primary" type="button" data-menu="p31-new" aria-haspopup="menu">' + icon('plus') + 'Nowa oferta</button></div></div>';
      return;
    }
    body.innerHTML = '<div class="p31-layout"><aside class="p31-side" aria-label="Wersje oferty">' + sideHtml(o) + '</aside><div class="p31-main" data-p31="main">' + mainHtml(o) + '</div></div>';
    PJ.hydrate(body);
    markScene();
  }
  function sideHtml(o) {
    var d = dealOf(o), fin = canFinance(), acts = activitiesOf(o);
    var out = '<div class="p31-sec"><div class="pj-sec-title">' + icon('trending-up') + 'Szansa</div><a data-same-tab class="p31-deal" href="p37-szansa.html?szansa=' + d.id + '" data-tip="Otwórz kartę szansy"><b>' + esc(d.title) + '</b><span>' + esc(D.company(d.company).name) + ' · ' + money(d.value) + '</span>' + PJ.sales.chip(d.stage) + '</a></div>';
    var tips = PJ.sales.hints(d);
    if (tips.length) out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('sparkles') + 'Podpowiedzi<span class="n">' + tips.length + '</span></div>' + tips.map(function (h) {
      return '<a data-same-tab class="p31-tip is-' + h.tone + '" href="p37-szansa.html?szansa=' + d.id + '" data-tip="' + esc(h.why) + '. Klik otwiera kartę szansy.">' + icon(h.icon) + '<span>' + esc(h.title) + '</span></a>';
    }).join('') + '</div>';
    out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('layers') + 'Wersje<span class="n">' + d.offers.length + '</span></div>' + offersOf(d).slice().reverse().map(function (x) {
      return '<div class="p31-ver' + (x.id === o.id ? ' is-active' : '') + '" role="button" tabindex="0" data-p31-ver="' + x.id + '"><div class="p31-ver-top"><b>' + esc(x.version) + '</b><span>' + F.date(x.date) + ' · ' + esc(D.person(x.author).initials) + '</span><span class="pj-spacer"></span><button class="pj-icon-btn is-sm" type="button" data-menu="p31-ver" data-ref="' + x.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div>' +
        '<div class="p31-ver-val">' + money(x.revenue) + (fin ? '<span class="pj-muted"> · marża ' + pct(x.margin) + '</span>' : '') + '</div>' + stateChip(x) + '</div>';
    }).join('') + '<button class="btn btn-ghost btn-sm p31-newver" type="button" data-p31-newver="' + d.id + '">' + icon('plus') + 'Nowa wersja</button></div>';
    out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('activity') + 'Aktywności<span class="n">' + acts.length + '</span>' + '</div>' + acts.map(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      return '<button class="p31-act" type="button" data-p31-act="' + a.id + '">' + icon(TYPE_ICON[a.type] || 'activity') + '<span class="cell-2"><span class="cell-title">' + esc(a.title) + '</span><span class="cell-sub">' + esc(TYPE_LABEL[a.type]) + (a.dir === 'out' ? ' wysłany' : '') + ' · ' + F.dt(a.at) + (who ? ' · ' + esc(who.name) : '') + '</span>' + (a.state === 'zaplanowana' ? '<span class="p31-act-st">' + PJ.st('info', 'zaplanowana') + '</span>' : '') + '</span></button>';
    }).join('') + '</div>';
    return out;
  }
  function procBar(o) {
    if (!o.approval) return '';
    var step = stepOf(o), at = PROC.steps.map(function (s) { return s.id; }).indexOf(step), ap = approver(o), dc = decisions[o.id], due = dealOf(o).next && dealOf(o).next.ref === 'offer:' + o.id ? dealOf(o).next.due : null;
    var who = step === 'akceptacja' ? ap.id : step === 'wysylka' || step === 'kalkulacja' ? o.author : null;
    // the steps span the whole bar, each with its name: the bar is the status line of the offer
    var steps = PROC.steps.map(function (s, i) {
      var cls = i < at ? 'is-done' : i === at ? 'is-current' : 'is-next';
      return '<span class="p31-pstep ' + cls + '"><span class="p31-pdot">' + (i < at ? icon('check') : i === at && who ? PJ.avatar(who, { size: 'sm' }) : i + 1) + '</span><span class="p31-plabel">' + esc(s.label) + '</span></span>';
    }).join('');
    var foot = step === 'akceptacja' ? 'Akceptacja budżetu · ' + ap.name + ' (z łańcucha struktury) · w aplikacji' : dc ? (dc.state === 'zaakceptowana' ? 'Zaakceptowany przez ' + D.person(dc.by).name + ' ' + F.dt(dc.at) : 'Odrzucony przez ' + D.person(dc.by).name + ': ' + dc.note) : PROC.steps[at].label;
    return '<button class="pj-proc p31-proc" type="button" data-p31-proc="' + step + '"' + (due ? ' data-p31-due="' + due + '"' : '') + '>' +
      '<span class="pj-proc-head">' + icon('workflow') + '<b>' + esc(PROC.name) + '</b> ' + PROC.version + ' ' + (PROC.mandatory ? icon('lock') : '') + '<span class="pj-spacer"></span>krok ' + (at + 1) + ' z ' + PROC.steps.length + '</span>' +
      '<span class="p31-psteps">' + steps + '</span><span class="pj-proc-foot"><span>' + esc(foot) + '</span><span class="pj-spacer"></span>' + (due && step === 'akceptacja' ? '<span class="pj-muted">termin ' + F.date(due) + '</span>' : '') + icon('chevron-r') + '</span></button>';
  }
  function decisionBox(o) {
    if (stateOf(o) !== 'czeka') return '';
    var ap = approver(o), mine = me() && me().id === ap.id, author = D.person(o.author);
    var acts = mine
      ? '<button class="btn btn-sm" type="button" data-p31-approve="' + o.id + '">' + icon('check') + 'Zatwierdź budżet</button><button class="btn btn-sm" type="button" data-p31-changes="' + o.id + '">' + icon('edit') + 'Poproś o zmiany</button><button class="btn btn-sm btn-danger" type="button" data-p31-reject="' + o.id + '">' + icon('x') + 'Odrzuć</button>'
      : '<button class="btn btn-sm" type="button" aria-disabled="true" data-tip="Zatwierdza ' + esc(ap.name) + ' (łańcuch struktury organizacyjnej); autor kalkulacji (' + esc(author.name) + ') nie zatwierdza własnej oferty">' + icon('lock') + 'Zatwierdź budżet</button><button class="btn btn-sm" type="button" data-p31-remind="' + o.id + '">' + icon('bell') + 'Przypomnij</button><button class="btn btn-sm" type="button" data-p31-withdraw="' + o.id + '" data-tip="Wniosek wraca do wersji roboczej, którą można edytować">' + icon('edit') + 'Wycofaj i edytuj</button><button class="btn btn-sm btn-ghost" type="button" data-p31-approval="' + o.id + '">' + icon('panel-right') + 'Szczegóły akceptacji</button>';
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
  // ----- Calculation: a draft is edited in place, line by line; a version that left the draft state is changed by a new version -----
  function editable(o) { var s = stateOf(o); return isLatest(o) && (s === 'robocza' || s === 'odrzucona'); }
  // the latest version carries the value of its deal, so the board, the funnel and the forecast follow the calculation
  function recalc(o) {
    D.sumOffer(o);
    var d = dealOf(o);
    if (isLatest(o) && o.revenue) { d.value = o.revenue; d.weighted = Math.round(d.value * d.probability / 100); D.patchDeal(d.id, { value: d.value, weighted: d.weighted }); }
    D.putOffer(o);
  }
  // the approver of a budget is the superior of the author in the organisation structure
  function superior(o) { var c = PJ.sales.chain(o.author); return c[1] ? c[1].person : o.author; }
  function kpisHtml(o) {
    var fin = canFinance();
    return '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('wallet') + 'Przychód planowany</span><span class="pj-kpi-value">' + F.int(o.revenue) + ' <small>zł</small></span><span class="pj-kpi-sub">cena dla klienta, netto</span></div>' +
      (fin ? '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('receipt') + 'Koszt planowany</span><span class="pj-kpi-value">' + F.int(o.cost) + ' <small>zł</small></span><span class="pj-kpi-sub">' + o.lines.length + ' ' + PJ.plural(o.lines.length, 'pozycja', 'pozycje', 'pozycji') + ' kalkulacji</span></div>' +
        '<div class="pj-kpi' + (o.margin >= 30 ? ' is-ok' : o.revenue ? ' is-warn' : '') + '"><span class="pj-kpi-label">' + icon('trending-up') + 'Marża planowana</span><span class="pj-kpi-value">' + pct(o.margin) + '</span><span class="pj-kpi-sub">' + money(o.revenue - o.cost) + '</span></div>' : '');
  }
  function footHtml(o, ed) {
    var fin = canFinance();
    return '<tr><td>Razem netto</td><td class="' + (ed ? '' : 'p31-opt') + '"></td><td class="' + (ed ? '' : 'p31-unit') + '"></td><td class="is-num"><b>' + money(o.revenue) + '</b></td>' +
      (fin ? (ed ? '' : '<td class="p31-unit"></td>') + '<td class="is-num"><b>' + money(o.cost) + '</b></td><td class="is-num"><b>' + pct(o.margin) + '</b></td>' : '') + (ed ? '<td></td>' : '') + '</tr>';
  }
  function num(f, l, i, label, step) { return '<input class="p31-in p31-in-' + f + '" data-f="' + f + '" type="number" min="0" step="' + step + '" value="' + l[f] + '" aria-label="' + label + ', pozycja ' + (i + 1) + '">'; }
  function lineHtml(l, i, ed, fin) {
    if (!ed) return '<tr><td><span class="p31-ln">' + (i + 1) + '</span>' + esc(l.what) + '</td><td class="is-num p31-opt">' + F.int(l.qty) + ' ' + esc(l.unit) + '</td><td class="is-num p31-unit">' + money(l.price) + '</td><td class="is-num"><b>' + money(lineRev(l)) + '</b></td>' +
      (fin ? '<td class="is-num p31-unit">' + money(l.cost) + '</td><td class="is-num">' + money(lineCost(l)) + '</td><td class="is-num">' + marginBar(lineMargin(l)) + '</td>' : '') + '</tr>';
    return '<tr data-p31-row="' + i + '"><td><span class="p31-cellin"><span class="p31-ln">' + (i + 1) + '</span><input class="p31-in p31-in-what" data-f="what" value="' + esc(l.what) + '" aria-label="Nazwa pozycji ' + (i + 1) + '"></span></td>' +
      '<td class="is-num"><span class="p31-cellin">' + num('qty', l, i, 'Ilość', 1) + '<input class="p31-in p31-in-unit" data-f="unit" value="' + esc(l.unit) + '" aria-label="Jednostka, pozycja ' + (i + 1) + '"></span></td>' +
      '<td class="is-num">' + num('price', l, i, 'Cena jednostkowa', 100) + '</td><td class="is-num"><b data-p31-c="rev">' + money(lineRev(l)) + '</b></td>' +
      (fin ? '<td class="is-num">' + num('cost', l, i, 'Koszt jednostkowy', 100) + '</td><td class="is-num" data-p31-c="m">' + marginBar(lineMargin(l)) + '</td>' : '') +
      '<td class="p31-rowact"><button class="pj-icon-btn is-sm" type="button" data-p31-del="' + i + '" aria-label="Usuń pozycję ' + (i + 1) + '" data-tip="Usuń pozycję">' + icon('trash') + '</button></td></tr>';
  }
  function calcHtml(o) {
    var fin = canFinance(), ed = editable(o), d = dealOf(o), cols = 4 + (fin ? 2 : 0) + 1, opt = ed ? '' : ' p31-opt', unit = ed ? '' : ' p31-unit';
    var add = ed ? '<tr class="p31-addrow"><td colspan="' + cols + '"><div class="p31-add">' + icon('plus') + '<input class="p31-in" data-p31-add placeholder="Dodaj pozycję: wpisz nazwę i Enter albo zacznij pisać, żeby wybrać z cennika" aria-label="Nowa pozycja" autocomplete="off" spellcheck="false">' +
      '<button class="btn btn-sm" type="button" data-p31-pricelist>' + icon('list') + 'Cennik</button><div class="p31-sug" data-p31-sug role="listbox" hidden></div></div></td></tr>' : '';
    var table = '<div class="p31-tablewrap' + (ed ? ' is-edit' : '') + '"><table class="pj-matrix p31-calc"><thead><tr><th>Pozycja</th><th class="is-num p31-c-qty' + opt + '">Ilość</th><th class="is-num p31-c-num' + unit + '">Cena jedn.</th><th class="is-num p31-c-num">Przychód</th>' +
      (fin ? '<th class="is-num p31-c-num' + unit + '">Koszt jedn.</th>' + (ed ? '' : '<th class="is-num">Koszt</th>') + '<th class="is-num p31-c-m">Marża</th>' : '') + (ed ? '<th class="p31-rowact"></th>' : '') + '</tr></thead><tbody>' + o.lines.map(function (l, i) { return lineHtml(l, i, ed, fin); }).join('') + add + '</tbody><tfoot data-p31-foot>' + footHtml(o, ed) + '</tfoot></table></div>';
    var state = ed ? '<div class="pj-box p31-draft"><div class="pj-box-title">' + icon('edit') + (stateOf(o) === 'odrzucona' ? 'Budżet odrzucony: popraw kalkulację i wyślij ponownie' : 'Wersja robocza: edytujesz ją wprost w tabeli') + '</div>' +
        '<div class="pj-box-text">Zmiany zapisują się od razu, a wartość szansy idzie za kalkulacją. Gotową wersję wyślij do akceptacji budżetu; zatwierdza ' + esc(D.person(superior(o)).name) + ' (przełożony ze struktury).</div>' +
        '<div class="pj-box-acts"><button class="btn btn-sm btn-primary" type="button" data-p31-request="' + o.id + '"' + (o.lines.length ? '' : ' aria-disabled="true" data-tip="Dodaj przynajmniej jedną pozycję"') + '>' + icon('send') + 'Poproś o akceptację budżetu</button></div></div>'
      : isLatest(o) ? '<div class="pj-muted p31-note">' + icon('lock') + 'Ta wersja wyszła z edycji (' + esc(stateOf(o) === 'czeka' ? 'czeka na akceptację budżetu' : stateOf(o)) + '). ' + (stateOf(o) === 'czeka' ? 'Możesz wycofać wniosek i edytować tę wersję albo zrobić nową. <button class="pj-link" type="button" data-p31-withdraw="' + o.id + '">Wycofaj i edytuj</button> · ' : 'Zmiany wprowadza nowa wersja. ') + '<button class="pj-link" type="button" data-p31-newver="' + d.id + '">Utwórz v' + (d.offers.length + 1) + ' z tej kalkulacji</button></div>' : '';
    return '<div class="p31-pane">' + head(o) + procBar(o) + decisionBox(o) + state + '<div class="pj-kpis p31-kpis" data-p31-kpis>' + kpisHtml(o) + '</div>' + (fin ? '' : finLock()) +
      '<section><div class="pj-sec-title">' + icon('table') + 'Kalkulacja' + (fin ? '' : ' (ceny)') + (ed ? '<span class="pj-spacer"></span><span class="p31-hint">Tab przechodzi między polami, Enter schodzi wiersz niżej</span>' : '') + '</div>' + table + '</section>' +
      (o.changes ? '<div class="pj-muted p31-note">' + icon('diff') + 'Zmiany względem poprzedniej wersji: ' + esc(o.changes) + '. <button class="pj-link" type="button" data-p31-view="porownanie">Porównaj</button></div>' : '') + '</div>';
  }
  // totals follow every keystroke without redrawing the inputs, so the cursor stays where it is
  function refreshTotals(o) {
    body.querySelector('[data-p31-kpis]').innerHTML = kpisHtml(o);
    body.querySelector('[data-p31-foot]').innerHTML = footHtml(o, true);
    body.querySelector('.p31-side').innerHTML = sideHtml(o);
    PJ.hydrate(body.querySelector('.p31-side'));
  }
  function addLine(src) {
    var o = sel();
    o.lines.push({ what: src.what, qty: 1, unit: src.unit || 'szt.', cost: src.cost || 0, price: src.price || 0 });
    recalc(o); render();
    // a line typed by hand has no price yet, a line of the price list most often needs its quantity
    var row = body.querySelector('[data-p31-row="' + (o.lines.length - 1) + '"]'), f = row && row.querySelector('[data-f="' + (src.price ? 'qty' : 'price') + '"]');
    if (f) { f.focus(); f.select(); }
  }
  var sug = [], sugAt = 0;
  function suggest(input) {
    var q = PJ.fold(input.value.trim()), box = body.querySelector('[data-p31-sug]');
    sug = q ? D.priceList.filter(function (p) { return PJ.fold(p.what + ' ' + p.cat).indexOf(q) >= 0; }).slice(0, 6) : [];
    sugAt = 0;
    box.hidden = !q;
    box.innerHTML = sug.map(function (p, i) { return '<button type="button" role="option" class="p31-sug-item' + (i ? '' : ' is-on') + '" data-p31-pick="' + p.id + '"><span class="cell-2"><span class="cell-title">' + esc(p.what) + '</span><span class="cell-sub">' + esc(p.cat) + ' · ' + esc(p.unit) + '</span></span><b>' + money(p.price) + '</b></button>'; }).join('') +
      (q ? '<div class="p31-sug-free">' + icon('enter') + (sug.length ? 'Enter dodaje zaznaczoną pozycję z cennika · Shift+Enter dodaje „' + esc(input.value.trim()) + '” jako własną' : 'Enter dodaje „' + esc(input.value.trim()) + '” jako własną pozycję') + '</div>' : '');
  }
  function priceListWindow() {
    var o = sel(), fin = canFinance(), cats = D.priceList.map(function (p) { return p.cat; }).filter(function (c, i, a) { return a.indexOf(c) === i; }), cat = '', q = '', added = {};
    var w = PJ.window({ title: 'Cennik', icon: 'list', size: 'lg',
      body: '<div class="p31-pl-bar"><label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p31-plq placeholder="Szukaj w cenniku" aria-label="Szukaj w cenniku" autocomplete="off" autofocus></label>' +
        '<div class="p31-pl-cats" role="group" aria-label="Kategoria"><button type="button" class="pj-fchip is-on" data-p31-plcat="">Wszystko</button>' + cats.map(function (c) { return '<button type="button" class="pj-fchip" data-p31-plcat="' + esc(c) + '">' + esc(c) + '</button>'; }).join('') + '</div></div><div class="p31-pl-list" data-p31-pll></div>',
      foot: '<span class="p31-foot-note" data-p31-pln></span><span class="pj-spacer"></span><button class="btn btn-primary" type="button" data-window-close>Gotowe</button>' });
    function list() {
      var f = PJ.fold(q), rows = D.priceList.filter(function (p) { return (!cat || p.cat === cat) && (!f || PJ.fold(p.what + ' ' + p.cat).indexOf(f) >= 0); });
      w.el.querySelector('[data-p31-pll]').innerHTML = rows.map(function (p) {
        return '<button type="button" class="p31-pl-row' + (added[p.id] ? ' is-added' : '') + '" data-p31-pladd="' + p.id + '"><span class="cell-2"><span class="cell-title">' + esc(p.what) + '</span><span class="cell-sub">' + esc(p.cat) + ' · za ' + esc(p.unit) + (fin ? ' · koszt ' + money(p.cost) : '') + '</span></span>' +
          '<b>' + money(p.price) + '</b><span class="p31-pl-add">' + (added[p.id] ? icon('check') + 'w ofercie ×' + added[p.id] : icon('plus') + 'Dodaj') + '</span></button>';
      }).join('') || '<div class="pj-empty">' + icon('search') + '<b>Nic nie pasuje</b><span>Pozycję spoza cennika wpiszesz ręcznie w tabeli oferty.</span></div>';
      var n = Object.keys(added).reduce(function (a, k) { return a + added[k]; }, 0);
      w.el.querySelector('[data-p31-pln]').textContent = n ? 'Dodano ' + n + ' ' + PJ.plural(n, 'pozycję', 'pozycje', 'pozycji') + ' · oferta ' + money(o.revenue) : 'Klik dodaje pozycję z ilością 1; ilość i cenę zmienisz w tabeli.';
    }
    w.el.addEventListener('input', function (e) { if (e.target.matches('[data-p31-plq]')) { q = e.target.value.trim(); list(); } });
    w.el.addEventListener('click', function (e) {
      var c = e.target.closest('[data-p31-plcat]'), a = e.target.closest('[data-p31-pladd]');
      if (c) { cat = c.getAttribute('data-p31-plcat'); w.el.querySelectorAll('[data-p31-plcat]').forEach(function (x) { x.classList.toggle('is-on', x === c); }); list(); }
      if (a) { var p = D.priceList.filter(function (x) { return x.id === a.getAttribute('data-p31-pladd'); })[0]; o.lines.push({ what: p.what, qty: 1, unit: p.unit, cost: p.cost, price: p.price }); added[p.id] = (added[p.id] || 0) + 1; recalc(o); render(); list(); }
    });
    list();
  }
  function newVersion(dealId) {
    var d = D.deal(dealId), base = d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null, was = { selId: selId, mode: mode, value: d.value, weighted: d.weighted };
    var o = D.addOffer(dealId, base, me().id);
    D.putOffer(o); D.patchDeal(dealId, { offers: d.offers });
    selId = o.id; mode = 'karta'; view = 'kalkulacja';
    render();
    toast((base ? 'Wersja ' + o.version + ' z kalkulacji ' + base.version : 'Pierwsza oferta szansy „' + d.title + '”') + ': wersja robocza, edytujesz ją w tabeli', { undo: function () { D.removeOffer(o.id); D.patchDeal(d.id, { value: was.value, weighted: was.weighted }); selId = was.selId; mode = was.mode; render(); } });
    var f = body.querySelector('[data-p31-add]');
    if (f && !base) f.focus();
  }
  function requestApproval(oid) {
    var o = D.offer(oid), prev = { state: o.state, approval: o.approval, decision: decisions[oid] };
    o.approval = { proc: PROC.name, approver: superior(o), state: 'czeka', since: nowIso() };
    o.state = 'czeka na akceptację budżetu';
    delete decisions[oid];
    D.putOffer(o);
    render();
    toast('Wysłano do akceptacji budżetu: ' + D.person(o.approval.approver).name + ' dostanie wniosek w Skrzynce', { icon: 'send', undo: function () { o.state = prev.state; o.approval = prev.approval; if (prev.decision) decisions[oid] = prev.decision; D.putOffer(o); render(); } });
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
    if (!a) return '<div class="p31-pane">' + head(o) + '<div class="pj-empty">' + icon('diff') + '<b>Jedna wersja</b><span>Porównanie pokaże się, gdy powstanie kolejna wersja oferty.</span></div></div>';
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
      '<section><div class="pj-sec-title">' + icon('diff') + esc(a.version) + ' (' + F.date(a.date) + ') → ' + esc(b.version) + ' (' + F.date(b.date) + ')</div><div class="p31-tablewrap"><table class="pj-matrix p31-calc p31-cmp"><thead><tr><th>Pozycja</th><th class="is-num p31-opt">' + esc(a.version) + '</th><th class="is-num">' + esc(b.version) + '</th><th class="is-num">Zmiana przychodu</th>' + (fin ? '<th class="is-num p31-opt">Zmiana kosztu</th>' : '') + '</tr></thead><tbody>' + rows + '</tbody></table></div></section></div>';
  }
  function cmpTile(label, va, vb, dl) { return '<div class="p31-cmp-tile"><span class="pj-kpi-label">' + esc(label) + '</span><span class="p31-cmp-v"><span class="pj-muted">' + va + '</span>' + icon('arrow-r') + '<b>' + vb + '</b></span>' + dl + '</div>'; }
  var TEMPLATES = [['oferta-v3', 'Oferta handlowa Solutio (v3)'], ['oferta-en', 'Commercial offer Solutio (EN)'], ['oferta-prosta', 'Oferta skrócona (1 strona)']];
  var tpl = 'oferta-v3';
  function pdfItem(o) { return o.file || null; }
  function pdfHtml(o) {
    var d = dealOf(o), comp = D.company(d.company), it = pdfItem(o), signer = D.person(o.author);
    var ppl = (d.people || []).map(function (x) { return D.entity(x[0]); }).filter(Boolean);
    var page1 = '<div class="p31-paper"><div class="p31-p-head"><b>Solutio sp. z o.o.</b><span>Oferta ' + esc(o.version) + ' · ' + F.date(o.date) + '.2026</span></div><h4>' + esc(d.title.replace(/^[^-]+- /, '').replace(/^./, function (c) { return c.toUpperCase(); })) + '</h4>' +
      '<p>Zamawiający: ' + esc(comp.name) + ', NIP ' + esc(comp.nip) + '</p>' + (ppl.length ? '<p>Do: ' + esc(ppl.map(function (x) { return x.name + ', ' + x.title; }).join('; ')) + '</p>' : '') +
      '<table class="p31-p-table"><thead><tr><th>Pozycja</th><th>Ilość</th><th>Cena netto</th><th>Wartość netto</th></tr></thead><tbody>' + o.lines.map(function (l) { return '<tr><td>' + esc(l.what) + '</td><td>' + F.int(l.qty) + ' ' + esc(l.unit) + '</td><td>' + money(l.price) + '</td><td>' + money(lineRev(l)) + '</td></tr>'; }).join('') +
      '</tbody><tfoot><tr><td colspan="3">Razem netto</td><td>' + money(o.revenue) + '</td></tr></tfoot></table>' +
      '<p class="p31-p-small">Ważność oferty: 30 dni.' + (comp.contract ? ' Utrzymanie w planie Standard 8x5 według umowy ' + esc(comp.contract) + '.' : '') + ' Ceny nie zawierają VAT.</p><div class="p31-p-sign">' + esc(signer.name) + '<span>' + esc(signer.functions[0]) + ', Solutio sp. z o.o.</span></div></div>';
    return '<div class="p31-pane p31-pdf"><div class="p31-pdf-side">' + head(o) +
      '<div class="pj-form p31-pdf-form"><label for="p31-tpl">Szablon</label><select class="select" id="p31-tpl" data-p31-tpl>' + TEMPLATES.map(function (t) { return '<option value="' + t[0] + '"' + (t[0] === tpl ? ' selected' : '') + '>' + esc(t[1]) + '</option>'; }).join('') + '</select>' +
      '<label>Zawartość</label><span class="p31-pdf-what">pozycje i ceny, warunki, osoby klienta z szansy; <b>bez kosztów i marży</b></span>' +
      '<label>Plik</label><span>' + (it ? esc(it.name) + ' <span class="pj-muted">w usłudze Plików · ' + F.bytes(it.bytes) + '</span>' : '<span class="pj-muted">jeszcze nie wygenerowany</span>') + '</span></div>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p31-pdf="' + o.id + '">' + icon('refresh') + 'Generuj z szablonu</button><button class="btn btn-sm" type="button" data-p31-download="' + o.id + '">' + icon('download') + 'Pobierz PDF</button></div>' +
      '<div class="pj-muted p31-note">' + icon('info') + 'PDF renderuje usługa Plików z szablonu organizacji; plik dostaje jeden identyfikator i powiązanie z szansą.</div></div>' +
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
      menu: function () { return [{ label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href, 'Link skopiowany'); } }]; },
      tabs: [{ id: 'szczegoly', label: 'Szczegóły', render: function () {
        return '<dl class="pj-props"><dt>Rodzaj</dt><dd>' + esc(TYPE_LABEL[a.type]) + (a.dir ? ' · ' + (a.dir === 'out' ? 'wychodzący' : 'przychodzący') : '') + '</dd><dt>Kiedy</dt><dd>' + F.dt(a.at) + '</dd>' +
          (who ? '<dt>Osoba klienta</dt><dd><span class="pj-link" data-peek="' + esc(a.who) + '" tabindex="0">' + esc(who.name) + '</span></dd>' : '') + (a.by ? '<dt>Prowadzi</dt><dd>' + PJ.who(a.by) + '</dd>' : '') +
          (a.ref ? '<dt>Dotyczy</dt><dd>' + esc((PJ.entityInfo(a.ref) || { title: a.ref }).title) + '</dd>' : '') + (a.note ? '<dt>Notatka</dt><dd>' + esc(a.note) + '</dd>' : '') + '</dl>' +
          (a.attach ? '<div class="pj-box"><div class="pj-box-title">' + icon('file-pdf') + esc(a.attach) + '</div><div class="pj-box-text">załącznik wiadomości (usługa Plików)</div></div>' : '') +
          '<div class="pj-muted p31-note">Aktywność należy do usługi Aktywności; widać ją w osi szansy i karcie firmy.</div>';
      } }] });
  }
  function approvalCtx(oid) {
    var o = D.offer(oid), ap = approver(o), author = D.person(o.author), dc = decisions[o.id];
    var hist = [[o.date, 'Kalkulacja ' + o.version + ' zapisana', o.author], [o.approval.since, 'Wniosek o akceptację budżetu: ' + money(o.revenue), o.author], [remindAt(o), 'Przypomnienie dla: ' + ap.name + ' (Skrzynka i e-mail z odnośnikiem do aplikacji)', null]];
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
  function openDiagram(o) { var due = dealOf(o).next && dealOf(o).next.ref === 'offer:' + o.id ? dealOf(o).next.due : null; PJ.procDiagram(PROC.id, stepOf(o), { deadline: PROC.steps.filter(function (s) { return s.id === stepOf(o); })[0].label + (stepOf(o) === 'akceptacja' ? ' · ' + approver(o).initials + (due ? ' · termin ' + F.date(due) : '') : '') }); }
  function nowIso() { return D.NOW; }
  function decide(oid, state, note) {
    var prev = decisions[oid], offer = D.offer(oid), was = { state: offer.state, approval: offer.approval };
    decisions[oid] = { state: state, by: me().id, at: nowIso(), note: note || '' };
    // the decision is written to the offer itself so the card of the deal and the board see the accepted budget on other screens
    offer.state = state; offer.approval = Object.assign({}, offer.approval, { state: state });
    D.putOffer(offer);
    render(); refreshApproval(oid);
    toast((state === 'zaakceptowana' ? 'Zaakceptowano budżet oferty ' : 'Odrzucono budżet oferty ') + D.offer(oid).version + ' · ' + money(D.offer(oid).revenue) + (state === 'zaakceptowana' ? '. Handlowiec może wysłać ofertę.' : ''), { undo: function () { if (prev) decisions[oid] = prev; else delete decisions[oid]; offer.state = was.state; offer.approval = was.approval; D.putOffer(offer); render(); refreshApproval(oid); } });
  }
  function refreshApproval(oid) { var t = doc.querySelector('.pj-ctx-title'); if (t && /Akceptacja budżetu/.test(t.textContent)) approvalCtx(oid); }
  function reasonWindow(oid, kind) {
    var o = D.offer(oid), changes = kind === 'zmiany';
    var w = PJ.window({ title: (changes ? 'Poproś o zmiany: oferta ' : 'Odrzuć budżet: oferta ') + o.version, icon: changes ? 'edit' : 'x-circle', size: 'sm',
      body: '<p>' + (changes ? 'Kalkulacja wraca do autora (' + esc(D.person(o.author).name) + ') z Twoim komentarzem; po poprawce wniosek przyjdzie ponownie.' : 'Odrzucenie kończy wniosek; handlowiec przygotowuje nową wersję.') + '</p>' +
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
        '<div class="pj-box p31-actnote"><div class="pj-box-title">' + icon('activity') + 'Wysyłka zapisze się jako aktywność</div><div class="pj-box-text">E-mail wychodzący z załącznikiem trafi do osi szansy' + ' i karty firmy (usługa Aktywności). Zaplanowany krok „Wysłać ofertę ' + esc(o.version) + ' po akceptacji budżetu” zostanie oznaczony jako wykonany.</div></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p31-send-go>' + icon('send') + 'Wyślij</button>' });
    w.el.querySelector('[data-p31-send-go]').addEventListener('click', function () {
      var to = D.person(w.el.querySelector('#p31-to').value), subj = w.el.querySelector('#p31-subj').value.trim() || 'Oferta ' + o.version;
      var act = { id: 'p31-sent-' + (sent.length + 1), kind: 'activity', type: 'email', deal: d.id, company: d.company, at: nowIso(), who: 'person:' + to.id, by: me().id, dir: 'out', title: subj, ref: 'offer:' + o.id, state: 'wykonana', attach: it ? it.name : null };
      sent.push(act);
      var step = D.activities.filter(function (x) { return x.ref === 'offer:' + o.id && x.state === 'zaplanowana'; })[0];
      if (step) actState[step.id] = 'wykonana';
      w.close(); render();
      toast('Oferta wysłana (do: ' + to.name + ') · zapisano jako aktywność e-mail w osi szansy', { icon: 'mail', action: { label: 'Pokaż', run: function () { activityCtx(act.id); } } });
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
      { label: 'Nowa wersja z aktualnej kalkulacji', icon: 'copy', run: function () { newVersion(o.deal); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?oferta=' + o.id, 'Link do oferty skopiowany'); } }
    ];
  });
  PJ.registerMenu('p31-new', function () {
    var open = D.deals.filter(PJ.sales.inScope).filter(PJ.sales.isOpen);
    return [{ header: 'Oferta powstaje przy szansie' }].concat(open.map(function (d) { return { label: d.title, icon: 'trending-up', end: d.offers.length ? 'nowa v' + (d.offers.length + 1) : 'pierwsza', run: function () { newVersion(d.id); } }; }));
  });
  PJ.registerMenu('p31-deal', function () {
    return [{ header: 'Szanse z ofertami' }].concat(dealsWithOffers().map(function (d) { var o = sel(); return { label: d.title, icon: 'trending-up', checked: o && o.deal === d.id, run: function () { selId = d.offers[d.offers.length - 1]; render(); } }; }))
      .concat([{ sep: true }, { label: 'Karta szansy', icon: 'trending-up', href: 'p37-szansa.html?szansa=' + sel().deal }]);
  });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if (t.closest('[data-p31-list]')) { mode = 'lista'; PJ.ctx(null); render(); return; }
    if ((n = t.closest('[data-p31-view]'))) { view = n.getAttribute('data-p31-view'); render(); return; }
    if ((n = t.closest('[data-p31-approve]'))) { decide(n.getAttribute('data-p31-approve'), 'zaakceptowana'); return; }
    if ((n = t.closest('[data-p31-reject]'))) { reasonWindow(n.getAttribute('data-p31-reject'), 'odrzuc'); return; }
    if ((n = t.closest('[data-p31-changes]'))) { reasonWindow(n.getAttribute('data-p31-changes'), 'zmiany'); return; }
    if ((n = t.closest('[data-p31-remind]'))) { remind(D.offer(n.getAttribute('data-p31-remind'))); return; }
    if ((n = t.closest('[data-p31-approval]'))) { approvalCtx(n.getAttribute('data-p31-approval')); return; }
    if ((n = t.closest('[data-p31-send]'))) { sendWindow(n.getAttribute('data-p31-send')); return; }
    if ((n = t.closest('[data-p31-newver]'))) { newVersion(n.getAttribute('data-p31-newver')); return; }
    if ((n = t.closest('[data-p31-withdraw]'))) {
      var wo = D.offer(n.getAttribute('data-p31-withdraw')), prev = { state: wo.state, approval: wo.approval };
      wo.approval = null; wo.state = 'robocza'; view = 'kalkulacja';
      PJ.ctx(null); render();
      toast('Wniosek o akceptację wycofany: oferta ' + wo.version + ' jest znów wersją roboczą', { undo: function () { wo.state = prev.state; wo.approval = prev.approval; render(); } });
      return;
    }
    if ((n = t.closest('[data-p31-request]'))) { requestApproval(n.getAttribute('data-p31-request')); return; }
    if (t.closest('[data-p31-pricelist]')) { priceListWindow(); return; }
    if ((n = t.closest('[data-p31-pick]'))) { addLine(D.priceList.filter(function (p) { return p.id === n.getAttribute('data-p31-pick'); })[0]); return; }
    if ((n = t.closest('[data-p31-del]'))) {
      var eo = sel(), at = +n.getAttribute('data-p31-del'), gone = eo.lines.splice(at, 1)[0];
      recalc(eo); render();
      toast('Usunięto pozycję: ' + gone.what, { undo: function () { eo.lines.splice(at, 0, gone); recalc(eo); render(); } });
      return;
    }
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
  bar.addEventListener('input', function (e) { if (table && e.target.matches('[data-p31-search]')) table.setSearch(e.target.value.trim()); });
  body.addEventListener('input', function (e) {
    var t = e.target, row = t.closest && t.closest('[data-p31-row]');
    if (t.matches('[data-p31-add]')) { suggest(t); return; }
    if (!row || !t.matches('.p31-in')) return;
    var o = sel(), l = o.lines[+row.getAttribute('data-p31-row')], field = t.getAttribute('data-f');
    l[field] = t.type === 'number' ? Math.max(0, +t.value || 0) : t.value;
    recalc(o);
    row.querySelector('[data-p31-c="rev"]').textContent = money(lineRev(l));
    if (canFinance()) row.querySelector('[data-p31-c="m"]').innerHTML = marginBar(lineMargin(l));
    refreshTotals(o);
  });
  body.addEventListener('keydown', function (e) {
    var t = e.target;
    if (t.matches && t.matches('[data-p31-add]')) {
      var items = body.querySelectorAll('.p31-sug-item');
      if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && items.length) { e.preventDefault(); sugAt = (sugAt + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length; items.forEach(function (x, i) { x.classList.toggle('is-on', i === sugAt); }); }
      else if (e.key === 'Enter' && t.value.trim()) { e.preventDefault(); addLine(sug.length && !e.shiftKey ? sug[sugAt] : { what: t.value.trim() }); }
      else if (e.key === 'Escape') { t.value = ''; suggest(t); }
      return;
    }
    // Enter in a line goes to the same field of the next line, from the last line to the field that adds one
    if (e.key === 'Enter' && t.matches && t.matches('[data-p31-row] .p31-in')) {
      e.preventDefault();
      var nx = body.querySelector('[data-p31-row="' + (+t.closest('[data-p31-row]').getAttribute('data-p31-row') + 1) + '"] [data-f="' + t.getAttribute('data-f') + '"]') || body.querySelector('[data-p31-add]');
      nx.focus(); if (nx.select) nx.select();
    }
  });
  body.addEventListener('change', function (e) { if (e.target.matches('[data-p31-tpl]')) { tpl = e.target.value; render(); } });
  function markScene() {
    var s = mode === 'lista' ? 'lista' : ['akceptacja', 'wysylka', 'bez-finansow'].indexOf(sc.scene) >= 0 ? sc.scene : view === 'porownanie' ? 'porownanie' : view === 'pdf' ? 'pdf' : 'domyslna';
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === s); });
  }

  // =============================================================================
  // Scenes
  // =============================================================================
  var deals = dealsWithOffers();
  var deep = sc.param('oferta');
  if (deep && D.offer(deep) && deals.some(function (d) { return d.id === D.offer(deep).deal; })) selId = deep;
  else if (deals.length) selId = deals[0].offers[deals[0].offers.length - 1];
  if (sc.scene === 'lista' && !deep) mode = 'lista';
  // ?nowa=<deal id>: the way in from the deal card - a new draft version for that deal
  var fresh = sc.param('nowa') && D.deal(sc.param('nowa'));
  if (sc.scene === 'wysylka' && selId) decisions[selId] = { state: 'zaakceptowana', by: 'mk', at: '2026-12-03T09:12', note: '' };
  render();
  if (fresh && PJ.sales.inScope(fresh)) newVersion(fresh.id);
  if (sc.scene === 'wysylka' && selId) sendWindow(selId);
  if (sc.scene === 'akceptacja' && selId) approvalCtx(selId);
})();
