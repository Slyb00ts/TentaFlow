// ===== File: p30.js - P30 Szanse: deals of the Sprzedaż application (board of stages or list), weighted value, deal panel, the way to the deal card (P37) =====
// Deals, offers and activities are PJ_DATA (D.deals, D.offers, D.activities): the module shows them and never copies them. Every change
// (stage, next step, new deal) is an action of Sprzedaż: it is applied to a local overlay and confirmed by a toast with "Cofnij".
// Scenes: domyslna (board) | lista | szansa (panel of "Szpital - moduł BMS 2027") | przekaz (the client accepted the offer, panel open
// with the "Przekaż do projektu" button) | energetyka (the renewal deal of Energetyka Centrum and its 90-day signal).
// Deep link: ?szansa=<deal id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document, CS = window.CASE;
  var sc = PJ.scene();

  var bar = doc.querySelector('[data-p30="toolbar"]'), body = doc.querySelector('[data-p30="body"]');

  // =============================================================================
  // Model: every deal of the organisation plus the local overlay of actions taken here. A deal may point to a project.
  // =============================================================================
  var STAGES = PJ.sales.STAGES.map(function (s) { return [s.id, s.label]; });
  var STAGE = {};
  STAGES.forEach(function (s, i) { STAGE[s[0]] = { label: s[1], i: i }; });
  // functions of the role catalogue (Struktura organizacyjna → Katalog ról) offered for project members
  // functions with access to finances see margin and calculation (założenia 22.5)
  var FIN = D.financeFunctions;
  var ov = {};       // deal id -> {stage, approved, next: {what, due}, lostWhy}
  var view = PJ.ui.get('view', 'tablica');
  if (sc.scene === 'lista') view = 'lista';
  else if (['domyslna', 'szansa', 'przekaz', 'energetyka'].indexOf(sc.scene) >= 0) view = 'tablica';
  var query = '', activeId = null, table = null;

  function money(n) { return F.int(n) + ' zł'; }
  function pct(n) { return String(n).replace('.', ',') + '%'; }
  function toast(t, o) { return PJ.toast(t, o); }
  function appOn() { return !!D.apps['Sprzedaż']; }
  function canFinance() { var me = PJ.me(); return !!me && (me.functions || []).some(function (f) { return FIN.indexOf(f) >= 0; }); }
  function raw(id) { return D.deal(id) || null; }
  function lastOffer(d) { return d.offers && d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null; }
  // the shown deal: data of Sprzedaż with the overlay of actions taken here
  function dv(d) {
    var o = ov[d.id] || {}, stage = o.stage || d.stage, off = lastOffer(d);
    var prob = stage === 'wygrana' ? 100 : stage === 'przegrana' ? 0 : d.probability;
    return { id: d.id, d: d, stage: stage, prob: prob, weighted: Math.round(d.value * prob / 100), offer: off, pending: !!off && off.state === 'czeka na zgodę',
      next: d.next, lostWhy: o.lostWhy || d.lostWhy || null };
  }
  function dealsHere() { return D.deals.filter(PJ.sales.inScope).map(dv); }
  function open(v) { return v.stage !== 'wygrana' && v.stage !== 'przegrana'; }
  function companyName(ref) { var c = D.company(ref); return c ? c.name : ref; }
  function companyShort(ref) { var c = D.company(ref); return c ? c.short : ref; }
  var stageChip = PJ.sales.chip;
  function cardUrl(id) { return 'p37-szansa.html?szansa=' + id + '&jako=' + D.me; }
  function activityOf(ref) { return ref && ref.indexOf('activity:') === 0 ? D.entity(ref) : null; }

  // =============================================================================
  // Toolbar and body
  // =============================================================================
  function toolbar() {
    var list = dealsHere(), openList = list.filter(open);
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok">' +
      [['tablica', 'Tablica', 'board'], ['lista', 'Lista', 'list']].map(function (v) { return '<button type="button" data-p30-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p30-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      PJ.sales.pickerHtml() + '<span class="pj-toolbar-meta p30-meta">' + openList.length + ' ' + PJ.plural(openList.length, 'otwarta', 'otwarte', 'otwartych') + ' · ważona <b>' + money(openList.reduce(function (a, v) { return a + v.weighted; }, 0)) + '</b></span>' +
      '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p30-search placeholder="Szukaj szansy" aria-label="Szukaj szansy" autocomplete="off" spellcheck="false" value="' + esc(query) + '"></label>' +
      '<span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-primary" type="button" data-p30-new' + (appOn() ? '' : ' aria-disabled="true" data-tip="Wymaga aplikacji Sprzedaż"') + '>' + icon('plus') + '<span class="pj-btn-text">Nowa szansa</span></button>';
  }
  PJ.sales.onChange = function () { render(); };
  function render() {
    toolbar();
    if (!appOn()) {
      body.innerHTML = '<div class="pj-empty">' + icon('lock') + '<b>Wymaga aplikacji Sprzedaż</b><span>Szanse są danymi Sprzedaży. Bez tej aplikacji moduł jest przygaszony.</span></div>';
      return;
    }
    var list = dealsHere();
    body.innerHTML = '<div class="p30-wrap">' + headHtml(list) + '<div class="p30-main" data-p30="main"></div></div>';
    var main = body.querySelector('[data-p30="main"]');
    if (!list.length) { main.innerHTML = emptyHtml(); table = null; return; }
    if (view === 'lista') renderList(main, list); else renderBoard(main, list);
    PJ.hydrate(body);
  }
  function emptyHtml() {
    return '<div class="pj-empty">' + icon('trending-up') + '<b>Brak szans</b><span>Szansa zaczyna się od firmy z Kontaktów; projekt powstaje dopiero po wygranej albo niezależnie od niej.</span>' +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p30-new>' + icon('plus') + 'Nowa szansa</button></div></div>';
  }
  // KPIs: count, value, weighted value, nearest close; the signal that started a deal (renewal, end of support) under them
  function headHtml(list) {
    var o = list.filter(open), val = o.reduce(function (a, v) { return a + v.d.value; }, 0), w = o.reduce(function (a, v) { return a + v.weighted; }, 0);
    var nearest = o.slice().sort(function (a, b) { return a.d.close < b.d.close ? -1 : 1; })[0];
    var yearly = o.length === 1 && !!o[0].d.valueNote;
    if (!list.length) return '';
    var kpis = '<div class="pj-kpis p30-kpis">' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('trending-up') + 'Otwarte szanse</span><span class="pj-kpi-value">' + o.length + '</span><span class="pj-kpi-sub">z ' + list.length + ' wszystkich szans</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('wallet') + 'Wartość</span><span class="pj-kpi-value">' + F.int(val) + ' <small>zł' + (yearly ? '/rok' : '') + '</small></span><span class="pj-kpi-sub">' + (yearly ? 'odnowienie liczone rocznie' : 'suma wartości otwartych szans') + '</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('target') + 'Wartość ważona</span><span class="pj-kpi-value">' + F.int(w) + ' <small>zł</small></span><span class="pj-kpi-sub">wartość × prawdopodobieństwo</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('calendar') + 'Najbliższe zamknięcie</span><span class="pj-kpi-value">' + (nearest ? F.date(nearest.d.close) : '-') + '</span><span class="pj-kpi-sub">' + (nearest ? esc(nearest.d.title) : 'brak otwartych') + '</span></div></div>';
    // several signals fold to one line each, so the board keeps its height; the full story stays in the panel of the deal
    var sigs = list.filter(function (v) { return v.d.signal && open(v); });
    return '<div class="p30-head' + (sigs.length > 1 ? ' is-compact' : '') + '">' + kpis + sigs.map(signalHtml).join('') + '</div>';
  }
  function signalHtml(v) {
    var d = v.d, ct = D.contracts.filter(function (c) { return c.commercial && c.commercial.deal === 'deal:' + d.id; })[0];
    var impl = ct && ct.implementation, info = ct ? PJ.entityInfo('contract:' + ct.id) : null;
    return '<div class="pj-box p30-signal"><div class="pj-box-title">' + icon('bell') + 'Skąd ta szansa: ' + esc(d.signal) + '</div><div class="pj-box-text">' +
      (ct ? 'Umowa <button class="pj-link" type="button" data-peek="contract:' + ct.id + '" data-p30-contract="' + ct.id + '">' + esc(ct.id) + '</button> (' + esc(ct.typeLabel) + ', ' + esc(ct.commercial.period) + ')' +
        (impl ? ': część wdrożeniowa z ' + esc(impl.annex) + ', go-live ' + F.date(impl.golive) + ' w podprojekcie ' + esc(D.project(impl.project).name) : '') + '. Z tego sygnału powstała szansa „' + esc(d.title) + '”; wygrana będzie aneksem tej samej umowy.'
        : d.project ? 'Sygnał Sprzedaży powiązany z projektem ' + esc(D.project(d.project).fullName) + '.' : 'Sygnał Sprzedaży.') +
      '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p30-open="' + d.id + '">' + icon('panel-right') + 'Pokaż szansę</button>' + (info && info.screen ? '<a class="btn btn-sm" href="' + info.screen + '">' + icon('contract') + 'Umowa w Umowach i SLA</a>' : '') + '</div></div>';
  }

  // ----- Board: six stage columns; cards are dragged between stages (the stage changes in Sprzedaż) -----
  function matches(v) { if (!query) return true; var q = PJ.fold(query); return PJ.fold(v.d.title + ' ' + companyName(v.d.company)).indexOf(q) >= 0; }
  function renderBoard(main, list) {
    table = null;
    var cols = STAGES.map(function (s) { var col = list.filter(function (v) { return v.stage === s[0] && matches(v); }); return { s: s, col: col, sum: col.reduce(function (a, v) { return a + v.d.value; }, 0) }; });
    var top = Math.max.apply(null, cols.map(function (c) { return c.sum; })) || 1;
    main.innerHTML = '<div class="p30-board" role="list" aria-label="Etapy szans">' + cols.map(function (c) {
      var s = c.s, col = c.col, sum = c.sum;
      return '<section class="p30-col' + (col.length ? ' has-cards' : '') + '" data-stage="' + s[0] + '" role="listitem" aria-label="' + esc(s[1]) + '"><header class="p30-col-head"><b>' + esc(s[1]) + '</b><span class="pj-panel-count">' + col.length + '</span><span class="pj-spacer"></span><span class="p30-col-sum">' + (col.length ? F.int(sum) + ' zł' : '') + '</span><i class="p30-col-bar" style="--w:' + (sum / top).toFixed(3) + '"></i></header>' +
        '<div class="p30-col-body">' + (col.length ? col.map(cardHtml).join('') : '<div class="p30-col-empty">' + (s[0] === 'wygrana' ? 'Po wygranej „Przekaż do projektu” zamraża przyjętą ofertę jako budżet bazowy' : s[0] === 'przegrana' ? 'Przegrane zostają z powodem w historii firmy' : 'Brak szans na tym etapie') + '</div>') + '</div></section>';
    }).join('') + '</div>';
  }
  function cardHtml(v) {
    var d = v.d, off = v.offer, act = activityOf(v.next && v.next.ref);
    var offerLine = off ? '<span class="p30-offer' + (v.pending ? ' is-wait' : '') + '">' + icon('file-text') + 'oferta ' + esc(off.version) + ' · ' + esc(CS.offerSt(off)[1]) + '</span>' : '';
    return '<article class="pj-card p30-card' + (activeId === d.id ? ' is-active' : '') + '" data-stage="' + v.stage + '" draggable="true" tabindex="0" data-p30-deal="' + d.id + '" aria-label="' + esc(d.title) + '">' +
      '<div class="pj-card-top">' + icon('building') + '<span class="p30-co"' + ' data-peek="' + esc(d.company) + '"' + '>' + esc(companyShort(d.company)) + '</span><span class="pj-spacer"></span><span class="p30-close" data-tip="Planowane zamknięcie">' + icon('calendar') + F.date(d.close) + '</span></div>' +
      '<div class="pj-card-title">' + esc(d.title) + '</div>' +
      '<div class="p30-val"><b>' + F.int(d.value) + '</b> zł' + (d.valueNote ? '<span class="pj-muted">/rok</span>' : '') + '<span class="pj-spacer"></span><span class="p30-prob" data-tip="Prawdopodobieństwo; ważona ' + esc(money(v.weighted)) + '">' + v.prob + '%</span></div>' +
      offerLine +
      (v.next && open(v) ? '<div class="p30-next">' + icon(act && act.type === 'call' ? 'phone' : act && act.type === 'meeting' ? 'users' : 'check-square') + '<span>' + esc(v.next.what) + '</span><span class="pj-muted">' + F.date(v.next.due) + '</span></div>' : '') +
      '<div class="pj-card-foot">' + PJ.avatar(d.owner, { size: 'sm' }) + '<span class="p30-team">' + (d.team || []).filter(function (t) { return t[0] !== d.owner; }).map(function (t) { return PJ.avatar(t[0], { size: 'sm' }); }).join('') + '</span><span class="pj-spacer"></span>' +
      '<span class="p30-weighted">ważona ' + F.int(v.weighted) + ' zł</span><button class="pj-icon-btn is-sm" type="button" data-menu="p30-deal" data-ref="' + d.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div></article>';
  }

  // ----- List: PJ.table with the same deals -----
  function renderList(main, list) {
    main.innerHTML = '<div class="p30-list"></div>';
    var host = main.firstChild;
    table = PJ.table(host, {
      name: 'szanse', label: 'Szanse', rows: list, id: function (v) { return v.id; },
      columns: [
        { key: 'title', label: 'Szansa', flex: 240, ideal: 320, priority: 1, sort: function (v) { return v.d.title; }, render: function (v) { return '<span class="cell-ico">' + icon('trending-up') + '</span><span class="cell-2"><span class="cell-title">' + esc(v.d.title) + '</span><span class="cell-sub">' + esc(companyName(v.d.company)) + (v.d.signal ? ' · ' + esc(v.d.signal) : '') + '</span></span>'; } },
        { key: 'stage', label: 'Etap', width: 120, priority: 1, sort: function (v) { return STAGE[v.stage].i; }, render: function (v) { return stageChip(v.stage); } },
        { key: 'value', label: 'Wartość', width: 120, align: 'end', priority: 1, sort: function (v) { return v.d.value; }, render: function (v) { return '<span class="pj-num">' + F.int(v.d.value) + ' zł' + (v.d.valueNote ? '/rok' : '') + '</span>'; } },
        { key: 'prob', label: 'Prawd.', width: 76, align: 'end', priority: 2, sort: function (v) { return v.prob; }, render: function (v) { return '<span class="pj-num">' + v.prob + '%</span>'; } },
        { key: 'weighted', label: 'Ważona', width: 116, align: 'end', priority: 2, sort: function (v) { return v.weighted; }, render: function (v) { return '<span class="pj-num">' + F.int(v.weighted) + ' zł</span>'; } },
        { key: 'close', label: 'Zamknięcie', width: 104, priority: 3, sort: function (v) { return v.d.close; }, render: function (v) { return F.date(v.d.close); } },
        { key: 'next', label: 'Następny krok', flex: 180, priority: 4, sort: function (v) { return v.next ? v.next.due : 'z'; }, render: function (v) { return v.next && open(v) ? '<span class="cell-2"><span class="cell-title p30-small">' + esc(v.next.what) + '</span><span class="cell-sub">' + F.date(v.next.due) + '</span></span>' : '<span class="pj-muted">-</span>'; } },
        { key: 'owner', label: 'Właściciel', width: 64, priority: 5, sort: function (v) { return v.d.owner; }, render: function (v) { return PJ.avatar(v.d.owner, { size: 'sm' }); } },
        { key: 'more', label: '', width: 40, priority: 1, sort: false, render: function (v) { return '<button class="pj-icon-btn is-sm" type="button" data-menu="p30-deal" data-ref="' + v.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button>'; } }
      ],
      search: function (v) { return v.d.title + ' ' + companyName(v.d.company); },
      onOpen: function (v) { openDeal(v.id); },
      foot: function (vis) { var o = vis.filter(open); return vis.length + ' ' + PJ.plural(vis.length, 'szansa', 'szanse', 'szans') + ' · wartość otwartych ' + money(o.reduce(function (a, v) { return a + v.d.value; }, 0)) + ' · ważona ' + money(o.reduce(function (a, v) { return a + v.weighted; }, 0)); },
      empty: function () { return '<div class="pj-empty">' + icon('search') + '<b>Nic nie pasuje</b></div>'; }
    });
    if (query) table.setSearch(query);
    if (activeId) table.activate(activeId, { open: false });
  }

  // =============================================================================
  // Deal panel (context); the full card of a deal is its own screen (P37)
  // =============================================================================
  function dealTabs(v) {
    var d = v.d, acts = activitiesOf(d), offs = (d.offers || []).map(function (id) { return D.offer(id); });
    var tabs = [
      { id: 'szczegoly', label: 'Szczegóły', render: function () { return detailsHtml(v); } },
      { id: 'oferty', label: 'Oferty', n: offs.length || null, render: function () { return offersHtml(v, offs); } },
      { id: 'aktywnosci', label: 'Aktywności', n: acts.length || null, render: function () { return activitiesHtml(v, acts); } },
      { id: 'realizacja', label: 'Realizacja', render: function () { return deliveryHtml(v); } }
    ];
    return tabs;
  }
  function activitiesOf(d) {
    return D.activities.filter(function (a) { return a.ref === 'deal:' + d.id || a.deal === d.id || (d.offers || []).some(function (o) { return a.ref === 'offer:' + o; }); })
      .sort(function (a, b) { return a.at < b.at ? 1 : -1; });
  }
  function createProjectButton(v, cls) {
    var why = v.stage !== 'wygrana' ? 'Projekt z szansy powstaje po wygranej' : '';
    // a won deal goes to a project through its handover: the project manager accepts it or gives it back
    return why ? '<button class="btn ' + (cls || 'btn-sm') + '" type="button" aria-disabled="true" data-tip="' + esc(why) + '">' + icon('rocket') + 'Przekaż do projektu</button>' : '<button class="btn ' + (cls || 'btn-sm') + '" type="button" data-hand-start="' + v.id + '">' + icon('rocket') + (CS.handOf(v.id) ? 'Otwórz przekazanie' : 'Przekaż do projektu') + '</button>';
  }
  function detailsHtml(v) {
    var d = v.d, fin = canFinance(), act = activityOf(v.next && v.next.ref);
    var out = '<div class="p30-ctx-val"><div><span class="pj-kpi-label">Wartość</span><b>' + F.int(d.value) + ' zł' + (d.valueNote ? '<small>/rok</small>' : '') + '</b></div><div><span class="pj-kpi-label">Prawd.</span><b>' + v.prob + '%</b></div><div><span class="pj-kpi-label">Ważona</span><b>' + F.int(v.weighted) + ' zł</b></div></div>';
    out += PJ.caseBox(d.id);
    out += '<dl class="pj-props"><dt>Etap</dt><dd>' + stageChip(v.stage) + (v.lostWhy ? '<span class="pj-muted">' + esc(v.lostWhy) + '</span>' : '') + '</dd>' +
      '<dt>Firma</dt><dd>' + ('<span class="pj-link" data-peek="' + esc(d.company) + '" tabindex="0">' + esc(companyName(d.company)) + '</span><button class="pj-icon-btn is-sm" type="button" data-p30-contacts="' + esc(d.company) + '" aria-label="Otwórz w Kontaktach" data-tip="Otwórz w Kontaktach">' + icon('external') + '</button>') + '</dd>' +
      '<dt>Projekt</dt><dd>' + (d.project ? esc(D.project(d.project).fullName) : '<span class="pj-muted">' + (v.stage === 'wygrana' ? 'jeszcze go nie ma' : 'powstanie po wygranej') + '</span>') + '</dd>' +
      '<dt>Zamknięcie</dt><dd>' + (open(v) ? 'planowane ' : '') + F.date(d.close) + '</dd>' +
      '<dt>Właściciel</dt><dd>' + PJ.who(d.owner) + '</dd>' +
      (d.signal ? '<dt>Źródło</dt><dd>' + esc(d.signal) + '</dd>' : '') +
      (v.offer ? '<dt>Oferta</dt><dd>' + esc(v.offer.version) + ' · ' + (fin ? money(v.offer.revenue) : '<span class="pj-muted" data-tip="Kwoty kalkulacji widzą funkcje z dostępem do finansów">kwota ukryta</span>') + '</dd>' : '') + '</dl>';
    out += '<section>' + secTitle('Następny krok', 'calendar') + (v.next && open(v) ? '<div class="pj-box p30-nextbox"><div class="pj-box-title">' + icon(act && act.type === 'call' ? 'phone' : act && act.type === 'meeting' ? 'users' : 'check-square') + esc(v.next.what) + '</div>' +
      '<div class="pj-box-text">zaplanowana aktywność · ' + F.date(v.next.due) + (act && act.who ? ' · ' + esc(D.person(act.who.replace('person:', '')).name) : '') + '</div>' +
      '<div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p30-done="' + d.id + '">' + icon('check') + 'Wykonany</button><button class="btn btn-sm" type="button" data-p30-next="' + d.id + '">' + icon('calendar') + 'Zaplanuj inny</button></div></div>'
      : '<div class="pj-muted">Brak zaplanowanego kroku. <button class="pj-link" type="button" data-p30-next="' + d.id + '">Zaplanuj</button></div>') + '</section>';
    out += '<section>' + secTitle('Osoby klienta', 'contact', (d.people || []).length) + ((d.people || []).map(function (x) {
      var pr = D.entity(x[0]);
      return '<div class="pj-row p30-person"><span class="pj-av av-' + (pr ? pr.av : 4) + ' is-sm" data-peek="' + esc(x[0]) + '">' + (pr ? pr.initials : '?') + '</span><span class="cell-2"><span class="cell-title">' + esc(pr ? pr.name : x[0]) + '</span><span class="cell-sub">' + esc(pr ? pr.title : '') + '</span></span>' + PJ.st(x[1] === 'decydent' ? 'accent' : 'muted', x[1]) + '</div>';
    }).join('') || '<div class="pj-muted">Brak osób klienta.</div>') + '</section>';
    out += '<section>' + secTitle('Zespół szansy', 'users', (d.team || []).length, '<a data-same-tab class="pj-link" href="' + cardUrl(d.id) + '">Edytuj na karcie</a>') + (d.team || []).map(function (t) {
      return '<div class="pj-row p30-person">' + PJ.avatar(t[0], { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(t[0]).name) + '</span><span class="cell-sub">funkcja z katalogu ról</span></span>' + PJ.st('info', t[1]) + '</div>';
    }).join('') + '</section>';
    out += '<div class="pj-actions">' + '<a data-same-tab class="btn btn-sm' + (v.stage === 'wygrana' && !d.project ? '' : ' btn-primary') + '" href="' + cardUrl(d.id) + '">' + icon('maximize') + 'Otwórz kartę szansy</a>' + (d.project ? '' : createProjectButton(v, v.stage === 'wygrana' ? 'btn-sm btn-primary' : 'btn-sm')) + '</div>';
    return out;
  }
  function offersHtml(v, offs) {
    var d = v.d, fin = canFinance();
    if (!offs.length) return '<div class="pj-empty">' + icon('file-text') + '<b>Brak ofert</b><span>Szansa na etapie „' + esc(STAGE[v.stage].label.toLowerCase()) + '”. Oferta powstaje w sprawie; przyjęta wersja jest potem budżetem projektu.</span><div class="pj-actions"><a data-same-tab class="btn btn-sm" href="p31-oferty.html?nowa=' + d.id + '">' + icon('plus') + 'Nowa oferta</a></div></div>';
    return offs.slice().reverse().map(function (o) {
      var os = CS.offerSt(o);
      return '<a class="pj-row" href="p31-oferty.html?oferta=' + o.id + '&jako=' + D.me + '" data-same-tab><span class="cell-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">Oferta ' + esc(o.version) + ' · ' + F.date(o.date) + '</span><span class="cell-sub">' + (fin ? money(o.revenue) + ' · marża ' + pct(o.margin) : 'przychód ' + money(o.revenue)) + ' · ' + esc(D.person(o.author).name) + '</span></span>' +
        '<span class="pj-row-meta">' + PJ.st(os[0], os[1]) + '</span></a>';
    }).join('') + (fin ? '' : '<div class="pj-muted p30-small">Marża i koszty kalkulacji są widoczne tylko funkcjom z dostępem do finansów.</div>');
  }
  var TYPE_ICON = { email: 'mail', meeting: 'users', call: 'phone', note: 'note', task: 'check-square' };
  var TYPE_LABEL = { email: 'e-mail', meeting: 'spotkanie', call: 'telefon', note: 'notatka', task: 'zaplanowany krok' };
  function activitiesHtml(v, acts) {
    var d = v.d;
    return (acts.map(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      return '<div class="pj-row" tabindex="0" data-peek="activity:' + a.id + '"><span class="cell-ico">' + icon(TYPE_ICON[a.type] || 'activity') + '</span><span class="cell-2"><span class="cell-title">' + esc(a.title) + '</span><span class="cell-sub">' + esc(TYPE_LABEL[a.type] || a.type) + ' · ' + F.dt(a.at) + (who ? ' · ' + esc(who.name) : '') + '</span></span>' +
        '<span class="pj-row-meta">' + PJ.st(a.state === 'zaplanowana' ? 'info' : a.state === 'pominieta' ? 'muted' : 'ok', a.state) + '</span></div>';
    }).join('') || '<div class="pj-muted">Brak aktywności powiązanych z szansą.</div>');
  }
  function deliveryHtml(v) {
    var d = v.d, p = d.project ? D.project(d.project) : null;
    if (!p) return '<div class="pj-muted p30-small">Szansa nie ma jeszcze projektu. Po wygranej „Przekaż do projektu” przygotuje przekazanie; projekt realizacji powstanie pod projektem klienta.</div><div class="pj-actions">' + createProjectButton(v) + '</div>';
    return '<div class="pj-muted p30-small">Projekt powstały z tej szansy:</div>' + PJ.rowHtml('project:' + p.id, { why: p.next });
  }
  function secTitle(label, ic, n, right) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n !== undefined && n !== null ? '<span class="n">' + n + '</span>' : '') + (right ? '<span class="pj-spacer"></span>' + right : '') + '</div>'; }
  function ctxView(v) {
    var d = v.d;
    return { type: 'Szansa (Sprzedaż)', icon: 'trending-up', title: d.title, sub: stageChip(v.stage) + '<span>' + esc(companyName(d.company)) + '</span>', ref: 'deal:' + d.id,
      menu: function () { return dealMenu(d.id); }, tabs: dealTabs(v) };
  }
  function openDeal(id, tab) {
    var d = raw(id);
    if (!d) return;
    activeId = id;
    markActive();
    PJ.ctx(ctxView(dv(d)), { tab: tab });
  }
  function refreshCtx() { if (activeId && raw(activeId)) { var cur = doc.querySelector('.pj-ctx-tab.active'); PJ.ctx(ctxView(dv(raw(activeId))), { tab: cur ? cur.getAttribute('data-ctx-tab') : undefined, open: false }); } }
  function markActive() {
    body.querySelectorAll('.p30-card').forEach(function (c) { c.classList.toggle('is-active', c.getAttribute('data-p30-deal') === activeId); });
    if (table && activeId) table.activate(activeId, { open: false });
  }

  // =============================================================================
  // Actions "in Sprzedaż": stage, next step, lost, new deal, edit; each confirmed by a toast with "Cofnij"
  // =============================================================================
  // the stage and the loss reason belong to the deal itself (kept for the other screens of Sprzedaż); the rest is the overlay of this screen
  function setOv(id, patch) {
    var o = ov[id] = ov[id] || {}, own = {};
    for (var k in patch) { if (k === 'stage' || k === 'lostWhy' || k === 'next') own[k] = patch[k]; else o[k] = patch[k]; }
    if (own.stage) { own.since = D.NOW.slice(0, 10); if (own.stage === 'przegrana') own.lostAt = D.deal(id).stage; if (own.stage === 'wygrana' || own.stage === 'przegrana') { own.probability = own.stage === 'wygrana' ? 100 : 0; own.close = own.since; } }
    if (Object.keys(own).length) D.patchDeal(id, own);
  }
  function snapshot(id) { var d = D.deal(id); return { ov: JSON.parse(JSON.stringify(ov[id] || {})), deal: { stage: d.stage, lostWhy: d.lostWhy, lostAt: d.lostAt, next: d.next, since: d.since, probability: d.probability, close: d.close } }; }
  function restore(id, snap) { ov[id] = snap.ov; D.patchDeal(id, snap.deal); render(); refreshCtx(); }
  function moved(text, undo) { render(); refreshCtx(); toast(text, { undo: function () { undo(); render(); refreshCtx(); } }); }
  function moveStage(id, stage) { PJ.moveDeal(id, stage, function (text, undo) { delete ov[id]; moved(text, undo); }); }
  function lostWindow(id) { PJ.loseDeal(id, moved); }
  function nextStepWindow(id) {
    var d = raw(id);
    var w = PJ.window({ title: 'Zaplanuj następny krok', icon: 'calendar', size: 'sm',
      body: '<div class="pj-form"><label for="p30-nw">Co</label><input class="input" id="p30-nw" value="Telefon: czy oferta doszła" autofocus><label for="p30-nt">Rodzaj</label><select class="select" id="p30-nt"><option value="call">Telefon</option><option value="meeting">Spotkanie</option><option value="email">E-mail</option><option value="task">Zaplanowany krok</option></select>' +
        '<label for="p30-nd">Termin</label><input class="input" id="p30-nd" type="date" value="2026-12-09"></div><p class="pj-form-hint p30-hint">Krok zapisze się jako zaplanowana aktywność (usługa Aktywności) przy szansie i projekcie.</p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p30-next-go>' + icon('check') + 'Zaplanuj</button>' });
    w.el.querySelector('[data-p30-next-go]').addEventListener('click', function () {
      var what = w.el.querySelector('#p30-nw').value.trim() || 'Następny krok', due = w.el.querySelector('#p30-nd').value || '2026-12-09', snap = snapshot(id);
      setOv(id, { next: { what: what, due: due, ref: null } });
      w.close(); render(); refreshCtx();
      toast('Zaplanowano: ' + what + ' · ' + F.date(due), { undo: function () { restore(id, snap); } });
    });
  }
  function doneStep(id) {
    var d = raw(id), v = dv(d), snap = snapshot(id), what = v.next ? v.next.what : '';
    setOv(id, { next: null });
    render(); refreshCtx();
    toast('Wykonany: ' + what + '. Zaplanuj następny krok, żeby szansa nie została bez ruchu.', { undo: function () { restore(id, snap); }, action: { label: 'Zaplanuj', run: function () { nextStepWindow(id); } } });
  }
  function newDealWindow() {
    PJ.newDeal({ done: function (d, c) {
      render(); openDeal(d.id);
      toast('Szansa dodana: ' + d.title, { undo: function () { PJ.dropDeal(d); if (activeId === d.id) { activeId = null; PJ.ctx(null); } render(); }, action: c ? { label: 'Zarejestruj zapytanie', run: function () { location.href = 's01-kwalifikacja.html?sprawa=' + c.id + '&jako=' + D.me; } } : undefined });
    } });
  }

  // =============================================================================
  // Menus, events, drag and drop
  // =============================================================================
  function dealMenu(id) {
    var d = raw(id), v = dv(d);
    var why = v.stage !== 'wygrana' ? 'Projekt z szansy powstaje po wygranej' : null;
    return [
      { label: 'Pokaż w panelu', icon: 'panel-right', run: function () { openDeal(id); } },
      { label: 'Otwórz kartę szansy', icon: 'maximize', run: function () { location.href = cardUrl(id); } },
      { sep: true },
      { label: 'Zmień etap', icon: 'board', items: STAGES.map(function (s) { return { label: s[1], checked: v.stage === s[0], disabled: v.stage === s[0] ? undefined : CS.stageBlock(id, s[0]) || undefined, run: function () { moveStage(id, s[0]); } }; }) },
      { label: 'Zaplanuj następny krok', icon: 'calendar', run: function () { nextStepWindow(id); } },
      { label: d.project ? 'Otwórz projekt' : 'Przekaż do projektu', icon: d.project ? 'folder' : 'rocket', disabled: why || undefined, run: function () { if (d.project) location.href = 'p02-projekty.html?projekt=' + d.project; else PJ.openHand(id); } },
      { sep: true },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(new URL(cardUrl(id), location.href).href, 'Link do szansy skopiowany'); } },
      { label: 'Oznacz jako przegraną', icon: 'x-circle', danger: true, disabled: v.stage === 'przegrana' ? 'Szansa jest już przegrana' : undefined, run: function () { lostWindow(id); } }
    ];
  }
  PJ.registerMenu('p30-deal', function (anchor, ref) { return dealMenu(ref); });

  bar.addEventListener('click', function (e) {
    var b = e.target.closest('[data-p30-view]');
    if (b) { view = b.getAttribute('data-p30-view'); PJ.ui.set('view', view); render(); markScene(); }
  });
  bar.addEventListener('input', function (e) {
    if (!e.target.matches('[data-p30-search]')) return;
    query = e.target.value.trim();
    if (table) table.setSearch(query);
    else { var main = body.querySelector('[data-p30="main"]'); if (main && dealsHere().length) renderBoard(main, dealsHere()); PJ.hydrate(body); }
  });
  // one delegated handler for the work area, the context panel, tab pages and windows of this screen
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if ((n = t.closest('[data-p30-new]'))) { newDealWindow(); return; }
    if ((n = t.closest('[data-p30-contacts]'))) { toast('Kontakty: karta firmy ' + companyName(n.getAttribute('data-p30-contacts')) + ' otworzy się w aplikacji Kontakty', { tone: 'info', icon: 'contact' }); return; }
    if ((n = t.closest('[data-p30-contract]'))) { PJ.showEntity('contract:' + n.getAttribute('data-p30-contract')); return; }
    if ((n = t.closest('[data-p30-next]'))) { nextStepWindow(n.getAttribute('data-p30-next')); return; }
    if ((n = t.closest('[data-p30-done]'))) { doneStep(n.getAttribute('data-p30-done')); return; }
    if ((n = t.closest('[data-p30-open]'))) { openDeal(n.getAttribute('data-p30-open')); return; }
    if (t.closest('[data-menu], [data-peek] button, .pj-link, a')) return;
    if ((n = t.closest('[data-p30-deal]'))) openDeal(n.getAttribute('data-p30-deal'));
  });
  body.addEventListener('keydown', function (e) {
    var c = e.target.closest && e.target.closest('[data-p30-deal]');
    if (c && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); openDeal(c.getAttribute('data-p30-deal')); }
  });
  // a double click goes straight to the card of the deal, like a project on the list of projects
  body.addEventListener('dblclick', function (e) {
    var c = e.target.closest && e.target.closest('[data-p30-deal]');
    if (c && D.deal(c.getAttribute('data-p30-deal')) && !e.target.closest('[data-menu]')) location.href = cardUrl(c.getAttribute('data-p30-deal'));
  });
  // drag a card to another stage column
  var dragId = null;
  body.addEventListener('dragstart', function (e) {
    var c = e.target.closest && e.target.closest('[data-p30-deal]');
    if (!c) return;
    dragId = c.getAttribute('data-p30-deal');
    c.classList.add('is-drag');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', dragId);
  });
  body.addEventListener('dragend', function () { dragId = null; body.querySelectorAll('.is-drag, .is-over').forEach(function (x) { x.classList.remove('is-drag', 'is-over'); }); });
  body.addEventListener('dragover', function (e) {
    var col = dragId && e.target.closest && e.target.closest('.p30-col');
    if (!col) return;
    e.preventDefault();
    body.querySelectorAll('.p30-col.is-over').forEach(function (x) { if (x !== col) x.classList.remove('is-over'); });
    col.classList.add('is-over');
  });
  body.addEventListener('drop', function (e) {
    var col = dragId && e.target.closest && e.target.closest('.p30-col');
    if (!col) return;
    e.preventDefault();
    var id = dragId;
    dragId = null;
    col.classList.remove('is-over');
    moveStage(id, col.getAttribute('data-stage'));
  });
  PJ.on('ctx', function (v) { if (!v) { activeId = null; markActive(); } });

  function markScene() {
    var s = sc.scene === 'energetyka' || sc.scene === 'przekaz' || sc.scene === 'szansa' ? sc.scene : view === 'lista' ? 'lista' : 'domyslna';
    doc.querySelectorAll('.pj-scenes a[data-scene-set]').forEach(function (a) { a.classList.toggle('active', a.getAttribute('data-scene-set') === s); });
  }

  // =============================================================================
  // Scenes
  // =============================================================================
  if (sc.scene === 'przekaz') { CS.demo('koniec'); CS.answer(D.offer('sb-v2'), true); D.patchDeal('sz-bms', { stage: 'wygrana', probability: 100, close: D.NOW.slice(0, 10), next: null }); CS.save(); }
  render();
  markScene();
  var deep = sc.param('szansa');
  if (deep && raw(deep)) openDeal(deep);
  else if (sc.scene === 'szansa' || sc.scene === 'przekaz') openDeal('sz-bms');
  else if (sc.scene === 'energetyka') openDeal('en-odnowienie');
})();
