// ===== File: p31.js - P31 Oferty: the list of offers of Sprzedaż and the card of one offer - versions, calculation with margin, comparison, PDF from a template, consent, sending, the answer of the client =====
// Offers are PJ_DATA (D.offers, calculation lines {what, qty, unit, cost, price}). A draft version is edited in place: lines typed by hand or
// taken from the price list (D.priceList); a version that left the draft state is changed by making the next version (D.addOffer).
// Margin and costs are visible only to functions with access to finances (założenia 22.5).
// Who agrees to an offer is never decided here: it comes from the process connected in Połączenia, and so do the buttons of the answer (case-model.js).
// Scenes: domyslna | porownanie | pdf | akceptacja (the head of the company answers) | wysylka (a new version after the talks, agreed, to be sent)
// | bez-finansow (no margin) | lista (every offer the person sees by the structure). Deep links: ?oferta=<offer id>, ?nowa=<deal id>.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document, CS = window.CASE, O = window.ORG;
  var sc = PJ.scene();

  var AS = { akceptacja: 'mk', wysylka: 'ol', 'bez-finansow': 'pz' };
  if (AS[sc.scene]) PJ.setMe(AS[sc.scene]);

  var bar = doc.querySelector('[data-p31="toolbar"]'), body = doc.querySelector('[data-p31="body"]');

  // =============================================================================
  // Model
  // =============================================================================
  var FIN = D.financeFunctions;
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
  function stateChip(o) { var s = CS.offerSt(o); return PJ.st(s[0], s[1]); }
  // the open task of the consent to this version and, when the signed-in person answers it, their task
  function asked(o) { return isLatest(o) && o.state === 'czeka na zgodę' ? CS.consent(o.deal) : null; }
  function myTask(o) { var x = asked(o); return x ? CS.tasksOf(D.me).filter(function (t) { return t.c === x.c && !t.choose; })[0] || null : null; }
  function runs(o) { return o.author === D.me || dealOf(o).owner === D.me; }
  function caseUrl(c, as) { return 's01-kwalifikacja.html?sprawa=' + CS.main(c).id + '&jako=' + (as || D.me); }
  function lineCost(l) { return l.qty * l.cost; }
  function lineRev(l) { return l.qty * l.price; }
  function lineMargin(l) { var r = lineRev(l); return r ? (r - lineCost(l)) / r * 100 : 0; }
  function activitiesOf(o) { return D.activities.filter(function (a) { return a.deal === o.deal; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; }); }

  // =============================================================================
  // Toolbar
  // =============================================================================
  function toolbar() {
    var o = sel();
    if (mode === 'lista') {
      var rows = listRows(), wait = rows.filter(function (x) { return x.state === 'czeka na zgodę'; }).length;
      bar.innerHTML = PJ.sales.pickerHtml() + '<span class="pj-toolbar-meta">' + rows.length + ' ' + PJ.plural(rows.length, 'oferta', 'oferty', 'ofert') + ' · <b>' + money(rows.reduce(function (a, x) { return a + x.revenue; }, 0)) + '</b>' + (wait ? ' · ' + wait + ' czeka na zgodę' : '') + '</span>' +
        '<label class="search-box pj-search"><svg class="icon"><use href="#i-search"/></svg><input type="text" data-p31-search placeholder="Szukaj oferty" aria-label="Szukaj oferty" autocomplete="off" spellcheck="false"></label>' +
        '<span class="pj-toolbar-spacer"></span><button class="btn btn-primary" type="button" data-menu="p31-new" aria-haspopup="menu">' + icon('plus') + '<span class="pj-btn-text">Nowa oferta</span></button>';
      return;
    }
    if (!o) { bar.innerHTML = '<span class="pj-toolbar-title">Oferty</span><span class="pj-toolbar-spacer"></span>'; return; }
    var d = dealOf(o);
    bar.innerHTML = '<button class="btn btn-ghost btn-sm" type="button" data-p31-list data-tip="Wróć do listy ofert">' + icon('chevron-l') + '<span class="pj-btn-text">Oferty</span></button><div class="segmented" role="group" aria-label="Widok">' + VIEWS.map(function (v) { return '<button type="button" data-p31-view="' + v[0] + '"' + (view === v[0] ? ' class="active"' : '') + '>' + icon(v[2]) + '<span class="p31-seg-l">' + v[1] + '</span></button>'; }).join('') + '</div>' +
      '<button class="pj-fchip is-on p31-deal-chip" type="button" data-menu="p31-deal" aria-haspopup="menu">' + icon('trending-up') + 'Szansa: <b>' + esc(d.title) + '</b>' + icon('chevron-d') + '</button>' +
      '<span class="pj-toolbar-spacer"></span>' +
(editable(o) ? '<button class="btn btn-sm" type="button" data-p31-pricelist>' + icon('list') + '<span class="pj-btn-text">Cennik</span></button>'
        : isLatest(o) && o.state !== 'czeka na zgodę' && PJ.sales.isOpen(d) ? '<button class="btn btn-sm" type="button" data-p31-newver="' + d.id + '" data-tip="Zmiany w kalkulacji wprowadza nowa wersja">' + icon('copy') + '<span class="pj-btn-text">Nowa wersja</span></button>' : '');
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
        { key: 'state', label: 'Stan', width: 210, priority: 1, sort: function (o) { return o.state; }, render: stateChip },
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
  function openOffer(id) { selId = id; mode = 'karta'; view = 'kalkulacja'; render(); url(); }
  function url() { try { history.replaceState(null, '', location.pathname + '?' + (mode === 'lista' ? 'scene=lista' : 'oferta=' + selId) + '&jako=' + D.me); } catch (e) { /* a file opened from disk may refuse it: the address stays */ } }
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
    }).join('') + (['robocza', 'czeka na zgodę'].indexOf(offersOf(d).pop().state) < 0 && PJ.sales.isOpen(d) ? '<button class="btn btn-ghost btn-sm p31-newver" type="button" data-p31-newver="' + d.id + '">' + icon('plus') + 'Nowa wersja</button>' : '') + '</div>';
    out += '<div class="p31-sec"><div class="pj-sec-title">' + icon('activity') + 'Aktywności<span class="n">' + acts.length + '</span>' + '</div>' + acts.map(function (a) {
      var who = a.who ? D.entity(a.who) : null;
      return '<button class="p31-act" type="button" data-p31-act="' + a.id + '">' + icon(TYPE_ICON[a.type] || 'activity') + '<span class="cell-2"><span class="cell-title">' + esc(a.title) + '</span><span class="cell-sub">' + esc(TYPE_LABEL[a.type]) + (a.dir === 'out' ? ' wysłany' : '') + ' · ' + F.dt(a.at) + (who ? ' · ' + esc(who.name) : '') + '</span>' + (a.state === 'zaplanowana' ? '<span class="p31-act-st">' + PJ.st('info', 'zaplanowana') + '</span>' : '') + '</span></button>';
    }).join('') + '</div>';
    return out;
  }
  function box(tone, ic, title, text, acts, extra) { return '<div class="pj-box ' + tone + '"><div class="pj-box-title">' + icon(ic) + title + '</div>' + (text ? '<div class="pj-box-text">' + text + '</div>' : '') + (extra || '') + (acts ? '<div class="pj-box-acts">' + acts + '</div>' : '') + '</div>'; }
  function act(name, ic, label, cls, o) { o = o || {}; return '<button class="btn btn-sm' + (cls ? ' ' + cls : '') + '" type="button"' + (o.off ? ' aria-disabled="true" data-tip="' + esc(o.off) + '"' : ' data-p31-do="' + name + '"' + (o.v ? ' data-v="' + esc(o.v) + '"' : '')) + '>' + icon(ic) + esc(label) + '</button>'; }
  function toCase(c, label, cls) { return '<a data-same-tab class="btn btn-sm' + (cls ? ' ' + cls : '') + '" href="' + caseUrl(c) + '">' + icon('workflow') + esc(label) + '</a>'; }
  function pname(id) { return esc(O.pname(id)); }
  // what the deal waits for and the one thing that can be done about it now; the consent itself is a task of the process
  function stateBox(o) {
    var d = dealOf(o), last = D.offer(d.offers[d.offers.length - 1]), x, t, w, way, no;
    if (o !== last) return box('', 'layers', 'To jest starsza wersja', '', '<button class="btn btn-sm" type="button" data-p31-ver="' + last.id + '">' + icon('file-text') + 'Pokaż ' + esc(last.version) + '</button>');
    if (o.state === 'czeka na zgodę') {
      x = asked(o); t = myTask(o); no = runs(o) ? '' : 'Robi to ' + O.pname(o.author);
      if (t) return box('p31-mine', 'check-square', 'Do Twojej decyzji: oferta ' + esc(o.version) + ' na ' + money(o.revenue), pname(o.author) + ' prosi o zgodę na wysłanie od ' + F.dt(x.t.since) + '.', t.n.out.map(function (r, i) { return act('answer', i ? 'edit' : 'check', r.label, i ? '' : 'btn-primary', { v: r.id }); }).join('') + toCase(x.c, 'Otwórz sprawę'));
      if (!x || !x.who) return box('is-warn', 'alert', 'Brakuje osoby, która da zgodę', 'Osobę do tej sprawy przydziela autor albo właściciel procesu.', x ? toCase(x.c, 'Otwórz sprawę', 'btn-primary') : '');
      return box('is-warn', 'hourglass', 'Czeka na zgodę: ' + pname(x.who), 'Od ' + F.dt(x.t.since) + (x.due ? ', termin ' + F.dt(x.due) : '') + '.', act('remind', 'bell', x.t.reminded ? 'Przypomnij ponownie' : 'Przypomnij', '', { off: no }) + act('withdraw', 'edit', 'Wycofaj i popraw', '', { off: no }) + toCase(x.c, 'Otwórz sprawę'),
        '<a class="p31-mock" href="p31-oferty.html?oferta=' + o.id + '&jako=' + x.who + '">Makieta: zobacz jako ' + pname(x.who) + '</a>');
    }
    if (o.state === 'robocza') {
      way = CS.draftWay(d.id); w = o.approval && o.approval.state === 'zwrot' ? CS.lastWord(d.id) : null;
      var said = w && w.note ? '<div class="p31-said">' + PJ.avatar(w.who, { size: 'sm' }) + '<span><b>' + pname(w.who) + '</b> <small>' + F.dt(w.at) + '</small><q>' + esc(w.note) + '</q></span></div>' : '', title = w ? 'Do poprawy' : 'Wersja robocza';
      if (way.k === 'step') return box('p31-draft', 'edit', title, way.x.who === D.me ? 'Gdy kwoty są gotowe, wróć do sprawy: dołączysz część techniczną i handlową, a potem przekażesz ofertę do zgody.' : 'Do zgody przekazuje ją ' + pname(way.x.who) + '.', toCase(way.c, way.x.who === D.me ? 'Wróć do sprawy' : 'Otwórz sprawę', 'btn-primary'), said);
      if (way.k === 'early') return box('p31-draft', 'edit', title, 'Możesz już liczyć. Do zgody oferta pójdzie później, bo sprawa jest teraz na kroku: ' + esc(way.x ? way.x.n.name : 'brak zadania') + (way.x && way.x.who ? ', ' + pname(way.x.who) : '') + '.', toCase(way.c, 'Otwórz sprawę', 'btn-primary'), said);
      if (way.k === 'none') return box('is-warn', 'alert', 'Nie ma procesu zgody na ofertę', 'Administrator podłącza go w Połączeniach aplikacji Sprzedaż.', '<a class="btn btn-sm" href="b02-polaczenia.html">' + icon('plug') + 'Połączenia</a>');
      return box('p31-draft', 'edit', title, '<span data-p31-will>' + willHtml(o) + '</span>', act('ask', 'send', 'Przekaż do zgody', 'btn-primary', { off: o.revenue ? '' : 'Dodaj pozycję z ceną' }), said);
    }
    if (o.state === 'zgoda na wysłanie') { w = CS.lastWord(d.id); return box('p31-mine', 'check-circle', 'Można wysłać', w ? 'Zgoda: ' + pname(w.who) + ', ' + F.dt(w.at) + '.' : '', act('send', 'send', 'Wyślij klientowi', 'btn-primary', { off: runs(o) ? '' : 'Wysyła ' + O.pname(o.author) })); }
    if (o.state === 'wysłana') return box('', 'send', 'U klienta od ' + F.date(o.date), 'Zapisz odpowiedź, gdy przyjdzie.', act('yes', 'check', 'Klient przyjął', 'btn-primary') + act('talks', 'message', 'Klient chce zmian') + act('no', 'x', 'Klient odrzucił'));
    if (o.state === 'przyjęta') return box('p31-mine', 'check-circle', 'Klient przyjął ofertę', d.stage === 'wygrana' ? 'Ta wersja jest budżetem projektu.' : 'Zostało podpisanie umowy.', '<a data-same-tab class="btn btn-sm btn-primary" href="p37-szansa.html?szansa=' + d.id + '&jako=' + D.me + '">' + icon('trending-up') + 'Karta szansy</a>');
    if (o.state === 'odrzucona') return box('is-bad', 'x-circle', 'Klient odrzucił ofertę', esc(d.lostWhy || ''), '');
    return '';
  }
  // the person who will answer follows the amount while it is being typed
  function willHtml(o) {
    var r = o.revenue ? CS.willAsk(o) : null, i, s; if (!r) return 'Kwotę liczy tabela poniżej.'; if (!r.person) return 'Proces nie wskazuje nikogo, kto da zgodę na tę kwotę.';
    s = r.step; i = r.steps.indexOf(s); return 'Zgodę da <b>' + pname(r.person) + '</b>' + (s ? ' (' + (s.upTo === null ? 'powyżej ' + money(i > 0 ? r.steps[i - 1].upTo : 0) : 'do ' + money(s.upTo)) + ')' : '') + '.';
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
  function editable(o) { return isLatest(o) && o.state === 'robocza'; }
  // the latest version carries the value of its deal, so the board, the funnel and the forecast follow the calculation
  function recalc(o) {
    D.sumOffer(o);
    var d = dealOf(o);
    if (isLatest(o) && o.revenue) { d.value = o.revenue; d.weighted = Math.round(d.value * d.probability / 100); D.patchDeal(d.id, { value: d.value, weighted: d.weighted }); }
    D.putOffer(o);
  }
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
    return '<div class="p31-pane">' + head(o) + stateBox(o) + '<div class="pj-kpis p31-kpis" data-p31-kpis>' + kpisHtml(o) + '</div>' + (fin ? '' : finLock()) +
      '<section><div class="pj-sec-title">' + icon('table') + 'Kalkulacja' + (fin ? '' : ' (ceny)') + (ed ? '<span class="pj-spacer"></span><span class="p31-hint">Tab przechodzi między polami, Enter schodzi wiersz niżej</span>' : '') + '</div>' + table + '</section>' +
      (o.changes ? '<div class="pj-muted p31-note">' + icon('diff') + 'Zmiany względem poprzedniej wersji: ' + esc(o.changes) + '. <button class="pj-link" type="button" data-p31-view="porownanie">Porównaj</button></div>' : '') + '</div>';
  }
  // totals follow every keystroke without redrawing the inputs, so the cursor stays where it is
  function refreshTotals(o) {
    body.querySelector('[data-p31-kpis]').innerHTML = kpisHtml(o);
    body.querySelector('[data-p31-foot]').innerHTML = footHtml(o, true);
    var will = body.querySelector('[data-p31-will]'); if (will) will.innerHTML = willHtml(o);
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
    var d = D.deal(dealId), base = d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null;
    if (base && (base.state === 'robocza' || base.state === 'czeka na zgodę')) { openOffer(base.id); toast(base.state === 'robocza' ? 'Jest już wersja robocza ' + base.version + ', edytuj ją w tabeli.' : 'Oferta ' + base.version + ' czeka na zgodę. Wycofaj ją, żeby poprawić.', { tone: 'info' }); return; }
    var was = { selId: selId, mode: mode, value: d.value, weighted: d.weighted }, o = D.addOffer(dealId, base, d.owner === D.me ? D.me : base ? base.author : d.owner);
    D.putOffer(o); D.patchDeal(dealId, { offers: d.offers });
    selId = o.id; mode = 'karta'; view = 'kalkulacja'; render(); url();
    toast((base ? 'Wersja ' + o.version + ' z kalkulacji ' + base.version : 'Pierwsza oferta szansy „' + d.title + '”') + '. Edytujesz ją w tabeli.', { undo: function () { D.removeOffer(o.id); D.patchDeal(d.id, { value: was.value, weighted: was.weighted }); selId = was.selId; mode = was.mode; render(); url(); } });
    var f = body.querySelector('[data-p31-add]');
    if (f && !base) f.focus();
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
    var none = function (l) { return { what: l.what, qty: 0, unit: l.unit, cost: 0, price: 0 }; }, find = function (list, l) { return list.filter(function (x) { return x.what === l.what; })[0]; };
    var pairs = b.lines.map(function (l) { return [find(a.lines, l) || none(l), l]; }).concat(a.lines.filter(function (l) { return !find(b.lines, l); }).map(function (l) { return [l, none(l)]; }));
    var rows = pairs.map(function (p) {
      var la = p[0], lb = p[1];
      var qty = la.qty !== lb.qty ? '<span class="p31-chg">' + F.int(la.qty) + ' → ' + F.int(lb.qty) + ' ' + esc(lb.unit) + '</span>' : '<span class="pj-muted">' + F.int(lb.qty) + ' ' + esc(lb.unit) + '</span>';
      var price = la.price !== lb.price ? '<span class="p31-chg">' + money(la.price) + ' → ' + money(lb.price) + '</span>' : '<span class="pj-muted">' + money(lb.price) + '</span>';
      return '<tr' + (lineRev(la) !== lineRev(lb) || lineCost(la) !== lineCost(lb) ? ' class="is-changed"' : '') + '><td>' + esc(lb.what) + '<div class="p31-sub">' + qty + ' · ' + price + '</div></td><td class="is-num p31-opt">' + money(lineRev(la)) + '</td><td class="is-num"><b>' + money(lineRev(lb)) + '</b></td><td class="is-num">' + delta(lineRev(la), lineRev(lb)) + '</td>' +
        (fin ? '<td class="is-num p31-opt">' + delta(lineCost(la), lineCost(lb), '', true) + '</td>' : '') + '</tr>';
    }).join('');
    var sum = '<div class="p31-cmp-kpis">' +
      cmpTile('Przychód', money(a.revenue), money(b.revenue), delta(a.revenue, b.revenue)) +
      (fin ? cmpTile('Koszt', money(a.cost), money(b.cost), delta(a.cost, b.cost, '', true)) + cmpTile('Marża', pct(a.margin), pct(b.margin), delta(a.margin, b.margin, '%')) : '') + '</div>';
    return '<div class="p31-pane">' + head(b) + sum + (fin ? '' : finLock()) +
      (b.changes ? '<div class="pj-box"><div class="pj-box-title">' + icon('edit') + 'Zmiany w ' + esc(b.version) + '</div><div class="pj-box-text">' + esc(b.changes) + '</div></div>' : '') +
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
  // =============================================================================
  // Actions: the consent, sending (always an activity), the answer of the client
  // =============================================================================
  // every action goes through the case, and one "Cofnij" takes back the case, the deal and the offers together
  function change(o, text, fn, more) { var undo = CS.snap(o.deal); fn(); PJ.ctx(null); render(); toast(typeof text === 'function' ? text() : text, Object.assign({ undo: function () { undo(); if (!D.offer(selId) || D.deal(o.deal).offers.indexOf(selId) < 0) selId = o.id; render(); } }, more)); }
  function nowWho(o) { var x = CS.consent(o.deal); return x && x.who ? ' Teraz: ' + O.pname(x.who) + '.' : ''; }
  function noteWindow(title, ic, text, label, ok, tone, done) {
    var w = PJ.window({ title: title, icon: ic, size: 'sm', body: (text ? '<p>' + text + '</p>' : '') + '<div class="pj-form"><label for="p31-why">' + label + '</label><textarea class="textarea" id="p31-why" rows="3" autofocus></textarea></div><p class="pj-form-err" role="alert" hidden></p>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn ' + tone + '" type="button" data-p31-why-go>' + esc(ok) + '</button>' });
    w.el.querySelector('[data-p31-why-go]').addEventListener('click', function () { var v = w.el.querySelector('#p31-why').value.trim(), e = w.el.querySelector('.pj-form-err'); if (!v) { e.hidden = false; e.textContent = 'Wpisz kilka słów. Zostaną w historii.'; w.el.querySelector('#p31-why').focus(); return; } w.close(); done(v); });
  }
  var DO = {
    answer: function (o, v) {
      var t = myTask(o); if (!t) { render(); toast('To zadanie zostało już zrobione.', { tone: 'warn' }); return; } var r = t.n.out.filter(function (q) { return q.id === v; })[0];
      var go = function (note) { change(o, function () { var n = D.offer(o.id); return t.n.name + ': ' + r.label.toLowerCase() + '. Oferta ' + o.version + ': ' + CS.offerSt(n)[1] + '.'; }, function () { CS.complete(t.c, t.t, v, D.me, note || '', Object.assign({}, t.c.vals)); }); };
      if (r.note) noteWindow(r.label + ': oferta ' + o.version, 'edit', 'Oferta wróci do: ' + pname(o.author) + '.', 'Co zmienić', 'Odeślij', 'btn-primary', go); else go();
    },
    remind: function (o) { var x = asked(o); change(o, 'Przypomnienie wysłane: ' + O.pname(x.who), function () { CS.remind(x.c, x.t, x.who); }); },
    withdraw: function (o) { change(o, 'Oferta ' + o.version + ' jest znów wersją roboczą.', function () { CS.withdraw(o.deal); view = 'kalkulacja'; }); },
    ask: function (o) { change(o, function () { return 'Oferta ' + o.version + ' przekazana do zgody.' + nowWho(o); }, function () { CS.askConsent(o, o.author); }); },
    send: function (o) { sendWindow(o.id); },
    yes: function (o) { change(o, 'Klient przyjął ofertę ' + o.version + '. Szansa jest na etapie Commit.', function () { CS.answer(o, true); }); },
    no: function (o) { noteWindow('Klient odrzucił ofertę ' + o.version, 'x-circle', 'Szansa przejdzie do przegranych. Dokumenty i historia zostają.', 'Powód', 'Zapisz odrzucenie', 'btn-danger', function (v) { change(o, 'Szansa jest wśród przegranych.', function () { CS.answer(o, false, v); }); }); },
    talks: function (o) {
      var m = CS.ofDeal(o.deal), n = m && CS.reopenNode(m), w = PJ.window({ title: 'Co chce zmienić klient?', icon: 'message', size: 'sm', body: '<div class="p31-talks"><button type="button" class="p31-talk" data-t="cena">' + icon('wallet') + '<span><b>Cenę albo warunki</b><small>Powstanie nowa wersja. Wymaga zgody, zakres zostaje.</small></span></button>' +
        (n ? '<button type="button" class="p31-talk" data-t="zakres">' + icon('diff') + '<span><b>Zakres</b><small>Sprawa wróci do kroku: ' + esc(n.name) + '.</small></span></button>' : '') + '</div>', foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button>' });
      w.el.addEventListener('click', function (e) { var b = e.target.closest('[data-t]'); if (!b) return; w.close(); if (b.getAttribute('data-t') === 'cena') { newVersion(o.deal); return; }
        noteWindow('Klient zmienił zakres', 'diff', 'Zobaczą to osoby, które dostaną zadanie.', 'Co się zmieniło', 'Wróć do: ' + n.name, 'btn-primary', function (v) { change(o, 'Sprawa wróciła do: ' + n.name, function () { CS.reopen(m, v); }, { action: { label: 'Otwórz sprawę', run: function () { location.href = caseUrl(m); } } }); }); });
    }
  };
  function sendWindow(oid) {
    // everybody known at the client may get the offer; the people of the deal come first with their role
    var o = D.offer(oid), d = dealOf(o), comp = D.company(d.company), role = {}; (d.people || []).forEach(function (x) { role[x[0].replace('person:', '')] = x[1]; });
    var ppl = D.persons.filter(function (p) { return p.company === comp.id || role[p.id]; }).sort(function (a, b) { return (role[b.id] ? 1 : 0) - (role[a.id] ? 1 : 0); }).map(function (p) { return [p, role[p.id] || p.title]; });
    var it = pdfItem(o), from = me();
    var w = PJ.window({ title: 'Wyślij ofertę ' + o.version + ' klientowi', icon: 'send',
      body: '<div class="p31-send"><div class="pj-form"><label for="p31-to">Do</label><select class="select" id="p31-to">' + (ppl.length ? '' : '<option value="">wybierz osobę</option>') + ppl.map(function (x) { return '<option value="' + x[0].id + '">' + esc(x[0].name + ' <' + x[0].email + '> · ' + x[1]) + '</option>'; }).join('') + '<option value="+">nowa osoba…</option></select>' +
        '<label for="p31-cc">DW</label><select class="select" id="p31-cc"><option value="">-</option>' + ppl.map(function (x, i) { return '<option value="' + x[0].id + '"' + (i === 1 && role[x[0].id] ? ' selected' : '') + '>' + esc(x[0].name + ' <' + x[0].email + '>') + '</option>'; }).join('') + '</select>' +
        '<label>Od</label><span>' + esc(from.name) + '</span>' +
        '<label for="p31-subj">Temat</label><input class="input" id="p31-subj" value="Oferta ' + esc(o.version) + ': ' + esc(d.title) + '">' +
        '<label for="p31-msg" class="p31-top">Treść</label><textarea class="textarea p31-msg" id="p31-msg">Dzień dobry,\n\nw załączniku przesyłam ofertę ' + esc(o.version) + ': ' + esc(d.title.split(' - ').pop()) + '.' + (o.changes ? ' Zmiany względem poprzedniej wersji: ' + esc(o.changes) + '.' : '') + '\n\nPozdrawiam\n' + esc(from.name) + '</textarea>' +
        '<label>Załącznik</label><span class="p31-attach">' + icon('file-pdf') + esc(it ? it.name : 'Oferta ' + o.version + '.pdf') + (it ? ' <span class="pj-muted">' + F.bytes(it.bytes) + '</span>' : '') + '</span></div>' +
        '</div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p31-send-go>' + icon('send') + 'Wyślij</button>' });
    w.el.querySelector('#p31-to').addEventListener('change', function (e) {
      var s = e.target; if (s.value !== '+') return; s.selectedIndex = 0;
      PJ.newPerson({ company: d.company, roles: ['decydent', 'influencer', 'zakupy', 'użytkownik'], done: function (p, r) { D.patchDeal(d.id, { people: (d.people || []).concat([['person:' + p.id, r]]) }); var n = new Option(p.name + ' <' + p.email + '> · ' + r, p.id, true, true); s.insertBefore(n, s.lastChild); if (!s.options[0].value) s.remove(0); } });
    });
    w.el.querySelector('[data-p31-send-go]').addEventListener('click', function () {
      var id = w.el.querySelector('#p31-to').value, to = id && D.entity('person:' + id), subj = w.el.querySelector('#p31-subj').value.trim(), sent;
      if (!to || !subj) { toast(to ? 'Wpisz temat wiadomości.' : 'Wybierz osobę, do której idzie oferta.', { tone: 'warn' }); return; }
      w.close();
      change(o, 'Oferta ' + o.version + ' wysłana do: ' + to.name, function () { sent = CS.send(o, { to: 'person:' + id, by: D.me, title: subj, file: it ? it.name : null }); CS.save(); }, { action: { label: 'Pokaż wiadomość', run: function () { activityCtx(sent.id); } } });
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
      { sep: true },
      { label: 'Nowa wersja z aktualnej kalkulacji', icon: 'copy', run: function () { newVersion(o.deal); } },
      { label: 'Kopiuj link', icon: 'link', run: function () { PJ.copy(location.href.split('?')[0] + '?oferta=' + o.id, 'Link do oferty skopiowany'); } }
    ];
  });
  PJ.registerMenu('p31-new', function () {
    var open = D.deals.filter(PJ.sales.inScope).filter(PJ.sales.isOpen);
    return [{ header: 'Do której szansy' }].concat(open.map(function (d) { return { label: d.title, icon: 'trending-up', end: d.offers.length ? 'nowa v' + (d.offers.length + 1) : 'pierwsza', run: function () { newVersion(d.id); } }; }));
  });
  PJ.registerMenu('p31-deal', function () {
    return [{ header: 'Szanse z ofertami' }].concat(dealsWithOffers().map(function (d) { var o = sel(); return { label: d.title, icon: 'trending-up', checked: o && o.deal === d.id, run: function () { selId = d.offers[d.offers.length - 1]; render(); } }; }))
      .concat([{ sep: true }, { label: 'Karta szansy', icon: 'trending-up', href: 'p37-szansa.html?szansa=' + sel().deal }]);
  });
  PJ.app.addEventListener('click', function (e) {
    var t = e.target, n;
    if (!t.closest || t.closest('[aria-disabled="true"]')) return;
    if (t.closest('[data-p31-list]')) { mode = 'lista'; PJ.ctx(null); render(); url(); return; }
    if ((n = t.closest('[data-p31-view]'))) { view = n.getAttribute('data-p31-view'); render(); return; }
    if ((n = t.closest('[data-p31-do]'))) { DO[n.getAttribute('data-p31-do')](sel(), n.getAttribute('data-v')); return; }
    if ((n = t.closest('[data-p31-newver]'))) { newVersion(n.getAttribute('data-p31-newver')); return; }
    if (t.closest('[data-p31-pricelist]')) { priceListWindow(); return; }
    if ((n = t.closest('[data-p31-pick]'))) { addLine(D.priceList.filter(function (p) { return p.id === n.getAttribute('data-p31-pick'); })[0]); return; }
    if ((n = t.closest('[data-p31-del]'))) {
      var eo = sel(), at = +n.getAttribute('data-p31-del'), gone = eo.lines.splice(at, 1)[0];
      recalc(eo); render();
      toast('Usunięto pozycję: ' + gone.what, { undo: function () { eo.lines.splice(at, 0, gone); recalc(eo); render(); } });
      return;
    }
    if ((n = t.closest('[data-p31-pdf]'))) { var po = D.offer(n.getAttribute('data-p31-pdf')), wasFile = po.file || null; po.file = { name: 'Oferta ' + po.version + ' - ' + dealOf(po).title.split(' - ').pop() + '.pdf', bytes: 1200000 + po.lines.length * 140000 }; D.putOffer(po); render(); toast('Zapisany plik: ' + po.file.name, { icon: 'file-pdf', undo: function () { po.file = wasFile; D.putOffer(po); render(); } }); return; }
    if ((n = t.closest('[data-p31-download]'))) { toast('Pobieranie PDF oferty ' + D.offer(n.getAttribute('data-p31-download')).version + ' (podpisany adres, ważny 5 min)', { icon: 'download', tone: 'info' }); return; }
    if ((n = t.closest('[data-p31-act]'))) { body.querySelectorAll('.p31-act.is-active').forEach(function (x) { x.classList.remove('is-active'); }); n.classList.add('is-active'); activityCtx(n.getAttribute('data-p31-act')); return; }
    if (t.closest('[data-menu]')) return;
    if ((n = t.closest('[data-p31-ver]'))) { selId = n.getAttribute('data-p31-ver'); render(); url(); }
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
  // a scene of the hospital offer needs both versions of the story; the others keep whatever was clicked before
  var story = ['akceptacja', 'porownanie', 'pdf', 'bez-finansow'].indexOf(sc.scene) >= 0 && !sc.param('oferta');
  if (sc.scene === 'akceptacja' || (story && D.deal('sz-bms').offers.length < 2)) CS.demo('zgoda');
  // the steel works asked for a lower price: a new version, agreed this morning
  if (sc.scene === 'wysylka') {
    var hut = D.deal('huta-utrzymanie'); hut.offers.slice(2).forEach(D.removeOffer);
    var v3 = D.addOffer(hut.id, D.offer('hut-v2'), 'ol'); v3.lines[0].price = 62000; v3.date = '2026-12-02'; v3.changes = 'cena utrzymania 64 000 → 62 000 zł'; D.sumOffer(v3); D.putOffer(v3); D.patchDeal(hut.id, { offers: hut.offers, value: v3.revenue });
    CS.askConsent(v3, 'ol', '2026-12-02T16:05'); var ask = CS.consent(hut.id); if (ask) CS.complete(ask.c, ask.t, ask.n.out[0].id, ask.who, '', Object.assign({}, ask.c.vals), '2026-12-03T09:12');
    CS.save(); selId = v3.id;
  }
  var deals = dealsWithOffers();
  var deep = sc.param('oferta');
  if (deep && D.offer(deep) && deals.some(function (d) { return d.id === D.offer(deep).deal; })) selId = deep;
  else if (!selId && deals.length) { var first = story && deals.filter(function (d) { return d.id === 'sz-bms'; })[0] || deals[0]; selId = first.offers[first.offers.length - 1]; }
  if (sc.scene === 'lista' && !deep) mode = 'lista';
  render();
  // ?nowa=<deal id>: the way in from the deal card - a new draft version for that deal
  var fresh = sc.param('nowa') && D.deal(sc.param('nowa'));
  if (fresh && PJ.sales.inScope(fresh)) newVersion(fresh.id);
  if (sc.scene === 'wysylka' && D.offer(selId).state === 'zgoda na wysłanie') sendWindow(selId);
  window.BPM.onOther(function () { render(); });
})();
