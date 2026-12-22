// ===== File: p30.js - P30 Szanse: deals of the project from the Sprzedaż application (board of stages or list), weighted value, deal panel, "Przekaż do realizacji" =====
// Deals, offers and activities are PJ_DATA (D.deals, D.offers, D.activities): the module shows them and never copies them. Every change
// (stage, next step, new deal, hand-over) is an action of Sprzedaż: it is applied to a local overlay and confirmed by a toast with "Cofnij".
// Scenes: domyslna (SB, board) | lista | szansa (panel of "Szpital - moduł BMS 2027") | przekaz (state after budget approval and win,
// the hand-over window open) | energetyka (client project Energetyka Centrum with the renewal deal and its 90-day signal).
// Deep links: ?projekt=<id>, ?szansa=<deal id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();

  var pid = PJ.project().id;
  if (sc.scene === 'energetyka') pid = 'en';
  else if (['szansa', 'przekaz'].indexOf(sc.scene) >= 0) pid = 'sb';
  PJ.setProject(pid);

  var bar = doc.querySelector('[data-p30="toolbar"]'), body = doc.querySelector('[data-p30="body"]');

  // =============================================================================
  // Model: deals of the panel's project (with subprojects) plus the local overlay of actions taken "in Sprzedaż"
  // =============================================================================
  var STAGES = [['lead', 'Lead', 'muted'], ['kwalifikacja', 'Kwalifikacja', 'info'], ['oferta', 'Oferta', 'info'], ['commit', 'Commit', 'accent'], ['wygrana', 'Wygrana', 'ok'], ['przegrana', 'Przegrana', 'bad']];
  var STAGE = {};
  STAGES.forEach(function (s, i) { STAGE[s[0]] = { label: s[1], tone: s[2], i: i }; });
  // functions of the role catalogue (Struktura organizacyjna → Katalog ról) offered for project members
  var ROLES = D.roles.filter(function (r) { return r.builtin; }).map(function (r) { return r.id; });
  // functions with access to finances see margin and calculation (założenia 22.5)
  var FIN = D.financeFunctions;
  var ov = {};       // deal id -> {stage, approved, handed: {name, key}, next: {what, due}, lostWhy}
  var created = [];  // deals created from this module in Sprzedaż (local)
  var view = PJ.ui.get('view', 'tablica');
  if (sc.scene === 'lista') view = 'lista';
  else if (['domyslna', 'szansa', 'przekaz', 'energetyka'].indexOf(sc.scene) >= 0) view = 'tablica';
  var query = '', activeId = null, table = null;

  function money(n) { return F.int(n) + ' zł'; }
  function pct(n) { return String(n).replace('.', ',') + '%'; }
  function toast(t, o) { return PJ.toast(t, o); }
  function project() { return PJ.project(); }
  function hasModule(p, m) { return p.modules.indexOf(m) >= 0; }
  function appOn() { return !!D.apps['Sprzedaż']; }
  function canFinance() { var me = PJ.me(); return !!me && (me.functions || []).some(function (f) { return FIN.indexOf(f) >= 0; }); }
  function raw(id) { return D.deal(id) || created.filter(function (d) { return d.id === id; })[0] || null; }
  function lastOffer(d) { return d.offers && d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null; }
  // the shown deal: data of Sprzedaż with the overlay of actions taken here
  function dv(d) {
    var o = ov[d.id] || {}, stage = o.stage || d.stage, off = lastOffer(d);
    var prob = stage === 'wygrana' ? 100 : stage === 'przegrana' ? 0 : d.probability;
    var pending = !!(off && off.approval && off.approval.state === 'czeka' && !o.approved);
    return { id: d.id, d: d, stage: stage, prob: prob, weighted: Math.round(d.value * prob / 100), offer: off, pending: pending, approved: !!o.approved || !!(off && off.approval && off.approval.state !== 'czeka'),
      next: o.next || d.next, handed: o.handed || null, created: created.indexOf(d) >= 0, lostWhy: o.lostWhy || null };
  }
  function dealsHere() {
    var p = project(), ids = D.familyOf(p.id);
    return D.dealsOf(p.id, true).concat(created.filter(function (d) { return ids.indexOf(d.project) >= 0; })).map(dv);
  }
  // deals of the same company kept in other projects (a client project points to its sales project and back)
  function dealsElsewhere() {
    var p = project(), ids = D.familyOf(p.id), comp = p.client || null;
    if (!comp) return [];
    return D.deals.filter(function (d) { return d.company === comp && ids.indexOf(d.project) < 0; });
  }
  function open(v) { return v.stage !== 'wygrana' && v.stage !== 'przegrana'; }
  function companyName(ref) { var c = D.company(ref); return c ? c.name : ref; }
  function companyShort(ref) { var c = D.company(ref); return c ? c.short : ref; }
  function stageChip(stage) { var s = STAGE[stage]; return PJ.st(s.tone, s.label); }
  function activityOf(ref) { return ref && ref.indexOf('activity:') === 0 ? D.entity(ref) : null; }

  // =============================================================================
  // Toolbar and body
  // =============================================================================
  function toolbar() {
    var p = project();
    if (!hasModule(p, 'szanse')) { bar.innerHTML = '<span class="pj-toolbar-title">Szanse</span><span class="pj-toolbar-meta">moduł wyłączony w projekcie ' + esc(p.name) + '</span>'; return; }
    var list = dealsHere(), openList = list.filter(open);
    bar.innerHTML = '<div class="segmented" role="group" aria-label="Widok">' +
      [['tablica', 'Tablica', 'board'], ['lista', 'Lista', 'list']].map(function (v) { return '<button type="button" data-p30-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p30-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      '<span class="pj-toolbar-meta p30-meta">' + openList.length + ' ' + PJ.plural(openList.length, 'otwarta', 'otwarte', 'otwartych') + ' · ważona <b>' + money(openList.reduce(function (a, v) { return a + v.weighted; }, 0)) + '</b></span>' +
      '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p30-search placeholder="Szukaj szansy" aria-label="Szukaj szansy" autocomplete="off" spellcheck="false" value="' + esc(query) + '"></label>' +
      '<span class="pj-toolbar-spacer"></span>' +
      '<button class="btn btn-ghost btn-sm" type="button" data-p30-sales data-tip="Lejek organizacji w aplikacji Sprzedaż">' + icon('external') + '<span class="pj-btn-text">Otwórz w Sprzedaży</span></button>' +
      '<button class="btn btn-primary" type="button" data-p30-new' + (appOn() ? '' : ' aria-disabled="true" data-tip="Wymaga aplikacji Sprzedaż"') + '>' + icon('plus') + '<span class="pj-btn-text">Nowa szansa</span></button>';
  }
  function render() {
    var p = project();
    toolbar();
    if (!hasModule(p, 'szanse')) {
      body.innerHTML = '<div class="pj-empty">' + icon('trending-up') + '<b>Moduł Szanse jest wyłączony</b><span>Projekt ' + esc(p.fullName) + ' (' + esc(D.types[p.type].label) + ') nie pokazuje szans Sprzedaży. Włączenie modułu nie kopiuje danych: szanse zostają w Sprzedaży.</span>' +
        '<div class="pj-actions"><a class="btn btn-sm btn-primary" href="p04-ustawienia.html?projekt=' + p.id + '">' + icon('settings') + 'Moduły projektu</a></div></div>';
      return;
    }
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
    var p = project(), other = dealsElsewhere();
    return '<div class="pj-empty">' + icon('trending-up') + '<b>Brak szans w projekcie ' + esc(p.fullName) + '</b><span>Szansa powstaje w Sprzedaży i może wskazać ten projekt.</span>' +
      (other.length ? '<div class="p30-elsewhere">' + other.map(function (d) { var pp = D.project(d.project); return '<a class="pj-row" href="p30-szanse.html?projekt=' + pp.id + '&szansa=' + d.id + '" data-same-tab><span class="cell-ico">' + icon('trending-up') + '</span><span class="cell-2"><span class="cell-title">' + esc(d.title) + '</span><span class="cell-sub">w projekcie ' + esc(pp.fullName) + ' · ' + esc(STAGE[d.stage].label.toLowerCase()) + ' · ' + money(d.value) + '</span></span></a>'; }).join('') + '</div>' : '') +
      '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p30-new>' + icon('plus') + 'Nowa szansa w Sprzedaży</button></div></div>';
  }
  // KPIs: count, value, weighted value, nearest close; the signal that started a deal (renewal, end of support) under them
  function headHtml(list) {
    var o = list.filter(open), val = o.reduce(function (a, v) { return a + v.d.value; }, 0), w = o.reduce(function (a, v) { return a + v.weighted; }, 0);
    var nearest = o.slice().sort(function (a, b) { return a.d.close < b.d.close ? -1 : 1; })[0];
    var yearly = o.length === 1 && !!o[0].d.valueNote;
    if (!list.length) return '';
    var kpis = '<div class="pj-kpis p30-kpis">' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('trending-up') + 'Otwarte szanse</span><span class="pj-kpi-value">' + o.length + '</span><span class="pj-kpi-sub">z ' + list.length + ' w projekcie · etapy w Sprzedaży</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('wallet') + 'Wartość</span><span class="pj-kpi-value">' + F.int(val) + ' <small>zł' + (yearly ? '/rok' : '') + '</small></span><span class="pj-kpi-sub">' + (yearly ? 'odnowienie liczone rocznie' : 'suma wartości otwartych szans') + '</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('target') + 'Wartość ważona</span><span class="pj-kpi-value">' + F.int(w) + ' <small>zł</small></span><span class="pj-kpi-sub">wartość × prawdopodobieństwo</span></div>' +
      '<div class="pj-kpi"><span class="pj-kpi-label">' + icon('calendar') + 'Najbliższe zamknięcie</span><span class="pj-kpi-value">' + (nearest ? F.date(nearest.d.close) : '-') + '</span><span class="pj-kpi-sub">' + (nearest ? esc(nearest.d.title) : 'brak otwartych') + '</span></div></div>';
    var sig = list.filter(function (v) { return v.d.signal && open(v); }).map(signalHtml).join('');
    return '<div class="p30-head">' + kpis + sig + '</div>';
  }
  function signalHtml(v) {
    var d = v.d, ct = D.contracts.filter(function (c) { return c.commercial && c.commercial.deal === 'deal:' + d.id; })[0];
    var impl = ct && ct.implementation, info = ct ? PJ.entityInfo('contract:' + ct.id) : null;
    return '<div class="pj-box p30-signal"><div class="pj-box-title">' + icon('bell') + 'Skąd ta szansa: ' + esc(d.signal) + '</div><div class="pj-box-text">' +
      (ct ? 'Umowa <button class="pj-link" type="button" data-peek="contract:' + ct.id + '" data-p30-contract="' + ct.id + '">' + esc(ct.id) + '</button> (' + esc(ct.typeLabel) + ', ' + esc(ct.commercial.period) + ')' +
        (impl ? ': część wdrożeniowa z ' + esc(impl.annex) + ', go-live ' + F.date(impl.golive) + ' w podprojekcie ' + esc(D.project(impl.project).name) : '') + '. Sprzedaż założyła szansę „' + esc(d.title) + '” w projekcie klienta; wygrana będzie aneksem tej samej umowy.'
        : 'Sygnał Sprzedaży powiązany z projektem ' + esc(D.project(d.project).fullName) + '.') +
      '</div><div class="pj-box-acts"><button class="btn btn-sm" type="button" data-p30-open="' + d.id + '">' + icon('panel-right') + 'Pokaż szansę</button>' + (info && info.screen ? '<a class="btn btn-sm" href="' + info.screen + '">' + icon('contract') + 'Umowa w Umowach i SLA</a>' : '') + '</div></div>';
  }

  // ----- Board: six stage columns; cards are dragged between stages (the stage changes in Sprzedaż) -----
  function matches(v) { if (!query) return true; var q = PJ.fold(query); return PJ.fold(v.d.title + ' ' + companyName(v.d.company)).indexOf(q) >= 0; }
  function renderBoard(main, list) {
    table = null;
    main.innerHTML = '<div class="p30-board" role="list" aria-label="Etapy szans">' + STAGES.map(function (s) {
      var col = list.filter(function (v) { return v.stage === s[0] && matches(v); }), sum = col.reduce(function (a, v) { return a + v.d.value; }, 0);
      return '<section class="p30-col' + (col.length ? ' has-cards' : '') + '" data-stage="' + s[0] + '" role="listitem" aria-label="' + esc(s[1]) + '"><header class="p30-col-head"><span class="p30-dot" data-tone="' + s[2] + '"></span><b>' + esc(s[1]) + '</b><span class="pj-panel-count">' + col.length + '</span><span class="pj-spacer"></span><span class="p30-col-sum">' + (col.length ? F.int(sum) + ' zł' : '') + '</span></header>' +
        '<div class="p30-col-body">' + (col.length ? col.map(cardHtml).join('') : '<div class="p30-col-empty">' + (s[0] === 'wygrana' ? 'Wygrana: szkic umowy z zaakceptowanej oferty, potem „Przekaż do realizacji”' : s[0] === 'przegrana' ? 'Przegrane z powodem zostają w Sprzedaży' : 'Brak szans na tym etapie') + '</div>') + '</div></section>';
    }).join('') + '</div>';
  }
  function cardHtml(v) {
    var d = v.d, off = v.offer, act = activityOf(v.next && v.next.ref);
    var offerLine = off ? '<span class="p30-offer' + (v.pending ? ' is-wait' : '') + '">' + icon('file-text') + 'oferta ' + esc(off.version) + ' · ' + (v.pending ? 'czeka na akceptację budżetu (' + esc(D.person(off.approval.approver).initials) + ')' : v.approved && off.approval ? 'budżet zaakceptowany' : esc(off.state)) + '</span>' : '';
    var handed = v.handed ? '<span class="p30-offer is-ok">' + icon('rocket') + 'w realizacji: ' + esc(v.handed.name) + '</span>' : '';
    return '<article class="pj-card p30-card' + (activeId === d.id ? ' is-active' : '') + '" data-stage="' + v.stage + '" draggable="true" tabindex="0" data-p30-deal="' + d.id + '" aria-label="' + esc(d.title) + '">' +
      '<div class="pj-card-top">' + icon('building') + '<span class="p30-co"' + (v.created ? '' : ' data-peek="' + esc(d.company) + '"') + '>' + esc(companyShort(d.company)) + '</span><span class="pj-spacer"></span><span class="p30-close" data-tip="Planowane zamknięcie">' + icon('calendar') + F.date(d.close) + '</span></div>' +
      '<div class="pj-card-title">' + esc(d.title) + '</div>' +
      '<div class="p30-val"><b>' + F.int(d.value) + '</b> zł' + (d.valueNote ? '<span class="pj-muted">/rok</span>' : '') + '<span class="pj-spacer"></span><span class="p30-prob" data-tip="Prawdopodobieństwo w Sprzedaży; ważona ' + esc(money(v.weighted)) + '">' + v.prob + '%</span></div>' +
      offerLine + handed +
      (v.next && open(v) ? '<div class="p30-next">' + icon(act && act.type === 'call' ? 'phone' : act && act.type === 'meeting' ? 'users' : 'check-square') + '<span>' + esc(v.next.what) + '</span><span class="pj-muted">' + F.date(v.next.due) + '</span></div>' : '') +
      '<div class="pj-card-foot">' + PJ.avatar(d.owner, { size: 'sm' }) + '<span class="p30-team">' + (d.team || []).filter(function (t) { return t[0] !== d.owner; }).map(function (t) { return PJ.avatar(t[0], { size: 'sm' }); }).join('') + '</span><span class="pj-spacer"></span>' +
      '<span class="p30-weighted">ważona ' + F.int(v.weighted) + ' zł</span><button class="pj-icon-btn is-sm" type="button" data-menu="p30-deal" data-ref="' + d.id + '" aria-label="Więcej akcji" aria-haspopup="menu">' + icon('more') + '</button></div></article>';
  }

  // ----- List: PJ.table with the same deals -----
  function renderList(main, list) {
    main.innerHTML = '<div class="p30-list"></div>';
    var host = main.firstChild;
    table = PJ.table(host, {
      name: 'szanse', label: 'Szanse projektu', rows: list, id: function (v) { return v.id; },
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
  // Deal panel (context) and full page in a tab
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
    return D.activities.filter(function (a) { return a.ref === 'deal:' + d.id || (a.project === d.project && a.company === d.company) || (d.offers || []).some(function (o) { return a.ref === 'offer:' + o; }); })
      .sort(function (a, b) { return a.at < b.at ? 1 : -1; });
  }
  function handoverButton(v, cls) {
    var why = v.handed ? 'Szansa jest już w realizacji: ' + v.handed.name : v.stage !== 'wygrana' ? 'Wymaga wygranej szansy' + (v.pending ? ' i zaakceptowanego budżetu oferty ' + v.offer.version + ' (zatwierdza: ' + D.person(v.offer.approval.approver).name + ')' : '') : '';
    return '<button class="btn ' + (cls || 'btn-sm') + '" type="button" data-p30-handover="' + v.id + '"' + (why ? ' aria-disabled="true" data-tip="' + esc(why) + '"' : '') + '>' + icon('rocket') + 'Przekaż do realizacji</button>';
  }
  function detailsHtml(v) {
    var d = v.d, fin = canFinance(), act = activityOf(v.next && v.next.ref);
    var out = '<div class="p30-ctx-val"><div><span class="pj-kpi-label">Wartość</span><b>' + F.int(d.value) + ' zł' + (d.valueNote ? '<small>/rok</small>' : '') + '</b></div><div><span class="pj-kpi-label">Prawd.</span><b>' + v.prob + '%</b></div><div><span class="pj-kpi-label">Ważona</span><b>' + F.int(v.weighted) + ' zł</b></div></div>';
    if (v.pending) out += '<div class="pj-box is-warn"><div class="pj-box-title">' + icon('hourglass') + 'Oferta ' + esc(v.offer.version) + ' czeka na akceptację budżetu</div><div class="pj-box-text">Procedura „' + esc(v.offer.approval.proc) + '”: zatwierdza ' + esc(D.person(v.offer.approval.approver).name) + ' w aplikacji, od ' + F.dt(v.offer.approval.since) + '.</div><div class="pj-box-acts"><a class="btn btn-sm" href="p31-oferty.html?projekt=' + d.project + '&oferta=' + v.offer.id + '">' + icon('file-text') + 'Otwórz w Ofertach</a></div></div>';
    if (v.handed) out += '<div class="pj-box"><div class="pj-box-title">' + icon('rocket') + 'Przekazana do realizacji</div><div class="pj-box-text">' + esc(v.handed.parent) + ' › ' + esc(v.handed.name) + ' (' + esc(v.handed.key) + '); budżet bazowy: zamrożona oferta ' + esc(v.offer ? v.offer.version : '') + '.</div></div>';
    out += '<dl class="pj-props"><dt>Etap</dt><dd>' + stageChip(v.stage) + (v.lostWhy ? '<span class="pj-muted">' + esc(v.lostWhy) + '</span>' : '') + '</dd>' +
      '<dt>Firma</dt><dd>' + (v.created ? esc(companyName(d.company)) : '<span class="pj-link" data-peek="' + esc(d.company) + '" tabindex="0">' + esc(companyName(d.company)) + '</span><button class="pj-icon-btn is-sm" type="button" data-p30-contacts="' + esc(d.company) + '" aria-label="Otwórz w Kontaktach" data-tip="Otwórz w Kontaktach">' + icon('external') + '</button>') + '</dd>' +
      '<dt>Projekt</dt><dd>' + esc(D.project(d.project).fullName) + '</dd>' +
      '<dt>Zamknięcie</dt><dd>planowane ' + F.date(d.close) + '</dd>' +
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
    out += '<section>' + secTitle('Zespół szansy', 'users', (d.team || []).length, '<button class="pj-link" type="button" data-p30-edit="' + d.id + '">Edytuj w Sprzedaży</button>') + (d.team || []).map(function (t) {
      return '<div class="pj-row p30-person">' + PJ.avatar(t[0], { size: 'sm' }) + '<span class="cell-2"><span class="cell-title">' + esc(D.person(t[0]).name) + '</span><span class="cell-sub">funkcja z katalogu ról</span></span>' + PJ.st('info', t[1]) + '</div>';
    }).join('') + '</section>';
    out += '<div class="pj-actions"><button class="btn btn-sm" type="button" data-p30-sales="' + d.id + '">' + icon('external') + 'Otwórz w Sprzedaży</button>' + handoverButton(v) + '</div>';
    return out;
  }
  function offersHtml(v, offs) {
    var d = v.d, fin = canFinance(), withModule = hasModule(D.project(d.project), 'oferty');
    if (!offs.length) return '<div class="pj-empty">' + icon('file-text') + '<b>Brak ofert</b><span>Szansa na etapie „' + esc(STAGE[v.stage].label.toLowerCase()) + '”. Oferta z kalkulacją powstaje w Sprzedaży' + (withModule ? ' i pokazuje się w module Oferty.' : '; ten projekt nie ma modułu Oferty.') + '</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p30-offer-new="' + d.id + '">' + icon('plus') + 'Nowa oferta w Sprzedaży</button></div></div>';
    return offs.slice().reverse().map(function (o) {
      var wait = o.approval && o.approval.state === 'czeka' && !(ov[d.id] || {}).approved;
      return '<a class="pj-row" href="p31-oferty.html?projekt=' + d.project + '&oferta=' + o.id + '"><span class="cell-ico">' + icon('file-text') + '</span><span class="cell-2"><span class="cell-title">Oferta ' + esc(o.version) + ' · ' + F.date(o.date) + '</span><span class="cell-sub">' + (fin ? money(o.revenue) + ' · marża ' + pct(o.margin) : 'przychód ' + money(o.revenue)) + ' · ' + esc(D.person(o.author).name) + '</span></span>' +
        '<span class="pj-row-meta">' + (wait ? PJ.st('warn', 'czeka na akceptację') : o.approval ? PJ.st('ok', 'zaakceptowana') : PJ.st('muted', o.state)) + '</span></a>';
    }).join('') + (fin ? '' : '<div class="pj-muted p30-small">Marża i koszty kalkulacji są widoczne tylko funkcjom z dostępem do finansów.</div>');
  }
  var TYPE_ICON = { email: 'mail', meeting: 'users', call: 'phone', note: 'note', task: 'check-square' };
  var TYPE_LABEL = { email: 'e-mail', meeting: 'spotkanie', call: 'telefon', note: 'notatka', task: 'zaplanowany krok' };
  function activitiesHtml(v, acts) {
    var d = v.d;
    return (acts.map(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      return '<a class="pj-row" href="p32-aktywnosci.html?projekt=' + D.project(a.project).id + '&aktywnosc=' + a.id + '"><span class="cell-ico">' + icon(TYPE_ICON[a.type] || 'activity') + '</span><span class="cell-2"><span class="cell-title">' + esc(a.title) + '</span><span class="cell-sub">' + esc(TYPE_LABEL[a.type] || a.type) + ' · ' + F.dt(a.at) + (who ? ' · ' + esc(who.name) : '') + '</span></span>' +
        '<span class="pj-row-meta">' + PJ.st(a.state === 'zaplanowana' ? 'info' : a.state === 'pominieta' ? 'muted' : 'ok', a.state) + '</span></a>';
    }).join('') || '<div class="pj-muted">Brak aktywności powiązanych z szansą.</div>') +
      '<div class="pj-actions"><a class="btn btn-sm" href="p32-aktywnosci.html?projekt=' + d.project + '">' + icon('activity') + 'Oś w Aktywnościach</a></div>';
  }
  function deliveryHtml(v) {
    var d = v.d, p = D.project(d.project);
    if (v.handed) return '<div class="pj-box"><div class="pj-box-title">' + icon('rocket') + esc(v.handed.parent) + ' › ' + esc(v.handed.name) + '</div><div class="pj-box-text">Podprojekt z szablonu Realizacja (' + esc(v.handed.key) + '), zespół z funkcjami, budżet bazowy z oferty ' + esc(v.offer.version) + ', pliki szansy w Danych.</div></div>';
    if (p.children.length) {
      return '<div class="pj-muted p30-small">Szansa żyje w projekcie ' + esc(p.name) + '; jego podprojekty pokazują stan realizacji umowy.</div>' + p.children.map(function (id) { return PJ.rowHtml('project:' + id, { why: D.project(id).next }); }).join('');
    }
    return '<div class="pj-empty">' + icon('rocket') + '<b>Jeszcze nie w realizacji</b><span>Po wygranej „Przekaż do realizacji” utworzy w tym projekcie podprojekt z szablonu Realizacja. Stan realizacji pokaże się tutaj i w Sprzedaży.</span><div class="pj-actions">' + handoverButton(v) + '</div></div>';
  }
  function secTitle(label, ic, n, right) { return '<div class="pj-sec-title">' + icon(ic) + esc(label) + (n !== undefined && n !== null ? '<span class="n">' + n + '</span>' : '') + (right ? '<span class="pj-spacer"></span>' + right : '') + '</div>'; }
  function ctxView(v) {
    var d = v.d;
    return { type: 'Szansa (Sprzedaż)', icon: 'trending-up', title: d.title, sub: stageChip(v.stage) + '<span>' + esc(companyName(d.company)) + '</span>', ref: v.created ? null : 'deal:' + d.id,
      openTab: v.created ? { id: 'deal:' + d.id, icon: 'trending-up', title: d.title, render: function (host) { pageHtml(host, d.id); } } : null,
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
  // full view of a deal in a tab: the same sections side by side
  function pageHtml(host, id) {
    var d = raw(id);
    if (!d) { host.innerHTML = '<div class="pj-page-inner"><div class="pj-empty">' + icon('trending-up') + '<b>Szansa niedostępna</b><span>Ta szansa nie istnieje już w Sprzedaży albo nie masz do niej dostępu.</span></div></div>'; return; }
    var v = dv(d), acts = activitiesOf(d), offs = (d.offers || []).map(function (x) { return D.offer(x); });
    host.innerHTML = '<div class="pj-page-inner"><div class="pj-page-kicker">' + icon('trending-up') + '<span>Szansa (Sprzedaż)</span>' + stageChip(v.stage) + '</div>' +
      '<div class="pj-page-head"><h1 style="flex:1">' + esc(d.title) + '</h1><button class="btn btn-sm" type="button" data-p30-sales="' + d.id + '">' + icon('external') + 'Otwórz w Sprzedaży</button>' + handoverButton(v) +
      '<button class="pj-icon-btn" type="button" data-menu="p30-deal" data-ref="' + d.id + '" aria-label="Więcej" data-tip="Więcej">' + icon('more') + '</button></div>' +
      '<div class="pj-page-grid"><div class="p30-page-col">' + detailsHtml(v) + '</div><div class="p30-page-col"><section>' + secTitle('Oferty', 'file-text', offs.length) + offersHtml(v, offs) + '</section><section>' + secTitle('Aktywności', 'activity', acts.length) + activitiesHtml(v, acts) + '</section><section>' + secTitle('Realizacja', 'rocket') + deliveryHtml(v) + '</section></div></div></div>';
    PJ.hydrate(host);
  }
  PJ.tabRenderer('deal:', function (host, tab) { pageHtml(host, String(tab.id).slice(5)); });

  // =============================================================================
  // Actions "in Sprzedaż": stage, next step, lost, new deal, edit; each confirmed by a toast with "Cofnij"
  // =============================================================================
  function salesToast(what) { toast('Sprzedaż: ' + what + ' (aplikacja Sprzedaż nie ma ekranu w tym zestawie mockupów)', { tone: 'info', icon: 'external' }); }
  function setOv(id, patch) { var o = ov[id] = ov[id] || {}; for (var k in patch) o[k] = patch[k]; }
  function snapshot(id) { return JSON.parse(JSON.stringify(ov[id] || {})); }
  function restore(id, snap) { ov[id] = snap; render(); refreshCtx(); }
  function moveStage(id, stage) {
    var d = raw(id), v = dv(d);
    if (!d || v.stage === stage) return;
    if (v.handed) { toast('Szansa jest w realizacji; etap zmienia się tylko w Sprzedaży', { tone: 'info', icon: 'lock' }); return; }
    if ((stage === 'commit' || stage === 'wygrana') && v.pending) { toast('Etap „' + STAGE[stage].label + '” wymaga zaakceptowanego budżetu oferty ' + v.offer.version + ' (zatwierdza: ' + D.person(v.offer.approval.approver).name + ')', { tone: 'warn', icon: 'lock' }); return; }
    if ((stage === 'commit' || stage === 'wygrana') && !v.offer) { toast('Etap „' + STAGE[stage].label + '” wymaga oferty z kalkulacją w Sprzedaży', { tone: 'warn', icon: 'lock' }); return; }
    if (stage === 'przegrana') { lostWindow(id); return; }
    var snap = snapshot(id), from = STAGE[v.stage].label;
    setOv(id, { stage: stage });
    render(); refreshCtx();
    toast('Etap w Sprzedaży: ' + from + ' → ' + STAGE[stage].label + ' · ' + d.title, { undo: function () { restore(id, snap); } });
  }
  function lostWindow(id) {
    var d = raw(id);
    var w = PJ.window({ title: 'Oznacz szansę jako przegraną', icon: 'x-circle', size: 'sm',
      body: '<p>„' + esc(d.title) + '” zostanie przegrana w Sprzedaży. Powód trafia do analizy lejka; szansa zostaje w historii firmy.</p><div class="pj-form"><label for="p30-why">Powód</label><select class="select" id="p30-why"><option>Cena</option><option>Wybór konkurencji</option><option>Brak budżetu u klienta</option><option>Projekt wstrzymany przez klienta</option><option>Inny</option></select>' +
        '<label for="p30-note">Komentarz</label><input class="input" id="p30-note" placeholder="np. wygrał dostawca z niższą ceną"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-p30-lost-go>' + icon('x-circle') + 'Oznacz w Sprzedaży</button>' });
    w.el.querySelector('[data-p30-lost-go]').addEventListener('click', function () {
      var why = w.el.querySelector('#p30-why').value, snap = snapshot(id);
      setOv(id, { stage: 'przegrana', lostWhy: why });
      w.close(); render(); refreshCtx();
      toast('Przegrana w Sprzedaży: ' + d.title + ' · powód: ' + why, { undo: function () { restore(id, snap); } });
    });
  }
  function nextStepWindow(id) {
    var d = raw(id);
    var w = PJ.window({ title: 'Zaplanuj następny krok', icon: 'calendar', size: 'sm',
      body: '<div class="pj-form"><label for="p30-nw">Co</label><input class="input" id="p30-nw" value="Telefon: decyzja po akceptacji budżetu" autofocus><label for="p30-nt">Rodzaj</label><select class="select" id="p30-nt"><option value="call">Telefon</option><option value="meeting">Spotkanie</option><option value="email">E-mail</option><option value="task">Zaplanowany krok</option></select>' +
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
    var p = project(), comp = p.clientId || (D.companies[0] && D.companies[0].id);
    var w = PJ.window({ title: 'Nowa szansa w Sprzedaży', icon: 'trending-up',
      body: '<p>Szansa powstaje w Sprzedaży i wskazuje projekt ' + esc(p.fullName) + '. Projekt jej nie kopiuje: pokazuje ją w tym module.</p><div class="pj-form">' +
        '<label for="p30-t">Nazwa</label><input class="input" id="p30-t" value="' + esc(D.company('company:' + comp) ? D.company('company:' + comp).short + ' - ' : '') + 'rozszerzenie 2027" autofocus>' +
        '<label for="p30-c">Firma</label><select class="select" id="p30-c">' + D.companies.map(function (c) { return '<option value="' + c.id + '"' + (c.id === comp ? ' selected' : '') + '>' + esc(c.name) + '</option>'; }).join('') + '</select>' +
        '<label for="p30-v">Wartość (zł)</label><input class="input" id="p30-v" type="number" min="0" step="1000" value="120000">' +
        '<label for="p30-s">Etap</label><select class="select" id="p30-s"><option value="lead">Lead</option><option value="kwalifikacja" selected>Kwalifikacja</option></select>' +
        '<label for="p30-d">Zamknięcie</label><input class="input" id="p30-d" type="date" value="2027-03-31"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p30-new-go>' + icon('plus') + 'Utwórz w Sprzedaży</button>' });
    w.el.querySelector('[data-p30-new-go]').addEventListener('click', function () {
      var t = w.el.querySelector('#p30-t').value.trim() || 'Nowa szansa', c = w.el.querySelector('#p30-c').value, val = Math.max(0, +w.el.querySelector('#p30-v').value || 0), st = w.el.querySelector('#p30-s').value;
      var nd = { id: 'nowa-' + (created.length + 1), kind: 'deal', title: t, company: 'company:' + c, project: p.id, stage: st, value: val, probability: st === 'lead' ? 10 : 30, close: w.el.querySelector('#p30-d').value || '2027-03-31', owner: 'kw', team: [['kw', 'Handlowiec'], [D.me, 'PM']], people: [], offers: [], next: null };
      created.push(nd);
      w.close(); render(); openDeal(nd.id);
      toast('Utworzono w Sprzedaży: ' + t + ' · ' + money(val), { undo: function () { created.splice(created.indexOf(nd), 1); if (activeId === nd.id) { activeId = null; PJ.ctx(null); } render(); } });
    });
  }

  // =============================================================================
  // "Przekaż do realizacji": one window with the preview of every change (contract, project, team, baseline budget, files)
  // =============================================================================
  function handoverWindow(id) {
    var d = raw(id), v = dv(d), off = v.offer, fin = canFinance();
    // the subproject from the template Realizacja is created IN the project of the deal (decision 2026-12-05), not in another project
    var comp = D.company(d.company), parent = D.project(d.project), ct = D.contract(comp.contract), items = D.itemsOf(d.project);
    var subKey = 'SBR', subName = 'Realizacja - moduł BMS';
    var team = (d.team || []).map(function (t) { var f = t[1].replace(/\s*\(.*\)$/, ''); return [t[0], t[1], ROLES.indexOf(f) >= 0 ? f : 'Obserwator']; });
    var mods = D.types.realizacja.modules.concat(D.apps.Rozliczenia ? ['finanse'] : []);
    function diff(mark, html, sub) { return '<div class="p30-diff" data-mark="' + mark + '"><span class="p30-diff-mark" aria-hidden="true">' + { add: '+', link: '=', change: '~', freeze: '' }[mark] + (mark === 'freeze' ? icon('lock') : '') + '</span><span class="cell-2"><span class="p30-diff-t">' + html + '</span>' + (sub ? '<span class="cell-sub">' + sub + '</span>' : '') + '</span></div>'; }
    function sec(n, ic, title, owner, inner) { return '<section class="p30-hsec"><header><span class="p30-hnum">' + n + '</span>' + icon(ic) + '<b>' + esc(title) + '</b><span class="pj-spacer"></span><span class="p30-owner">' + esc(owner) + '</span></header><div class="p30-hbody">' + inner + '</div></section>'; }
    var body1 = '<div class="pj-options p30-opts" role="radiogroup" aria-label="Umowa"><label class="pj-option"><input type="radio" name="p30-ct" value="aneks" checked><span><b>Aneks do ' + esc(ct.id) + '</b><span>Jedna umowa z firmą: dochodzi część wdrożeniowa (kamienie odbioru, go-live) i rozszerzenie części serwisowej o moduł BMS; plan ' + esc(D.plans[ct.plan].name) + ' bez zmian.</span></span></label>' +
      '<label class="pj-option"><input type="radio" name="p30-ct" value="nowa"><span><b>Nowa umowa wdrożeniowa</b><span>Osobny rekord w usłudze Umów z tą samą szansą źródłową; utrzymanie zostaje w ' + esc(ct.id) + '.</span></span></label></div>' +
      diff('add', 'Szkic części handlowej z oferty ' + esc(off.version), 'zamawiający i użytkownik końcowy: ' + esc(comp.name) + ' · przedmiot: ' + esc(off.lines.map(function (l) { return l.what.replace(/ \(.*\)$/, ''); }).slice(0, 3).join(', ')) + '…') +
      diff('add', 'Wartość ' + money(off.revenue) + ' netto', 'szansa źródłowa: ' + esc(d.title) + ' · oferta bazowa: ' + esc(off.version) + ' z ' + F.date(off.date)) +
      diff('link', 'Harmonogram fakturowania zaproponują Rozliczenia', 'zdarzenie „szansa wygrana” · faktury według kamieni odbioru części wdrożeniowej');
    var body2 = diff('link', 'Projekt <b>' + esc(parent.name) + '</b> (' + esc(parent.key) + ') zostaje i prowadzi całość', 'szablon ' + esc(D.templateOf(parent.id).label) + ' jako etykieta · firma ' + esc(comp.name) + ' · umowa ' + esc(ct.id) + (parent.children.length ? ' · podprojekty: ' + parent.children.map(function (c) { return esc(D.project(c).name) + ' (' + D.project(c).key + ')'; }).join(', ') : ' · bez podprojektów')) +
      '<div class="p30-sub"><span class="p30-diff-mark" data-mark="add" aria-hidden="true">+</span><span class="cell-2"><span class="p30-diff-t">Nowy podprojekt z szablonu Realizacja w ' + esc(parent.key) + '</span><span class="p30-subform"><label>Nazwa <input class="input" data-p30-subname value="' + esc(subName) + '"></label><label>Klucz <input class="input p30-key-in" data-p30-subkey value="' + subKey + '" maxlength="4"></label><label>PM <select class="select" data-p30-pm>' + team.map(function (t) { return '<option value="' + t[0] + '"' + (t[2] === 'PM' ? ' selected' : '') + '>' + esc(D.person(t[0]).name) + '</option>'; }).join('') + '</select></label></span>' +
      '<span class="cell-sub">moduły z szablonu: ' + mods.map(function (m) { var mm = D.modules.filter(function (x) { return x.id === m; })[0]; return mm ? (m === 'roadmapa' ? 'Harmonogram' : mm.label) : m; }).join(', ') + '</span></span></div>' +
      diff('change', 'Szansa, oferty, dane i rozmowy zostają w ' + esc(parent.key), 'podprojekt dziedziczy dostęp i funkcje z ' + esc(parent.key) + ' (z możliwością zawężenia); widok „z podprojektami” pokazuje sprzedaż i realizację razem');
    var body3 = '<table class="pj-matrix p30-teamtab"><thead><tr><th>Osoba</th><th>W zespole szansy</th><th>Funkcja w podprojekcie</th></tr></thead><tbody>' + team.map(function (t, i) {
      return '<tr><td>' + PJ.who(t[0]) + '</td><td class="pj-muted">' + esc(t[1]) + '</td><td><select class="select p30-role" data-p30-role="' + i + '" aria-label="Funkcja: ' + esc(D.person(t[0]).name) + '">' + ROLES.map(function (r) { return '<option' + (r === t[2] ? ' selected' : '') + '>' + esc(r) + '</option>'; }).join('') + '</select></td></tr>';
    }).join('') + '</tbody></table><div class="pj-muted p30-small">Funkcje pochodzą z katalogu ról (Struktura organizacyjna). Członkostwo daje dostęp według macierzy projektu; marżę widzą funkcje z dostępem do finansów.</div>';
    var body4 = diff('freeze', 'Oferta ' + esc(off.version) + ' zostaje zamrożona jako budżet bazowy', 'tylko do odczytu w Sprzedaży; zmiana zakresu po przekazaniu to nowa wersja i aneks') +
      (fin ? '<div class="p30-budget"><div><span class="pj-kpi-label">Przychód planowany</span><b>' + money(off.revenue) + '</b></div><div><span class="pj-kpi-label">Koszt planowany</span><b>' + money(off.cost) + '</b></div><div><span class="pj-kpi-label">Marża planowana</span><b>' + money(off.revenue - off.cost) + ' · ' + pct(off.margin) + '</b></div></div>' : '<div class="pj-muted p30-small">Kwoty budżetu widzą funkcje z dostępem do finansów.</div>') +
      diff('link', 'Moduł Finanse podprojektu pokaże plan kontra wykonanie', 'koszty i faktury z Rozliczeń rozliczane na nowy podprojekt; bez kopiowania kalkulacji');
    var body5 = '<div class="p30-files">' + items.map(function (it) { var ty = D.itemTypes[it.type] || D.itemTypes.file; return '<label class="p30-file"><input type="checkbox" checked data-p30-file="' + it.id + '">' + icon(ty.icon) + '<span class="cell-title">' + esc(it.name) + '</span><span class="pj-muted">' + F.bytes(it.bytes) + '</span></label>'; }).join('') + '</div>' +
      '<div class="pj-muted p30-small">Pliki nie są kopiowane: ten sam plik (usługa Plików) dostaje powiązanie z Danymi podprojektu i przechodzi przetwarzanie w jego zakresie.</div>';
    var w = PJ.window({ title: 'Przekaż do realizacji: ' + d.title, icon: 'rocket', size: 'lg',
      body: '<div class="p30-hintro">' + icon('eye') + '<span>Podgląd zmian. Nic się nie zapisze, dopóki nie potwierdzisz. Zmiany trafią do usługi Umów, Projektów, Sprzedaży, Rozliczeń i Plików, a w dzienniku audytu zostanie jeden wpis.</span></div>' +
        '<div class="p30-hgrid">' + sec(1, 'contract', 'Szkic umowy', 'usługa Umów', body1) + sec(2, 'folder', 'Podprojekt z szablonu Realizacja', 'Projekty', body2) + sec(3, 'users', 'Zespół jako członkowie z funkcjami', 'Projekty', body3) +
        sec(4, 'wallet', 'Budżet bazowy', 'Sprzedaż → Finanse', body4) + sec(5, 'database', 'Pliki szansy do Danych', 'Pliki', body5) + '</div>',
      foot: '<span class="p30-foot-note" data-p30-count></span><span class="pj-spacer"></span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button>' +
        '<button class="btn btn-primary" type="button" data-p30-handover-go' + (v.stage !== 'wygrana' ? ' aria-disabled="true" data-tip="Wymaga wygranej szansy' + (v.pending ? ' i zaakceptowanego budżetu oferty ' + esc(off.version) : '') + '"' : '') + '>' + icon('rocket') + 'Przekaż do realizacji</button>' });
    var el = w.el;
    function count() { var n = el.querySelectorAll('[data-p30-file]:checked').length; el.querySelector('[data-p30-count]').textContent = '5 obszarów zmian · ' + n + ' z ' + items.length + ' plików · ' + team.length + ' ' + PJ.plural(team.length, 'osoba', 'osoby', 'osób'); }
    count();
    el.addEventListener('change', function (e) {
      if (e.target.matches('[data-p30-file]')) count();
      if (e.target.matches('[data-p30-role]')) team[+e.target.getAttribute('data-p30-role')][2] = e.target.value;
    });
    el.querySelector('[data-p30-handover-go]').addEventListener('click', function (e) {
      if (e.currentTarget.getAttribute('aria-disabled') === 'true') return;
      var name = el.querySelector('[data-p30-subname]').value.trim() || subName, key = (el.querySelector('[data-p30-subkey]').value.trim() || subKey).toUpperCase(), aneks = el.querySelector('input[name="p30-ct"]:checked').value === 'aneks';
      var snap = snapshot(id), files = el.querySelectorAll('[data-p30-file]:checked').length;
      // the subproject joins the shared data (tree, switcher, P02, P04 on every screen) with the team as its functions
      var sub = D.addProject({ name: name, key: key, template: 'realizacja', parent: parent.id, unit: 'realizacja', modules: mods, access: [], narrow: [], deal: d.id,
        functions: team.map(function (t) { return { person: t[0], fn: t[2], expires: null }; }) });
      setOv(id, { handed: { name: name, key: key, parent: parent.name, project: sub.id } });
      w.close(); render(); refreshCtx();
      toast('Przekazano do realizacji: ' + parent.name + ' › ' + name + ' (' + key + ') · ' + (aneks ? 'szkic aneksu do ' + ct.id : 'szkic nowej umowy') + ' · ' + files + ' ' + PJ.plural(files, 'plik', 'pliki', 'plików') + ' w Danych', { undo: function () { D.removeProject(sub.id); restore(id, snap); }, action: { label: 'Pokaż', run: function () { openDeal(id, 'realizacja'); } } });
    });
    return w;
  }

  // =============================================================================
  // Menus, events, drag and drop
  // =============================================================================
  function dealMenu(id) {
    var d = raw(id), v = dv(d);
    var why = v.handed ? 'Szansa jest już w realizacji' : v.stage !== 'wygrana' ? 'Wymaga wygranej szansy' + (v.pending ? ' i zaakceptowanego budżetu' : '') : null;
    return [
      { label: 'Pokaż w panelu', icon: 'panel-right', run: function () { openDeal(id); } },
      { label: 'Otwórz w karcie', icon: 'external', run: function () { if (v.created) PJ.openTab({ id: 'deal:' + id, icon: 'trending-up', title: d.title, render: function (host) { pageHtml(host, id); } }); else PJ.openTab({ ref: 'deal:' + id }); } },
      { label: 'Otwórz w Sprzedaży', icon: 'external', run: function () { salesToast('szansa „' + d.title + '”'); } },
      { sep: true },
      { label: 'Zmień etap', icon: 'board', items: STAGES.map(function (s) { return { label: s[1], checked: v.stage === s[0], run: function () { moveStage(id, s[0]); } }; }) },
      { label: 'Zaplanuj następny krok', icon: 'calendar', run: function () { nextStepWindow(id); } },
      { label: 'Edytuj w Sprzedaży', icon: 'edit', run: function () { salesToast('edycja szansy „' + d.title + '”'); } },
      { label: 'Przekaż do realizacji', icon: 'rocket', disabled: why || undefined, run: function () { handoverWindow(id); } },
      { sep: true },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?projekt=' + d.project + '&szansa=' + id, 'Link do szansy skopiowany'); } },
      { label: 'Oznacz jako przegraną', icon: 'x-circle', danger: true, disabled: v.stage === 'przegrana' ? 'Szansa jest już przegrana' : v.handed ? 'Szansa jest w realizacji' : undefined, run: function () { lostWindow(id); } }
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
    if ((n = t.closest('[data-p30-handover]'))) { handoverWindow(n.getAttribute('data-p30-handover')); return; }
    if ((n = t.closest('[data-p30-sales]'))) { var sd = raw(n.getAttribute('data-p30-sales')); salesToast(sd ? 'szansa „' + sd.title + '”' : 'lejek organizacji'); return; }
    if ((n = t.closest('[data-p30-edit]'))) { salesToast('zespół szansy „' + raw(n.getAttribute('data-p30-edit')).title + '”'); return; }
    if ((n = t.closest('[data-p30-offer-new]'))) { salesToast('nowa oferta dla „' + raw(n.getAttribute('data-p30-offer-new')).title + '”'); return; }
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
  if (sc.scene === 'przekaz') setOv('sz-bms', { stage: 'wygrana', approved: true });
  render();
  markScene();
  var deep = sc.param('szansa');
  if (deep && raw(deep)) openDeal(deep);
  else if (sc.scene === 'szansa' || sc.scene === 'przekaz') openDeal('sz-bms');
  else if (sc.scene === 'energetyka') openDeal('en-odnowienie');
  if (sc.scene === 'przekaz') handoverWindow('sz-bms');
})();
