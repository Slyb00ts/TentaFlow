// ===== File: p34.js - P34 Kontakty: company card (Energetyka Centrum) with sections supplied by their owners, person card, lists =====
// Application screen of Kontakty in the shell of Projekty (crm-kontakty-projekty-integracja 5.3, 5.4; założenia 22.4): the TentaFlow sidebar
// marks "Kontakty" and the project panel is replaced by the panel of the application (Wszystkie, Firmy, Osoby, Listy, Mapy relacji).
// The company card shows sections of their owners: Osoby i role (Kontakty, contract roles from the contracts service), Szanse (Sprzedaż),
// Umowy (usługa Umów), Projekty, Zgłoszenia SLA, Instalacje (Projekty), Faktury (Rozliczenia), Aktywności (core), Dokumenty (Pliki).
// Every object opens in its owner's application in a new tab (or says so when that application has no screen in this set).
// A section the user has no right to does not exist at all: no empty state, no hint (scene bez-uprawnien: Robert Krawczyk without
// Sprzedaż and Rozliczenia). Scenes: domyslna | bez-uprawnien | osoba (card of Tomasz Grabowski). ?firma=<id>, ?osoba=<id>.
// Data: PJ_DATA (companies, persons, contracts, deals, projects, tickets, installs, lines, budgets, activities, items, slaReport).
// Local only: who reported which ticket (PJ_DATA tickets have no reporter yet, see the report) and what the user adds here.
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var body = doc.querySelector('[data-p34="body"]');
  var noRights = sc.scene === 'bez-uprawnien';
  if (noRights) PJ.setMe('rk');
  // applications the signed-in user may open (RBAC gives access to an application; założenia 22.5)
  var can = { sprzedaz: PJ.canApp('sprzedaz'), rozliczenia: PJ.canApp('rozliczenia') };

  // who reported a ticket: PJ_DATA.tickets[].reporter (person of Kontakty; monitoring has none)
  var REPORTER = {};
  D.tickets.forEach(function (t) { if (t.reporter) REPORTER[t.key] = t.reporter.slice(7); });
  var ROLE_NOTE = { techniczny: 'zgłoszenia i aktualizacje', eskalacyjny: 'przekroczenie terminu', 'bezpieczeństwa': 'advisory CSAF i powiadomienia CRA', informacyjny: 'raport SLA i komunikaty wydań' };
  var ACT = { email: ['mail', 'e-mail'], meeting: ['users', 'spotkanie'], call: ['phone', 'telefon'], note: ['note', 'notatka'], task: ['check-square', 'zaplanowany krok'] };
  var CHANNEL = { email: 'e-mail', telefon: 'telefon', monitoring: 'monitoring' };
  var RISK = { zagrozone: ['warn', 'zagrożone'], przekroczone: ['bad', 'przekroczone'], pauza: ['muted', 'w pauzie'], ok: ['ok', 'w terminie'] };
  var SECTIONS = [
    { id: 'osoby', label: 'Osoby i role', icon: 'users', owner: 'Kontakty' },
    { id: 'zgloszenia', label: 'Zgłoszenia SLA', icon: 'briefcase', owner: 'Projekty' },
    { id: 'projekty', label: 'Projekty', icon: 'folder', owner: 'Projekty' },
    { id: 'instalacje', label: 'Instalacje', icon: 'server', owner: 'Projekty · Wydania' },
    { id: 'dokumenty', label: 'Dokumenty', icon: 'file-text', owner: 'Pliki' },
    { id: 'umowy', label: 'Umowy', icon: 'contract', owner: 'Umowy' },
    { id: 'szanse', label: 'Szanse', icon: 'trending-up', owner: 'Sprzedaż', needs: 'sprzedaz' },
    { id: 'faktury', label: 'Faktury', icon: 'receipt', owner: 'Rozliczenia', needs: 'rozliczenia' },
    { id: 'aktywnosci', label: 'Aktywności', icon: 'activity', owner: 'Aktywności' }
  ].filter(function (s) { return !s.needs || can[s.needs]; });
  var hidden = PJ.ui.get('hiddenSections', []);

  // local additions (Kontakty owns persons and the core service owns activities; the mockup keeps them in memory)
  var acts = D.activities.slice();
  var addedPersons = [];
  var view = sc.param('osoba') || sc.scene === 'osoba' ? { kind: 'osoba', id: sc.param('osoba') || 'grabowski' } : { kind: 'firma', id: sc.param('firma') || 'energetyka' };
  if (view.kind === 'firma' && !D.company(view.id)) view.id = 'energetyka';
  if (view.kind === 'osoba' && !D.person(view.id)) view = { kind: 'firma', id: 'energetyka' };
  var query = '';

  // =============================================================================
  // Data helpers (all derived from PJ_DATA)
  // =============================================================================
  function personsOf(co) { return (co.persons || []).map(function (id) { return D.person(id); }).filter(Boolean).concat(addedPersons.filter(function (p) { return p.company === co.id; })); }
  function contractsOf(co) { return D.contracts.filter(function (c) { return c.client === co.id; }); }
  function dealsOf(co) { return D.deals.filter(function (d) { return d.company === 'company:' + co.id; }); }
  function projectsOf(co) { return D.projects.filter(function (p) { return p.clientId === co.id; }); }
  function ticketsOf(co) { return D.tickets.filter(function (t) { return t.client === co.id; }); }
  function installsOf(co) { return D.installs.filter(function (i) { return i.client === co.id; }); }
  function invoicesOf(co) {
    var out = [];
    projectsOf(co).forEach(function (p) { var b = D.budgets[p.id]; if (b) b.invoices.forEach(function (x) { out.push({ no: x[0], date: x[1], title: x[2], amount: x[3], state: x[4], project: p }); }); });
    return out;
  }
  function activitiesOf(co) { return acts.filter(function (a) { return a.company === 'company:' + co.id; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; }); }
  function documentsOf(co) {
    var seen = {}, out = [];
    projectsOf(co).forEach(function (p) { D.itemsOf(p.id).forEach(function (it) { if (it.type === 'note' || seen[it.name]) return; seen[it.name] = 1; out.push({ it: it, project: p }); }); });
    return out;
  }
  function contractRoles(personId) {
    var out = [];
    D.contracts.forEach(function (c) { c.service && c.service.contacts.forEach(function (x, i) { if (x.person === 'person:' + personId) out.push({ contract: c, role: x.role, order: i + 1 }); }); });
    return out;
  }
  function dealRoles(personId) { return D.deals.map(function (d) { var x = d.people.filter(function (k) { return k[0] === 'person:' + personId; })[0]; return x ? { deal: d, role: x[1] } : null; }).filter(Boolean); }
  function reportedBy(personId) { return D.tickets.filter(function (t) { return REPORTER[t.key] === personId; }); }
  function riskCount(list, r) { return list.filter(function (t) { return t.risk === r; }).length; }
  function pl(iso) { var m = /^(\d{4})-(\d\d)-(\d\d)/.exec(iso); return m ? m[3] + '.' + m[2] + '.' + m[1] : iso; }
  function initials(name) { var p = name.split(' '); return (p[0][0] + (p[1] || ' ')[0]).toUpperCase(); }
  function health(p) {
    if (p.template === 'realizacja' && D.deployment.project === p.id) return ['warn', D.deployment.delay.stream + ' +' + D.deployment.delay.days + ' dni rob.'];
    var t = D.ticketsOf(p.id, true), bad = riskCount(t, 'przekroczone'), warn = riskCount(t, 'zagrozone');
    if (p.template === 'utrzymanie' || (p.template === 'klient' && p.children.length)) return bad ? ['bad', bad + ' ' + PJ.plural(bad, 'zgłoszenie przekroczone', 'zgłoszenia przekroczone', 'zgłoszeń przekroczonych') + ' z ' + t.length] : warn ? ['warn', warn + ' z ' + t.length + ' ' + PJ.plural(t.length, 'zgłoszenia', 'zgłoszeń', 'zgłoszeń') + ' zagrożone'] : ['ok', t.length ? t.length + ' ' + PJ.plural(t.length, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + ' w terminie' : 'bez otwartych zgłoszeń'];
    return ['info', p.next || D.types[p.type].label];
  }
  function projectHref(p) {
    if (p.template === 'realizacja' && D.deployment.project === p.id) return 'p07-roadmapa.html?scene=wdrozenie';
    if (p.modules.indexOf('sla') >= 0 && p.type === 'utrzymanie') return 'p15-sla.html?projekt=' + p.id;
    return 'p03-dane.html?projekt=' + p.id;
  }
  function ownerToast(app, what) { PJ.toast(what + ' otwiera się w aplikacji ' + app + ' (nowa karta). ' + app + ' nie ma ekranu w tym zestawie mockupów.', { tone: 'info', icon: app === 'Sprzedaż' ? 'trending-up' : 'receipt' }); }

  // =============================================================================
  // Panel of Kontakty (instead of the project panel)
  // =============================================================================
  var LISTS = [
    { id: 'klienci', label: 'Klienci z aktywną umową', icon: 'contract', fn: function (r) { return r.kind === 'firma' && r.contract; } },
    { id: 'cra', label: 'Kontakty bezpieczeństwa (CRA)', icon: 'shield', fn: function (r) { return r.kind === 'osoba' && r.roles.indexOf('bezpieczeństwa') >= 0; } },
    { id: 'decydenci', label: 'Decydenci w szansach', icon: 'trending-up', needs: 'sprzedaz', fn: function (r) { return r.kind === 'osoba' && r.deal.indexOf('decydent') >= 0; } }
  ].filter(function (l) { return !l.needs || can[l.needs]; });
  function navBtn(key, label, ic, n) { return '<button class="pj-nav-item" type="button" data-p34-nav="' + key + '">' + icon(ic) + '<span class="pj-nav-label">' + esc(label) + '</span>' + (n !== null && n !== undefined ? '<span class="pj-nav-count">' + n + '</span>' : '') + '</button>'; }
  function renderSide() {
    var side = doc.querySelector('.pj-side');
    if (!side) return;
    Array.prototype.slice.call(side.children).forEach(function (c) { if (!c.classList.contains('pj-resize')) c.remove(); });
    var rows = listRows();
    side.insertAdjacentHTML('beforeend', '<header class="pj-side-head p34-side-head"><span class="pj-switch-ico">' + icon('contact') + '</span><span class="cell-2"><span class="pj-switch-name">Kontakty</span><span class="pj-switch-sub">firmy, osoby i relacje</span></span>' +
      '<div class="pj-side-head-acts"><button class="pj-icon-btn is-sm" type="button" data-pj-toggle="side" aria-label="Zwiń panel Kontaktów" data-tip="Zwiń panel Kontaktów" data-kbd="Mod+\\">' + icon('panel-left') + '</button>' +
      '<button class="pj-icon-btn is-sm" type="button" data-menu="p34-side" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button></div></header>' +
      '<div class="pj-side-scroll">' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-title p34-sec">Widoki</div><div class="pj-sec-body">' +
        navBtn('wszystkie', 'Wszystkie', 'contact', rows.filter(function (r) { return !r.archived; }).length) + navBtn('firmy', 'Firmy', 'building', rows.filter(function (r) { return r.kind === 'firma' && !r.archived; }).length) + navBtn('osoby', 'Osoby', 'user', rows.filter(function (r) { return r.kind === 'osoba'; }).length) + (rows.some(function (r) { return r.archived; }) ? navBtn('zarchiwizowane', 'Zarchiwizowane', 'archive', rows.filter(function (r) { return r.archived; }).length) : '') + '</div></section>' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-title p34-sec">Listy</div><div class="pj-sec-body">' +
        LISTS.map(function (l) { return navBtn('lista:' + l.id, l.label, l.icon, rows.filter(l.fn).length); }).join('') +
        '<button class="pj-nav-item is-ghost" type="button" data-toast="Nowa lista: zapisz bieżące filtry jako listę (wspólną albo prywatną)" data-toast-tone="info">' + icon('plus') + '<span class="pj-nav-label">Nowa lista</span></button></div></section>' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-title p34-sec">Relacje</div><div class="pj-sec-body">' +
        '<button class="pj-nav-item" type="button" data-toast="Mapy relacji: osoby, firmy i ich powiązania na grafie; osobny widok Kontaktów poza tym zestawem" data-toast-tone="info">' + icon('share') + '<span class="pj-nav-label">Mapy relacji</span></button>' +
        '<button class="pj-nav-item" type="button" data-toast="Grupy kapitałowe: Grupa Energetyczna Centrum (1 firma w Kontaktach); osobny widok Kontaktów poza tym zestawem" data-toast-tone="info">' + icon('sitemap') + '<span class="pj-nav-label">Grupy kapitałowe</span><span class="pj-nav-count">1</span></button></div></section>' +
      '<section class="pj-sec" data-open="true"><div class="pj-sec-title p34-sec">Ostatnio otwierane</div><div class="pj-sec-body">' +
        navBtn('firma:energetyka', 'Energetyka Centrum S.A.', 'building') + navBtn('osoba:grabowski', 'Tomasz Grabowski', 'user') + navBtn('firma:szpital', 'Szpital Wojewódzki', 'building') + '</div></section>' +
      '</div><div class="pj-side-foot"><button class="pj-nav-item" type="button" data-toast="Ustawienia Kontaktów: pola firm i osób, role umowne, zgody RODO, deduplikacja" data-toast-tone="info">' + icon('settings') + '<span class="pj-nav-label">Ustawienia Kontaktów</span></button></div>');
    markSide();
  }
  function markSide() {
    var key = view.kind === 'lista' ? view.id : view.kind + ':' + view.id;
    doc.querySelectorAll('[data-p34-nav]').forEach(function (b) {
      var k = b.getAttribute('data-p34-nav');
      var on = k === key || (view.kind === 'lista' && k === view.id) || (k === 'lista:' + view.id);
      b.classList.toggle('active', on);
      if (on) b.setAttribute('aria-current', 'true'); else b.removeAttribute('aria-current');
    });
  }
  PJ.registerMenu('p34-side', function () {
    return [{ label: 'Nowa firma (NIP)…', icon: 'building', run: function () { newCompany(); } }, { label: 'Nowa osoba…', icon: 'user-plus', run: function () { newPerson(view.kind === 'firma' ? view.id : 'energetyka'); } },
      { sep: true }, { label: 'Importuj z CSV…', icon: 'upload', run: function () { PJ.toast('Import z CSV: podgląd, mapowanie kolumn i deduplikacja po NIP i e-mailu', { tone: 'info', icon: 'upload' }); } },
      { label: 'Przywróć układ', icon: 'refresh', run: function () { PJ.resetLayout(); } }];
  });

  // =============================================================================
  // Building blocks of the cards
  // =============================================================================
  function section(id, inner, o) {
    var s = SECTIONS.filter(function (x) { return x.id === id; })[0];
    if (!s || hidden.indexOf(id) >= 0) return '';
    o = o || {};
    return '<section class="p34-sec-card" data-sec="' + id + '"><header class="p34-sec-head">' + icon(s.icon) + '<h2>' + esc(o.title || s.label) + '</h2>' + (o.n !== undefined ? '<span class="n">' + o.n + '</span>' : '') +
      '<span class="p34-owner">' + esc(s.owner) + '</span><span class="pj-spacer"></span>' + (o.action || '') + '</header><div class="p34-sec-body">' + inner + '</div><div class="p34-sec-none" hidden>Nic nie pasuje do wyszukiwania.</div></section>';
  }
  function row(o) {
    var tag = o.href ? 'a' : 'button';
    return '<' + tag + ' class="pj-row p34-r' + (o.cls ? ' ' + o.cls : '') + '"' + (o.href ? ' href="' + o.href + '"' : ' type="button"') + (o.attrs ? ' ' + o.attrs : '') + ' data-q="' + esc(PJ.fold(o.q || o.title)) + '">' +
      '<span class="cell-ico"' + (o.t ? ' data-t="' + o.t + '"' : '') + '>' + (o.ico || '') + '</span><span class="cell-2"><span class="cell-title">' + o.title + '</span><span class="cell-sub">' + (o.sub || '') + '</span></span>' +
      (o.meta ? '<span class="pj-row-meta">' + o.meta + '</span>' : '') + (o.href ? '<span class="p34-ext" aria-hidden="true">' + icon('external') + '</span>' : '') + '</' + tag + '>';
  }
  function kpi(label, ic, value, sub, o) {
    o = o || {};
    return '<div class="pj-kpi p34-kpi' + (o.tone ? ' is-' + o.tone : '') + '"><span class="pj-kpi-label">' + icon(ic) + esc(label) + '</span><span class="pj-kpi-value"' + (o.bind ? ' data-bind="' + o.bind + '"' : '') + '>' + value + '</span><span class="pj-kpi-sub">' + sub + '</span></div>';
  }
  function roleChip(text, kind) { return '<span class="p34-role' + (kind ? ' is-' + kind : '') + '">' + esc(text) + '</span>'; }
  function ticketRow(t, noReporter) {
    var info = PJ.entityInfo('ticket:' + t.key), r = RISK[t.risk], clk = t.clocks[t.nextClock];
    return row({ href: info.screen, attrs: 'data-peek="ticket:' + t.key + '"', ico: icon('briefcase'), t: 'client', q: t.key + ' ' + t.title,
      title: '<span class="pj-key">' + t.key + '</span> ' + esc(t.title), sub: PJ.prio(t.p) + ' · ' + esc(PJ.stepLabel(t.proc, t.step)) + (noReporter ? ' · kanał ' + esc(CHANNEL[t.channel] || t.channel) : REPORTER[t.key] ? ' · zgłosił(a) ' + esc(D.person(REPORTER[t.key]).name) : ' · kanał ' + esc(CHANNEL[t.channel] || t.channel)),
      meta: PJ.st(r[0], r[1]) + (clk && !clk.na ? PJ.clock(clk, { size: 'sm' }) : '') });
  }
  function activityRow(a) {
    var k = ACT[a.type] || ['activity', a.type], with_ = a.who ? D.person(a.who.replace(/^person:/, '')) : null, planned = a.state === 'zaplanowana';
    return row({ attrs: 'data-p34-act="' + a.id + '"', ico: icon(k[0]), cls: planned ? 'is-planned' : '', q: a.title + ' ' + (with_ ? with_.name : ''),
      title: esc(a.title), sub: esc(k[1]) + ' · ' + F.dt(a.at) + (with_ ? ' · ' + esc(with_.name) : ''),
      meta: (planned ? PJ.st('info', 'zaplanowana') : '') + (a.by ? PJ.avatar(a.by, { size: 'sm' }) : '') });
  }

  // =============================================================================
  // Company card
  // =============================================================================
  function companyHtml(co) {
    var ks = contractsOf(co), k = ks[0], plan = k && k.plan ? D.plans[k.plan] : null, t = ticketsOf(co), deals = can.sprzedaz ? dealsOf(co) : [], openDeals = deals.filter(function (d) { return d.stage !== 'wygrana' && d.stage !== 'przegrana'; }), inv = can.rozliczenia ? invoicesOf(co) : [];
    var ps = personsOf(co), prj = projectsOf(co), inst = installsOf(co), docs = documentsOf(co), act = activitiesOf(co), isRep = co.id === D.slaReport.client;
    var owner = k && k.commercial ? D.person(k.commercial.owner) : null;
    var head = '<header class="p34-head"><span class="p34-logo">' + esc(initials(co.short + ' ' + co.name.split(' ')[1])) + '</span><div class="p34-head-main">' +
      '<div class="p34-head-kicker">' + icon('building') + '<span>Firma</span>' + (k ? PJ.st('ok', 'klient · aktywna umowa') : PJ.st('muted', 'bez umowy')) + (co.archived ? PJ.st('warn', 'zarchiwizowana ' + F.date(co.archived.at.slice(0, 10))) : '') + '</div>' +
      '<div class="p34-head-row"><h1>' + esc(co.name) + '</h1><button class="pj-icon-btn" type="button" data-menu="p34-company" data-ref="' + co.id + '" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="p34-facts"><span>NIP <b>' + esc(co.nip) + '</b><button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(co.nip) + '" data-copy-label="NIP skopiowany" aria-label="Kopiuj NIP" data-tip="Kopiuj NIP">' + icon('copy') + '</button></span>' +
        '<span>' + icon('globe') + esc(co.country) + ' · ' + esc(co.tz) + '</span>' +
        (co.group ? '<span>' + icon('sitemap') + '<button class="pj-link" type="button" data-toast="Grupa kapitałowa ' + esc(co.group) + ': spółka matka i zależne; widok Grup kapitałowych poza tym zestawem" data-toast-tone="info">' + esc(co.group) + '</button></span>' : '') +
        (owner ? '<span>' + icon('user') + 'opiekun ' + PJ.who(owner.id, { size: 'sm' }) + '</span>' : '') + '</div></div></header>';
    var kpis = '<div class="pj-kpis p34-kpis">' +
      (k ? kpi('Umowa', 'contract', '<span class="p34-kpi-key">' + esc(k.id) + '</span>', esc(plan ? plan.name : 'bez części serwisowej'), { tip: 'obowiązuje do ' + pl(k.to) }) : '') +
      kpi('Zgłoszenia', 'briefcase', t.length, 'otwarte · ' + (['zagrozone', 'przekroczone', 'pauza'].filter(function (r) { return riskCount(t, r); }).map(function (r) { return riskCount(t, r) + ' ' + RISK[r][1]; }).join(' · ') || 'w terminie'), { tone: riskCount(t, 'przekroczone') ? 'bad' : riskCount(t, 'zagrozone') ? 'warn' : '' }) +
      (co.slaLast ? kpi('SLA', 'gauge', esc(co.slaLast.value), esc(co.slaLast.month) + ' · cel ' + esc(plan ? plan.target.split(' ')[0] : '-') + (isRep ? ' · kredyt <span data-bind="report.credit">' + esc(D.slaReport.credit) + '</span>' : ''), { tone: co.slaLast.ok ? 'ok' : 'bad', bind: isRep ? 'report.pct' : null }) : '') +
      (can.sprzedaz ? kpi('Szanse', 'trending-up', F.int(openDeals.reduce(function (a, d) { return a + d.weighted; }, 0)) + ' <small>zł</small>', openDeals.length + ' ' + PJ.plural(openDeals.length, 'aktywna', 'aktywne', 'aktywnych') + ' · wartość ważona · Sprzedaż') : '') +
      (can.rozliczenia ? kpi('Faktury', 'receipt', F.int(inv.filter(function (x) { return x.state !== 'zapłacona'; }).reduce(function (a, x) { return a + x.amount; }, 0)) + ' <small>zł</small>', (function (n) { return 'do zapłaty · ' + n + ' ' + PJ.plural(n, 'zapłacona', 'zapłacone', 'zapłaconych'); })(inv.filter(function (x) { return x.state === 'zapłacona'; }).length) + ' · Rozliczenia') : '') +
      '</div>';

    var osoby = section('osoby', ps.map(function (p) {
      var cr = contractRoles(p.id), dr = can.sprzedaz ? dealRoles(p.id) : [];
      return row({ attrs: 'data-p34-person="' + p.id + '" data-peek="person:' + p.id + '"', ico: '<span class="p34-av">' + esc(p.initials || initials(p.name)) + '</span>', q: p.name + ' ' + p.title + ' ' + p.email,
        title: esc(p.name), sub: esc(p.title) + ' · ' + esc(p.email),
        meta: '<span class="p34-roles">' + cr.map(function (x) { return roleChip(x.role + ' · ' + x.contract.id, 'contract'); }).join('') + dr.map(function (x) { return roleChip(x.role + ' · szansa', 'deal'); }).join('') + (!cr.length && !dr.length ? '<span class="pj-muted">bez roli</span>' : '') + '</span>' });
    }).join(''), { n: ps.length, action: '<button class="pj-link" type="button" data-p34="add-person" data-ref="' + co.id + '">' + icon('user-plus', 'icon-sm') + ' Dodaj osobę</button>' });

    var umowy = section('umowy', ks.map(function (c) {
      var p = D.plans[c.plan], k2 = c.commercial || {};
      return row({ href: 'p14-umowy.html?umowa=' + c.id, attrs: 'data-peek="contract:' + c.id + '"', ico: icon('contract'), q: c.id + ' ' + c.typeLabel,
        title: '<span class="pj-key">' + esc(c.id) + '</span> · ' + esc(c.typeLabel), sub: esc(p ? p.name : 'bez części serwisowej') + ' · ' + F.date(c.from) + ' - ' + F.date(c.to),
        meta: c.draft ? PJ.st('warn', 'szkic') : PJ.st('ok', 'obowiązuje') }) +
        '<div class="p34-note">' + icon('refresh', 'icon-sm') + '<span>Odnowienie: ' + esc(k2.renewal && k2.renewal !== '-' ? k2.renewal : 'bez zapisu') + (can.sprzedaz && k2.valueNote ? '. Wartość: ' + esc(k2.valueNote) + ' (Sprzedaż)' : '') + '.</span></div>';
    }).join('') || '<div class="pj-muted p34-small">Firma nie ma umowy.</div>', { n: ks.length, action: '<a class="pj-link" href="p14-umowy.html' + (ks.length ? '' : '?scene=nowa&firma=' + co.id) + '">' + (ks.length ? 'Umowy i SLA ' : 'Dodaj umowę ') + icon('external', 'icon-sm') + '</a>' });

    var szanse = section('szanse', deals.map(function (d) {
      return row({ attrs: 'data-p34-deal="' + d.id + '" data-peek="deal:' + d.id + '"', ico: icon('trending-up'), q: d.title + ' ' + d.stage,
        title: esc(d.title), sub: esc(d.stage) + ' · ' + esc(d.valueNote || F.int(d.value) + ' zł') + ' · ' + d.probability + '%' + (d.next ? ' · następny krok: ' + esc(d.next.what) + ' ' + F.date(d.next.due) : ''),
        meta: '<span>' + PJ.avatar(d.owner, { size: 'sm' }) + '</span>' });
    }).join('') + '<div class="p34-note">' + icon('history', 'icon-sm') + ' ' + (deals.length > openDeals.length ? 'Zamknięte szanse (wygrane i przegrane) są w historii firmy w Sprzedaży.' : 'Brak zamkniętych szans tej firmy.') + '</div>', { n: deals.length, action: '<button class="pj-link" type="button" data-p34="open-sales">Otwórz w Sprzedaży ' + icon('external', 'icon-sm') + '</button>' });

    var root = prj.filter(function (p) { return !p.parent; });
    var projekty = section('projekty', root.map(function (p) {
      return [p].concat(p.children.map(function (id) { return D.project(id); })).map(function (x, i) {
        var h = health(x);
        return row({ href: projectHref(x), attrs: 'data-peek="project:' + x.id + '"', cls: i ? 'is-sub' : '', ico: icon(D.types[x.type].icon), q: x.fullName + ' ' + x.key,
          title: esc(x.name), sub: '<span class="pj-key">' + esc(x.key || '') + '</span> · ' + esc(D.types[x.type].label) + ' · PM ' + esc(D.person(x.pm).name) + (x.golive ? ' · go-live ' + F.date(x.golive) : ''), meta: PJ.st(h[0], h[1]) });
      }).join('');
    }).join('') || '<div class="pj-muted p34-small">Firma nie ma projektu.</div>', { n: prj.length });

    var sorted = t.slice().sort(function (a, b) { var o = { przekroczone: 0, zagrozone: 1, pauza: 2, ok: 3 }; return o[a.risk] - o[b.risk] || (a.p < b.p ? -1 : 1); });
    var root0 = root[0];
    var zgl = section('zgloszenia', '<div class="p34-sla">' +
      '<div class="p34-sla-n"><b>' + t.length + '</b><span>otwartych</span></div>' + ['zagrozone', 'przekroczone', 'pauza'].map(function (r) { return '<div class="p34-sla-n is-' + RISK[r][0] + '"><b>' + riskCount(t, r) + '</b><span>' + RISK[r][1] + '</span></div>'; }).join('') +
      (co.slaLast ? '<a class="p34-sla-month' + (co.slaLast.ok ? ' is-ok' : ' is-bad') + '" href="' + (isRep ? 'p15-sla.html?scene=raport' : 'p15-sla.html') + '"><span>wynik SLA · ' + esc(co.slaLast.month) + '</span><b' + (isRep ? ' data-bind="report.pct"' : '') + '>' + esc(co.slaLast.value) + '</b><small>' + (isRep ? 'P1-P2 w terminie ' + D.slaReport.p1p2Ok + ' z ' + D.slaReport.p1p2 + ' · cel ' + esc(D.slaReport.target) + ' · kredyt ' + esc(D.slaReport.credit) : 'cel ' + esc(plan.target)) + '</small></a>' : '') + '</div>' +
      sorted.slice(0, 5).map(ticketRow).join('') + (t.length > 5 ? '<a class="pj-link p34-more" href="p15-sla.html' + (root0 ? '?projekt=' + root0.id : '') + '">Wszystkie zgłoszenia (' + t.length + ') ' + icon('external', 'icon-sm') + '</a>' : ''),
      { n: t.length, action: '<a class="pj-link" href="p15-sla.html' + (root0 ? '?projekt=' + root0.id : '') + '">Pulpit SLA ' + icon('external', 'icon-sm') + '</a>' });

    var instalacje = section('instalacje', inst.map(function (i) {
      var line = D.lines.filter(function (l) { return l.product === i.product && i.version.indexOf(l.id + '.') === 0; })[0];
      var left = line && line.supportTo ? Math.round((D.time.toMin(line.supportTo) - D.time.now()) / 1440) : null;
      return row({ href: 'p08-wydania.html', attrs: 'data-peek="install:' + i.id + '"', ico: icon('server'), q: i.env + ' ' + i.version,
        title: 'NextApp <span class="pj-key">' + esc(i.version) + '</span> · ' + esc(i.env), sub: 'od ' + F.date(i.since) + (line ? ' · linia ' + line.id + ' wspierana do ' + F.date(line.supportTo) : ''),
        meta: left !== null && left < 60 ? PJ.st('warn', 'koniec wsparcia za ' + left + ' dni') : PJ.st('ok', line ? line.state : '') });
    }).join('') || '<div class="pj-muted p34-small">Brak instalacji.</div>', { n: inst.length });

    var faktury = section('faktury', inv.map(function (x) {
      return row({ attrs: 'data-p34-invoice="' + esc(x.no) + '"', ico: icon('receipt'), q: x.no + ' ' + x.title,
        title: esc(x.title), sub: '<span class="pj-key">' + esc(x.no) + '</span> · ' + F.date(x.date) + ' · ' + esc(x.project.fullName),
        meta: '<b class="p34-amount">' + F.int(x.amount) + ' zł</b>' + PJ.st(x.state === 'zapłacona' ? 'ok' : 'info', x.state) });
    }).join('') + (k && k.commercial ? '<div class="p34-note">' + icon('refresh', 'icon-sm') + ' Abonament serwisowy ' + esc(k.id) + ': ' + esc(k.commercial.invoicing.split(';')[0]) + ' (harmonogram w Rozliczeniach).</div>' : ''),
      { n: inv.length, action: '<button class="pj-link" type="button" data-p34="open-billing">Otwórz w Rozliczeniach ' + icon('external', 'icon-sm') + '</button>' });

    var plannedActs = act.filter(function (a) { return a.state === 'zaplanowana'; }).reverse(), doneActs = act.filter(function (a) { return a.state !== 'zaplanowana'; });
    var aktywnosci = section('aktywnosci', (plannedActs.length ? '<div class="p34-grp">Zaplanowane</div>' + plannedActs.map(activityRow).join('') : '') + '<div class="p34-grp">Ostatnie</div>' + doneActs.slice(0, 6).map(activityRow).join(''),
      { n: act.length, action: '<button class="pj-link" type="button" data-p34="new-activity">' + icon('plus', 'icon-sm') + ' Dodaj</button>' });

    var dokumenty = section('dokumenty', '<div data-p34="docs">' + docs.map(function (d, i) {
      var ty = D.itemTypes[d.it.type] || D.itemTypes.file;
      return row({ attrs: 'data-entity="item:' + d.it.id + '" data-peek="item:' + d.it.id + '"', cls: i >= 5 ? 'is-more' : '', ico: icon(ty.icon), q: d.it.name,
        title: esc(d.it.name), sub: esc(d.project.fullName) + ' · ' + F.date(d.it.added.at) + ' · ' + F.bytes(d.it.bytes) });
    }).join('') + '</div>' + (docs.length > 5 ? '<button class="pj-link p34-more" type="button" data-p34="docs-more">Pokaż wszystkie (' + docs.length + ')</button>' : ''), { n: docs.length });

    return head + kpis + '<div class="p34-cols"><div class="p34-col">' + osoby + zgl + projekty + instalacje + dokumenty + '</div><div class="p34-col">' + umowy + szanse + faktury + aktywnosci + '</div></div>';
  }

  // =============================================================================
  // Person card
  // =============================================================================
  function personHtml(p) {
    var co = D.company(p.company), cr = contractRoles(p.id), dr = can.sprzedaz ? dealRoles(p.id) : [], rep = reportedBy(p.id), act = acts.filter(function (a) { return a.who === 'person:' + p.id; }).sort(function (a, b) { return a.at < b.at ? 1 : -1; });
    var isSec = cr.some(function (x) { return x.role === 'bezpieczeństwa'; });
    var head = '<header class="p34-head"><span class="p34-logo is-person">' + esc(p.initials || initials(p.name)) + '</span><div class="p34-head-main">' +
      '<div class="p34-head-kicker">' + icon('user') + '<span>Osoba kontaktowa</span>' + (cr.length ? PJ.st('ok', 'kontakt umowy') : '') + (isSec ? PJ.st('conf', 'kontakt bezpieczeństwa') : '') + '</div>' +
      '<div class="p34-head-row"><h1>' + esc(p.name) + '</h1><button class="pj-icon-btn" type="button" data-menu="p34-person" data-ref="' + p.id + '" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="p34-facts"><span>' + esc(p.title) + ' · <button class="pj-link" type="button" data-p34-open="firma:' + co.id + '" data-peek="company:' + co.id + '">' + esc(co.name) + '</button></span>' +
        '<span>' + icon('mail') + esc(p.email) + '<button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(p.email) + '" data-copy-label="Adres skopiowany" aria-label="Kopiuj e-mail" data-tip="Kopiuj e-mail">' + icon('copy') + '</button></span>' +
        (p.phone ? '<span>' + icon('phone') + esc(p.phone) + '</span>' : '') + '</div></div></header>';
    var props = '<section class="p34-sec-card"><header class="p34-sec-head">' + icon('contact') + '<h2>Dane</h2><span class="p34-owner">Kontakty</span></header><div class="p34-sec-body"><dl class="pj-props p34-props">' +
      '<dt>Firma</dt><dd>' + esc(co.name) + '</dd><dt>Stanowisko</dt><dd>' + esc(p.title) + '</dd><dt>E-mail</dt><dd>' + esc(p.email) + '</dd>' + (p.phone ? '<dt>Telefon</dt><dd>' + esc(p.phone) + '</dd>' : '') +
      '<dt>Podstawa RODO</dt><dd>wykonanie umowy ' + esc(cr.length ? cr[0].contract.id : '') + ' (art. 6 ust. 1 lit. b)</dd><dt>Konto TentaFlow</dt><dd><span class="pj-muted">brak; kontakt tylko e-mailem i telefonicznie</span></dd></dl></div></section>';
    var roles = section('umowy', cr.map(function (x) {
      return row({ href: 'p14-umowy.html?umowa=' + x.contract.id, attrs: 'data-peek="contract:' + x.contract.id + '"', ico: icon('contract'), q: x.contract.id + ' ' + x.role,
        title: 'kontakt <b>' + esc(x.role) + '</b> w <span class="pj-key">' + esc(x.contract.id) + '</span>', sub: esc(ROLE_NOTE[x.role] || '') + ' · ' + esc(D.plans[x.contract.plan].name) + (x.role === 'techniczny' || x.role === 'eskalacyjny' ? ' · eskalacja u klienta: krok ' + (x.role === 'techniczny' ? 1 : 2) : ''),
        meta: PJ.st('ok', 'obowiązuje') });
    }).join('') || '<div class="pj-muted p34-small">Nie jest kontaktem żadnej umowy.</div>', { title: 'Role w umowach', n: cr.length });
    var deals = section('szanse', dr.map(function (x) {
      return row({ attrs: 'data-p34-deal="' + x.deal.id + '" data-peek="deal:' + x.deal.id + '"', ico: icon('trending-up'), q: x.deal.title, title: esc(x.deal.title), sub: 'rola: <b>' + esc(x.role) + '</b> · ' + esc(x.deal.stage), meta: '' });
    }).join('') || '<div class="pj-muted p34-small">Nie występuje w szansach.</div>', { title: 'Role w szansach', n: dr.length });
    var tickets = section('zgloszenia', rep.map(function (t) { return ticketRow(t, true); }).join('') || '<div class="pj-muted p34-small">Nie zgłaszał(a) zgłoszeń.</div>', { title: 'Zgłoszenia, które zgłosił(a)', n: rep.length });
    var acts2 = section('aktywnosci', act.map(activityRow).join('') || '<div class="pj-muted p34-small">Brak aktywności z tą osobą.</div>', { n: act.length, action: '<button class="pj-link" type="button" data-p34="new-activity">' + icon('plus', 'icon-sm') + ' Dodaj</button>' });
    return head + '<div class="p34-cols"><div class="p34-col">' + roles + tickets + props + '</div><div class="p34-col">' + deals + acts2 + '</div></div>';
  }

  // =============================================================================
  // Lists (Wszystkie, Firmy, Osoby, saved lists): one table
  // =============================================================================
  function listRows() {
    var out = [];
    D.companies.forEach(function (co) {
      var ks = contractsOf(co);
      out.push({ id: 'company:' + co.id, kind: 'firma', archived: !!co.archived, name: co.name, sub: 'NIP ' + co.nip, firm: co.group || '-', roles: '', deal: '', contract: ks.length ? ks[0].id : '', contact: ks.length ? ks[0].id + ' · ' + D.plans[ks[0].plan].name : 'bez umowy', n: personsOf(co).length });
    });
    D.persons.concat(addedPersons).forEach(function (p) {
      var cr = contractRoles(p.id), dr = can.sprzedaz ? dealRoles(p.id) : [];
      out.push({ id: 'person:' + p.id, kind: 'osoba', name: p.name, sub: p.title, firm: D.company(p.company).name, roles: cr.map(function (x) { return x.role; }).join(', '), deal: dr.map(function (x) { return x.role; }).join(', '), contract: '', contact: p.email, n: null });
    });
    return out;
  }
  var tableHost = null, table = null;
  function ensureTable() {
    if (table) return;
    tableHost = doc.createElement('div');
    tableHost.className = 'p34-table';
    body.appendChild(tableHost);
    table = PJ.table(tableHost, {
      name: 'kontakty', label: 'Kontakty', rows: listRows(), rowHeight: 48,
      columns: [
        { key: 'name', label: 'Nazwa', flex: 220, grow: 2, priority: 1, render: function (r) { return '<span class="cell-ico">' + icon(r.kind === 'firma' ? 'building' : 'user') + '</span><span class="cell-2"><span class="cell-title">' + esc(r.name) + '</span><span class="cell-sub">' + esc(r.sub) + '</span></span>'; } },
        { key: 'kind', label: 'Rodzaj', width: 90, priority: 3, render: function (r) { return r.kind === 'firma' ? 'Firma' : 'Osoba'; } },
        { key: 'firm', label: 'Firma / grupa', flex: 180, priority: 2, render: function (r) { return '<span class="pj-muted">' + esc(r.firm) + '</span>'; } },
        { key: 'roles', label: 'Role umowne', flex: 150, priority: 2, render: function (r) { return r.kind === 'firma' ? (r.contract ? PJ.st('ok', 'klient') : PJ.st('muted', 'bez umowy')) : r.roles.split(', ').filter(Boolean).map(function (x) { return roleChip(x, 'contract'); }).join('') + r.deal.split(', ').filter(Boolean).map(function (x) { return roleChip(x, 'deal'); }).join(''); } },
        { key: 'contact', label: 'Umowa / e-mail', flex: 200, priority: 4, render: function (r) { return '<span class="pj-muted">' + esc(r.contact) + '</span>'; } }
      ],
      search: function (r) { return r.name + ' ' + r.sub + ' ' + r.firm + ' ' + r.contact; },
      onOpen: function (r) { quick(r.id); },
      onEnter: function (r) { var k = r.id.split(':'); open(k[0] === 'company' ? 'firma' : 'osoba', k[1]); },
      foot: function (vis, allRows) { return vis.length + ' z ' + allRows.length + ' · firmy i osoby z Kontaktów; Enter otwiera kartę'; },
      empty: function () { return '<div class="pj-empty">' + icon('contact') + '<b>Nic nie pasuje</b><span>Zmień tekst wyszukiwania albo listę.</span></div>'; }
    });
  }

  // =============================================================================
  // Context panel: quick look at a person, company, activity
  // =============================================================================
  function quick(ref) {
    var kind = ref.split(':')[0], id = ref.split(':')[1];
    if (kind === 'company') return quickCompany(id);
    if (kind === 'person') return quickPerson(id);
  }
  function quickPerson(id) {
    var p = D.person(id) || addedPersons.filter(function (x) { return x.id === id; })[0];
    if (!p) return;
    var cr = contractRoles(id), dr = can.sprzedaz ? dealRoles(id) : [], rep = reportedBy(id);
    PJ.ctx({ type: 'Osoba · ' + D.company(p.company).short, icon: 'user', title: p.name, sub: esc(p.title), openTab: { id: 'kontakt:osoba:' + id, icon: 'user', title: p.name, render: function (h) { renderCardInto(h, { kind: 'osoba', id: id }); } },
      menu: function () { return personMenu(p); },
      tabs: [{ id: 'osoba', label: 'Osoba', render: function () {
        return '<dl class="pj-props"><dt>E-mail</dt><dd>' + esc(p.email) + '</dd>' + (p.phone ? '<dt>Telefon</dt><dd>' + esc(p.phone) + '</dd>' : '') + '<dt>Firma</dt><dd>' + esc(D.company(p.company).name) + '</dd></dl>' +
          '<section><div class="pj-sec-title">' + icon('contract') + 'Role w umowach<span class="n">' + cr.length + '</span></div>' + (cr.map(function (x) { return '<a class="pj-row" href="p14-umowy.html?umowa=' + x.contract.id + '"><span class="cell-ico">' + icon('contract') + '</span><span class="cell-2"><span class="cell-title">' + esc(x.role) + ' · ' + esc(x.contract.id) + '</span><span class="cell-sub">' + esc(ROLE_NOTE[x.role] || '') + '</span></span></a>'; }).join('') || '<div class="pj-muted p34-small">brak</div>') + '</section>' +
          (dr.length ? '<section><div class="pj-sec-title">' + icon('trending-up') + 'Role w szansach</div>' + dr.map(function (x) { return '<div class="p34-small">' + esc(x.deal.title) + ' · <b>' + esc(x.role) + '</b></div>'; }).join('') + '</section>' : '') +
          (rep.length ? '<section><div class="pj-sec-title">' + icon('briefcase') + 'Zgłosił(a)<span class="n">' + rep.length + '</span></div>' + rep.map(function (t) { return PJ.rowHtml('ticket:' + t.key); }).join('') + '</section>' : '') +
          '<div class="pj-actions p34-ctx-acts"><button class="btn btn-sm" type="button" data-p34-open="osoba:' + id + '">' + icon('user') + 'Otwórz kartę osoby</button></div>';
      } }] });
  }
  function quickCompany(id) {
    var co = D.company(id), ks = contractsOf(co);
    PJ.ctx({ type: 'Firma', icon: 'building', key: 'NIP ' + co.nip, title: co.name, sub: ks.length ? PJ.st('ok', 'klient · ' + ks[0].id) : PJ.st('muted', 'bez umowy'),
      openTab: { id: 'kontakt:firma:' + id, icon: 'building', title: co.short, render: function (h) { renderCardInto(h, { kind: 'firma', id: id }); } },
      menu: function () { return companyMenu(co); },
      tabs: [{ id: 'firma', label: 'Firma', render: function () {
        return '<dl class="pj-props"><dt>Kraj, strefa</dt><dd>' + esc(co.country) + ' · ' + esc(co.tz) + '</dd>' + (co.group ? '<dt>Grupa</dt><dd>' + esc(co.group) + '</dd>' : '') + '<dt>Osoby</dt><dd>' + personsOf(co).length + '</dd><dt>Zgłoszenia</dt><dd>' + ticketsOf(co).length + ' otwartych</dd></dl>' +
          '<div class="pj-actions p34-ctx-acts"><button class="btn btn-sm" type="button" data-p34-open="firma:' + id + '">' + icon('building') + 'Otwórz kartę firmy</button></div>';
      } }] });
  }
  function quickActivity(id) {
    var a = acts.filter(function (x) { return x.id === id; })[0];
    if (!a) return;
    var k = ACT[a.type] || ['activity', a.type], w = a.who ? D.person(a.who.replace(/^person:/, '')) : null, proj = D.project(a.project);
    var refHtml = '';
    if (a.ref) {
      var kind = a.ref.split(':')[0];
      if ((kind === 'deal' || kind === 'offer') && !can.sprzedaz) refHtml = '';
      else { var info = PJ.entityInfo(a.ref); if (info) refHtml = kind === 'ticket' ? '<a class="pj-link" href="' + info.screen + '">' + esc(info.key + ' ' + info.title) + '</a>' : '<button class="pj-link" type="button" data-peek="' + esc(a.ref) + '" data-p34-ref="' + esc(a.ref) + '">' + esc(info.title) + '</button>'; }
    }
    PJ.ctx({ type: 'Aktywność · ' + k[1], icon: k[0], title: a.title, sub: a.state === 'zaplanowana' ? PJ.st('info', 'zaplanowana') : PJ.st('ok', 'wykonana'),
      menu: function () { return [{ label: a.state === 'zaplanowana' ? 'Oznacz jako wykonaną' : 'Oznacz jako zaplanowaną', icon: 'check', run: function () { var b = a.state; a.state = b === 'zaplanowana' ? 'wykonana' : 'zaplanowana'; render(); quickActivity(id); PJ.toast('Aktywność: ' + a.state, { undo: function () { a.state = b; render(); quickActivity(id); } }); } },
        { label: 'Kopiuj odnośnik', icon: 'link', run: function () { PJ.copy('activity:' + a.id, 'Odnośnik skopiowany'); } }]; },
      tabs: [{ id: 'akt', label: 'Aktywność', render: function () {
        return '<dl class="pj-props"><dt>Kiedy</dt><dd>' + F.dt(a.at) + '</dd>' + (w ? '<dt>Z kim</dt><dd>' + esc(w.name) + ' <span class="pj-muted">' + esc(w.title) + '</span></dd>' : '') + (a.by ? '<dt>Kto</dt><dd>' + PJ.who(a.by, { size: 'sm' }) + '</dd>' : '') +
          (a.dir ? '<dt>Kierunek</dt><dd>' + (a.dir === 'in' ? 'przychodzący' : 'wychodzący') + '</dd>' : '') + (proj ? '<dt>Projekt</dt><dd>' + esc(proj.fullName) + '</dd>' : '') + (refHtml ? '<dt>Dotyczy</dt><dd>' + refHtml + '</dd>' : '') + (a.note ? '<dt>Notatka</dt><dd>' + esc(a.note) + '</dd>' : '') + '</dl>' +
          '<p class="pj-muted p34-small">Aktywności są usługą core: ta sama pozycja jest w Projektach (moduł Aktywności), w Sprzedaży i w Kalendarzu.</p>';
      } }] });
  }

  // =============================================================================
  // Menus and windows
  // =============================================================================
  function companyMenu(co) {
    return [{ label: 'Edytuj firmę…', icon: 'edit', run: function () { editCompany(co); } }, { label: 'Dodaj osobę…', icon: 'user-plus', run: function () { newPerson(co.id); } },
      { label: 'Kopiuj odnośnik', icon: 'link', run: function () { PJ.copy('company:' + co.id, 'Odnośnik skopiowany'); } },
      { label: 'Nowa umowa…', icon: 'contract', run: function () { window.open('p14-umowy.html?scene=nowa', '_blank', 'noopener'); } },
      { sep: true }, co.archived ? { label: 'Przywróć firmę', icon: 'restore', run: function () { setArchived(co, false); } } : { label: 'Archiwizuj firmę…', icon: 'archive', danger: true, run: function () { archiveCompany(co); } }];
  }
  function personMenu(p) {
    return [{ label: 'Edytuj osobę…', icon: 'edit', run: function () { editPerson(p); } }, { label: 'Kopiuj e-mail', icon: 'copy', run: function () { PJ.copy(p.email, 'Adres skopiowany'); } }, { label: 'Nowa aktywność z osobą…', icon: 'activity', run: function () { newActivity(p.id); } },
      { label: 'Pokaż firmę', icon: 'building', run: function () { open('firma', p.company); } },
      { sep: true }, { label: 'Pseudonimizuj (RODO)…', icon: 'eye-off', danger: true, run: function () { pseudonymize(p); } }];
  }
  PJ.registerMenu('p34-company', function (a, id) { return companyMenu(D.company(id)); });
  PJ.registerMenu('p34-person', function (a, id) { return personMenu(D.person(id)); });
  PJ.registerMenu('p34-sections', function () {
    return [{ header: view.kind === 'firma' ? 'Sekcje karty firmy' : 'Sekcje karty' }].concat(SECTIONS.map(function (s) {
      return { label: s.label, icon: s.icon, end: s.owner, checked: hidden.indexOf(s.id) < 0, keepOpen: true, run: function () {
        var i = hidden.indexOf(s.id); if (i >= 0) hidden.splice(i, 1); else hidden.push(s.id); PJ.ui.set('hiddenSections', hidden); render();
      } };
    })).concat([{ sep: true }, { label: 'Pokaż wszystkie', icon: 'eye', run: function () { hidden = []; PJ.ui.set('hiddenSections', hidden); render(); } }]);
  });
  function editCompany(co) {
    var w = PJ.window({ title: 'Edytuj firmę', icon: 'edit', size: 'sm', body: '<div class="pj-form"><label>Nazwa</label><input class="input" name="name" value="' + esc(co.name) + '" autofocus>' +
      '<label>NIP</label><input class="input" name="nip" value="' + esc(co.nip) + '" readonly aria-readonly="true"><span class="pj-form-hint">' + icon('lock', 'icon-sm') + ' z rejestru firm; zmiana NIP to nowa firma</span>' +
      '<label>Strefa czasowa</label><select class="select" name="tz"><option>Europe/Warsaw</option><option>Europe/Berlin</option><option>Europe/London</option></select><span class="pj-form-hint">Zegary SLA i harmonogramy liczą w strefie firmy</span>' +
      '<label>Grupa kapitałowa</label><input class="input" name="group" value="' + esc(co.group || '') + '"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p34w="save">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p34w="save"]').addEventListener('click', function () {
          var before = { name: co.name, tz: co.tz, group: co.group };
          co.name = bd.querySelector('[name="name"]').value.trim() || co.name; co.tz = bd.querySelector('[name="tz"]').value; co.group = bd.querySelector('[name="group"]').value.trim() || null;
          w.close(); render(); PJ.setHomeTab({ title: co.name, icon: 'building' });
          PJ.toast('Zapisano firmę; Projekty, Sprzedaż i Rozliczenia pokażą nową nazwę (odnośnik company:' + co.id + ' bez zmian)', { undo: function () { co.name = before.name; co.tz = before.tz; co.group = before.group; render(); PJ.setHomeTab({ title: co.name, icon: 'building' }); } });
        });
      } });
  }
  function editPerson(p) {
    var f = [['Imię i nazwisko', 'name'], ['Stanowisko', 'title'], ['E-mail', 'email'], ['Telefon', 'phone']];
    var w = PJ.window({ title: 'Edytuj osobę', icon: 'edit', size: 'sm', body: '<div class="pj-form">' + f.map(function (x) { return '<label>' + x[0] + '</label><input class="input" name="' + x[1] + '" value="' + esc(p[x[1]] || '') + '">'; }).join('') +
      '<span class="pj-form-hint">Role w umowach (techniczny, eskalacyjny, bezpieczeństwa) zmienia się w Umowach i SLA.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p34w="psave">' + icon('check') + 'Zapisz</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p34w="psave"]').addEventListener('click', function () {
          var before = {};
          f.forEach(function (x) { before[x[1]] = p[x[1]]; var v = bd.querySelector('[name="' + x[1] + '"]').value.trim(); if (v) p[x[1]] = v; });
          w.close(); render();
          PJ.toast('Zapisano osobę ' + p.name, { undo: function () { for (var k in before) p[k] = before[k]; render(); } });
        });
      } });
  }
  function archiveCompany(co) {
    var ks = contractsOf(co);
    PJ.impactWindow({ title: 'Archiwizować firmę?', icon: 'building', windowIcon: 'archive', name: co.name, kicker: 'NIP ' + esc(co.nip) + ' · ' + personsOf(co).length + ' ' + PJ.plural(personsOf(co).length, 'osoba', 'osoby', 'osób'),
      blocks: ks.length ? ks.map(function (c) { return 'Aktywna umowa ' + c.id + ' (do ' + F.date(c.to) + '): firmę z aktywną umową archiwizuje się dopiero po jej zakończeniu.'; }).concat(['Dowody SLA i CRA powiązane z firmą są przechowywane ' + D.retention.craYears + ' lat; zamiast usunięcia jest archiwizacja i pseudonimizacja osób.']) : null,
      blockTitle: 'Archiwizacja zablokowana', blockTip: 'Najpierw zakończ umowę firmy',
      gone: [['eye-off', 'Firma znika z list i wyszukiwania Kontaktów', 'odnośniki w Projektach, Sprzedaży i Rozliczeniach zostają z dopiskiem „zarchiwizowana”']],
      stays: [['contract', ks.length + ' ' + PJ.plural(ks.length, 'umowa', 'umowy', 'umów') + ' i ich historia', 'umowy się nie usuwa'], ['folder', projectsOf(co).length + ' ' + PJ.plural(projectsOf(co).length, 'projekt', 'projekty', 'projektów'), 'archiwizujesz je w Projektach']],
      undo: ks.length ? 'Zakończ umowę w Umowach i SLA, a po dacie końca zarchiwizuj firmę.' : '„Cofnij” w komunikacie, a później widok Zarchiwizowane w Kontaktach → menu firmy → Przywróć firmę.',
      alt: ks.length ? { label: 'Pokaż umowę', icon: 'contract', run: function () { window.open('p14-umowy.html?umowa=' + ks[0].id, '_blank', 'noopener'); } } : null,
      confirm: 'Archiwizuj', confirmIcon: 'archive',
      onConfirm: function () { setArchived(co, true); } });
  }
  // the archived company leaves the lists of Kontakty; its card stays readable from links and can be restored
  function setArchived(co, on) {
    if (on) co.archived = { at: D.NOW, by: D.me }; else delete co.archived;
    render(); renderSide();
    PJ.toast(on ? 'Zarchiwizowano firmę ' + co.name + '; odnośniki zostają z dopiskiem „zarchiwizowana”' : 'Przywrócono firmę ' + co.name, { icon: on ? 'archive' : 'restore', undo: function () { setArchived(co, !on); } });
  }
  function pseudonymize(p) {
    var cr = contractRoles(p.id);
    PJ.impactWindow({ title: 'Pseudonimizować osobę?', icon: 'user', windowIcon: 'eye-off', name: p.name, kicker: esc(p.title) + ' · ' + esc(D.company(p.company).name),
      blocks: cr.length ? cr.map(function (x) { return 'Osoba jest kontaktem ' + ({ techniczny: 'technicznym', eskalacyjny: 'eskalacyjnym', handlowy: 'handlowym' }[x.role] || x.role) + ' w umowie ' + x.contract.id + ': najpierw wskaż inną osobę w Umowach i SLA.'; }) : null,
      blockTitle: 'Pseudonimizacja zablokowana', blockTip: 'Najpierw zmień kontakt umowy',
      gone: [['user', 'Imię, nazwisko, e-mail i telefon zostają zastąpione identyfikatorem', 'w Kontaktach, aktywnościach i zgłoszeniach']],
      stays: [['briefcase', reportedBy(p.id).length + ' ' + PJ.plural(reportedBy(p.id).length, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń') + ' i aktywności', 'zostają jako dowody SLA, bez danych osobowych']],
      undo: 'Pseudonimizacja jest nieodwracalna.', alt: cr.length ? { label: 'Pokaż umowę', icon: 'contract', run: function () { window.open('p14-umowy.html?umowa=' + cr[0].contract.id, '_blank', 'noopener'); } } : null,
      confirm: 'Pseudonimizuj', confirmIcon: 'eye-off', typeName: p.name, onConfirm: function () { PJ.toast('Dane osobowe usunięte; identyfikator zostaje w dowodach', { icon: 'eye-off' }); } });
  }
  function newPerson(coId) {
    var co = D.company(coId);
    var w = PJ.window({ title: 'Nowa osoba · ' + co.short, icon: 'user-plus', size: 'sm', body: '<div class="pj-form"><label>Imię i nazwisko</label><input class="input" name="name" placeholder="np. Joanna Nowicka" autofocus>' +
      '<label>Stanowisko</label><input class="input" name="title" placeholder="np. Administrator systemów">' +
      '<label>E-mail</label><input class="input" name="email" type="email" placeholder="imie.nazwisko@firma.pl">' +
      '<label>Telefon</label><input class="input" name="phone" placeholder="+48 …"><span class="pj-form-hint">Rolę w umowie (techniczny, eskalacyjny, bezpieczeństwa) nadaje się w Umowach i SLA: rola należy do umowy, nie do osoby.</span></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p34w="add">' + icon('check') + 'Dodaj osobę</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p34w="add"]').addEventListener('click', function () {
          var n = bd.querySelector('[name="name"]'), e = bd.querySelector('[name="email"]');
          if (n.value.trim().split(/\s+/).length < 2) { n.classList.add('is-invalid'); PJ.toast('Podaj imię i nazwisko', { tone: 'warn' }); return; }
          if (!/^[^@\s]+@[^@\s]+\.[a-z]{2,}$/i.test(e.value.trim())) { e.classList.add('is-invalid'); PJ.toast('Podaj poprawny adres e-mail', { tone: 'warn' }); return; }
          var name = n.value.trim(), p = { id: 'nowa-' + (addedPersons.length + 1), kind: 'contact', name: name, initials: initials(name), company: co.id, title: bd.querySelector('[name="title"]').value.trim() || 'osoba kontaktowa', email: e.value.trim(), phone: bd.querySelector('[name="phone"]').value.trim() || null };
          addedPersons.push(p); w.close(); render(); if (table) table.setRows(listRows());
          PJ.toast('Dodano: ' + name + ' (' + co.short + ')', { undo: function () { addedPersons.splice(addedPersons.indexOf(p), 1); render(); if (table) table.setRows(listRows()); } });
        });
      } });
  }
  function newCompany() {
    var w = PJ.window({ title: 'Nowa firma', icon: 'building', size: 'sm', body: '<div class="pj-form"><label>NIP</label><input class="input" name="nip" placeholder="np. 527-000-11-22" autofocus><span class="pj-form-hint">Nazwę, adres i kraj pobierzemy z rejestru firm po NIP</span>' +
      '<label>Nazwa</label><input class="input" name="name" placeholder="z rejestru"></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p34w="add">' + icon('check') + 'Dodaj firmę</button>',
      onOpen: function (bd) {
        bd.querySelector('[name="nip"]').addEventListener('input', function (e) { var d = e.target.value.replace(/\D/g, ''); bd.querySelector('[name="name"]').value = d.length === 10 ? 'Firma z rejestru (NIP ' + d + ')' : ''; });
        bd.querySelector('[data-p34w="add"]').addEventListener('click', function () {
          var nip = bd.querySelector('[name="nip"]');
          if (nip.value.replace(/\D/g, '').length !== 10) { nip.classList.add('is-invalid'); PJ.toast('NIP ma 10 cyfr', { tone: 'warn' }); return; }
          var name = bd.querySelector('[name="name"]').value, d = nip.value.replace(/\D/g, ''); w.close();
          // a company without a contract: in Kontakty at once, a client after the contract is signed
          var co = { id: 'firma-' + d, ref: 'company:firma-' + d, kind: 'company', name: name, short: name.split(' ').slice(0, 2).join(' '), nip: d.slice(0, 3) + '-' + d.slice(3, 6) + '-' + d.slice(6, 8) + '-' + d.slice(8), country: 'PL', tz: 'Europe/Warsaw', group: null, contacts: [], persons: [] };
          D.companies.push(co); renderSide(); open('firma', co.id);
          PJ.toast('Dodano firmę: ' + name + '. Klientem stanie się po podpisaniu umowy.', { undo: function () { D.companies.splice(D.companies.indexOf(co), 1); renderSide(); open('widok', 'firmy'); } });
        });
      } });
  }
  function newActivity(personId) {
    var co = view.kind === 'firma' ? D.company(view.id) : D.company(D.person(view.id).company), ps = personsOf(co), prj = projectsOf(co);
    var types = ['email', 'call', 'meeting', 'note', 'task'], st = { type: 'call' };
    var w = PJ.window({ title: 'Nowa aktywność · ' + co.short, icon: 'activity', body: '<div class="pj-form"><label>Rodzaj</label><div class="segmented" data-p34w="type">' + types.map(function (t) { return '<button type="button" data-t="' + t + '" class="' + (t === st.type ? 'active' : '') + '">' + icon(ACT[t][0]) + esc(ACT[t][1]) + '</button>'; }).join('') + '</div>' +
      '<label>Kiedy</label><input class="input" name="at" value="03.12.2026 11:00" aria-label="Kiedy (dd.mm.rrrr gg:mm)">' +
      '<label>Z kim</label><select class="select" name="who">' + ps.map(function (p) { return '<option value="' + p.id + '"' + (p.id === (personId || (view.kind === 'osoba' ? view.id : 'grabowski')) ? ' selected' : '') + '>' + esc(p.name) + ' · ' + esc(p.title) + '</option>'; }).join('') + '</select>' +
      '<label>Projekt</label><select class="select" name="project">' + prj.map(function (p) { return '<option value="' + p.id + '">' + esc(p.fullName) + '</option>'; }).join('') + '</select>' +
      '<label>Temat</label><input class="input" name="title" value="Telefon: termin poprawki importu OPC" autofocus><label>Notatka</label><textarea class="textarea" name="note" placeholder="Co ustalono, następny krok"></textarea></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-p34w="add">' + icon('check') + 'Zapisz aktywność</button>',
      onOpen: function (bd) {
        bd.querySelector('[data-p34w="type"]').addEventListener('click', function (e) { var b = e.target.closest('[data-t]'); if (!b) return; st.type = b.getAttribute('data-t'); bd.querySelectorAll('[data-t]').forEach(function (x) { x.classList.toggle('active', x === b); }); });
        bd.querySelector('[data-p34w="add"]').addEventListener('click', function () {
          var m = /^\s*(\d{1,2})\.(\d{1,2})\.(\d{4})\s+(\d{1,2}):(\d{2})\s*$/.exec(bd.querySelector('[name="at"]').value), title = bd.querySelector('[name="title"]').value.trim();
          if (!m) { bd.querySelector('[name="at"]').classList.add('is-invalid'); PJ.toast('Podaj datę i godzinę: dd.mm.rrrr gg:mm', { tone: 'warn' }); return; }
          if (!title) { bd.querySelector('[name="title"]').classList.add('is-invalid'); PJ.toast('Podaj temat aktywności', { tone: 'warn' }); return; }
          var at = m[3] + '-' + ('0' + m[2]).slice(-2) + '-' + ('0' + m[1]).slice(-2) + 'T' + ('0' + m[4]).slice(-2) + ':' + m[5];
          var a = { id: 'a-new-' + acts.length, kind: 'activity', type: st.type, project: bd.querySelector('[name="project"]').value, company: 'company:' + co.id, at: at, who: 'person:' + bd.querySelector('[name="who"]').value, by: D.me, title: title, note: bd.querySelector('[name="note"]').value.trim() || null, state: at > D.NOW ? 'zaplanowana' : 'wykonana' };
          acts.push(a); w.close(); render();
          PJ.toast('Zapisano aktywność: ' + title + ' (widać ją też w Projektach i Kalendarzu)', { undo: function () { acts.splice(acts.indexOf(a), 1); render(); } });
        });
      } });
  }

  // =============================================================================
  // Render and navigation
  // =============================================================================
  var cardHost = doc.createElement('div');
  cardHost.className = 'p34-card';
  body.appendChild(cardHost);
  function renderCardInto(host, v) {
    host.classList.add('p34-card-tab');
    host.innerHTML = '<div class="p34-inner">' + (v.kind === 'osoba' ? personHtml(D.person(v.id) || addedPersons.filter(function (x) { return x.id === v.id; })[0]) : companyHtml(D.company(v.id))) + '</div>';
    PJ.hydrate(host);
  }
  PJ.tabRenderer('kontakt:', function (host, tab) { var p = String(tab.id).split(':'); renderCardInto(host, { kind: p[1], id: p[2] }); });
  function applySearch() {
    var q = PJ.fold(query.trim());
    if (view.kind === 'lista' || view.kind === 'widok') { if (table) table.setSearch(query); return; }
    cardHost.querySelectorAll('.p34-sec-card').forEach(function (s) {
      var rows = s.querySelectorAll('.p34-r'), hit = 0;
      rows.forEach(function (r) { var on = !q || (r.getAttribute('data-q') || '').indexOf(q) >= 0; r.hidden = !on || (r.classList.contains('is-more') && !s.classList.contains('is-all') && !q); if (on) hit++; });
      var none = s.querySelector('.p34-sec-none');
      if (none) none.hidden = !q || !rows.length || hit > 0;
    });
  }
  function render() {
    var isList = view.kind === 'lista' || view.kind === 'widok';
    cardHost.hidden = isList;
    if (isList) {
      ensureTable(); tableHost.hidden = false;
      var l = LISTS.filter(function (x) { return 'lista:' + x.id === view.id; })[0];
      // archived companies leave every list but their own view
      var fl = view.id === 'firmy' ? function (r) { return r.kind === 'firma'; } : view.id === 'osoby' ? function (r) { return r.kind === 'osoba'; } : l ? l.fn : function () { return true; };
      table.setRows(listRows());
      table.setFilter(view.id === 'zarchiwizowane' ? function (r) { return r.archived; } : function (r) { return !r.archived && fl(r); });
      table.fit();
    } else {
      if (tableHost) tableHost.hidden = true;
      var obj = view.kind === 'osoba' ? D.person(view.id) || addedPersons.filter(function (x) { return x.id === view.id; })[0] : D.company(view.id);
      cardHost.innerHTML = '<div class="p34-inner">' + (view.kind === 'osoba' ? personHtml(obj) : companyHtml(obj)) + '</div>';
      PJ.hydrate(cardHost);
    }
    applySearch();
    markSide();
    var prim = doc.querySelector('[data-p34="primary"] .pj-btn-text');
    prim.textContent = isList ? (view.id === 'osoby' || view.id === 'lista:cra' || view.id === 'lista:decydenci' ? 'Nowa osoba' : 'Nowa firma') : 'Nowa aktywność';
    doc.querySelector('[data-p34="sections"]').hidden = isList;
    doc.querySelector('[data-p34="search"]').placeholder = isList ? 'Szukaj firm i osób' : 'Szukaj w karcie';
  }
  function titleOf() {
    if (view.kind === 'osoba') { var p = D.person(view.id) || addedPersons.filter(function (x) { return x.id === view.id; })[0]; return { title: p.name, icon: 'user' }; }
    if (view.kind === 'firma') return { title: D.company(view.id).name, icon: 'building' };
    var l = LISTS.filter(function (x) { return 'lista:' + x.id === view.id; })[0];
    return { title: l ? l.label : { wszystkie: 'Wszystkie kontakty', firmy: 'Firmy', osoby: 'Osoby', zarchiwizowane: 'Zarchiwizowane firmy' }[view.id], icon: l ? l.icon : view.id === 'firmy' ? 'building' : view.id === 'osoby' ? 'user' : 'contact' };
  }
  function open(kind, id) {
    view = kind === 'firma' || kind === 'osoba' ? { kind: kind, id: id } : { kind: kind === 'lista' ? 'lista' : 'widok', id: kind === 'lista' ? 'lista:' + id : id };
    PJ.setHomeTab(titleOf());
    PJ.activateTab('home');
    PJ.ctx(null);
    query = ''; doc.querySelector('[data-p34="search"]').value = '';
    render();
    cardHost.scrollTop = 0;
  }

  // ----- events -----
  doc.querySelector('.pj-side').addEventListener('click', function (e) {
    var n = e.target.closest('[data-p34-nav]');
    if (!n) return;
    var k = n.getAttribute('data-p34-nav'), i = k.indexOf(':');
    if (i < 0) open('widok', k); else open(k.slice(0, i), k.slice(i + 1));
  });
  doc.querySelector('[data-p34="search"]').addEventListener('input', function (e) { query = e.target.value; applySearch(); });
  doc.querySelector('[data-p34="primary"]').addEventListener('click', function () {
    if (view.kind === 'lista' || view.kind === 'widok') { if (/osoby|cra|decydenci/.test(view.id)) newPerson('energetyka'); else newCompany(); }
    else newActivity();
  });
  function onCardClick(e) {
    var t = e.target, n;
    if (t.closest('[data-menu], [data-copy], [data-toast], [data-entity]')) return;
    if ((n = t.closest('[data-p34-open]'))) { var k = n.getAttribute('data-p34-open').split(':'); open(k[0], k[1]); return; }
    if ((n = t.closest('[data-p34-person]'))) { quickPerson(n.getAttribute('data-p34-person')); return; }
    if ((n = t.closest('[data-p34-act]'))) { quickActivity(n.getAttribute('data-p34-act')); return; }
    if ((n = t.closest('[data-p34-deal]'))) { location.href = 'p37-szansa.html?szansa=' + n.getAttribute('data-p34-deal'); return; }
    if ((n = t.closest('[data-p34-invoice]'))) { ownerToast('Rozliczenia', 'Faktura ' + n.getAttribute('data-p34-invoice')); return; }
    if ((n = t.closest('[data-p34-ref]'))) { var r = n.getAttribute('data-p34-ref'); if (/^(deal|offer):/.test(r)) location.href = PJ.entityInfo(r).screen; else PJ.showEntity(r); return; }
    if ((n = t.closest('[data-p34="open-sales"]'))) { location.href = 'p30-szanse.html'; return; }
    if ((n = t.closest('[data-p34="open-billing"]'))) { ownerToast('Rozliczenia', 'Lista faktur firmy'); return; }
    if ((n = t.closest('[data-p34="add-person"]'))) { newPerson(n.getAttribute('data-ref')); return; }
    if (t.closest('[data-p34="new-activity"]')) { newActivity(view.kind === 'osoba' ? view.id : null); return; }
    if ((n = t.closest('[data-p34="docs-more"]'))) { var s = n.closest('.p34-sec-card'); s.classList.toggle('is-all'); n.textContent = s.classList.contains('is-all') ? 'Pokaż mniej' : 'Pokaż wszystkie (' + s.querySelectorAll('.p34-r').length + ')'; applySearch(); }
  }
  doc.querySelector('.app').addEventListener('click', function (e) { if (e.target.closest('.p34-card, .pj-ctx, .pj-tabpage, .pj-peek')) onCardClick(e); });
  // shared views of contracts and contact persons point to the old P14 / lack a person card; here they open the Kontakty ones
  doc.addEventListener('click', function (e) {
    var n = e.target.closest && e.target.closest('[data-entity]');
    if (!n) return;
    var ref = n.getAttribute('data-entity'), kind = ref.split(':')[0], id = ref.slice(kind.length + 1), p;
    if (kind === 'company' || kind === 'client') { e.preventDefault(); e.stopPropagation(); quickCompany(id); }
    else if (kind === 'person' && (p = D.person(id)) && p.kind === 'contact') { e.preventDefault(); e.stopPropagation(); quickPerson(id); }
    else if (kind === 'contract') { e.preventDefault(); e.stopPropagation(); window.open('p14-umowy.html?umowa=' + id, '_blank', 'noopener'); }
  }, true);

  renderSide();
  PJ.setHomeTab(titleOf());
  render();
})();
