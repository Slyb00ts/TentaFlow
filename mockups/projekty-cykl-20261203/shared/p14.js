// ===== File: p14.js - P14 Umowy i SLA (Organizacja): list of CONTRACTS and the selected contract in its parts =====
// Contract = one record of the core service of contracts (założenia 7.1, crm-kontakty-projekty-integracja 2.4): commercial part
// (read-only here, "Edytuj w Sprzedaży"), service part (SLA plan, support calendar with a deadline preview, escalations, contacts of
// the contract chosen from the company's persons, commitments, support period) and implementation part (acceptance milestones).
// Annexes are versions with a date of effect; projects and installations of the contract close the page.
// The company is a link to Kontakty: hover = company card (shared peek), click = company in the context panel with "Otwórz w Kontaktach".
// Scenes: domyslna | nowa (window: company from Kontakty, contract type, SLA plan template) | aneks (new version) | zakoncz (effects
// window PJ.impactWindow: tickets, installations, renewal). ?umowa=<number> selects a contract. Data: PJ_DATA (contracts, companies,
// persons, plans, calendars, tickets, installs, lines, commitments, deployment, deals, projects); only the version notes and the
// acceptance criteria of milestones live here (P14 is the only screen that shows them).
(function () {
  'use strict';
  var PJ = window.PJ, D = PJ.D, F = D.fmt, esc = PJ.esc, icon = PJ.icon, doc = document;
  var sc = PJ.scene();
  var body = doc.querySelector('[data-p14="body"]');
  var DAYS = ['nd', 'pn', 'wt', 'śr', 'czw', 'pt', 'sob'];
  var ROLES = ['techniczny', 'eskalacyjny', 'bezpieczeństwa', 'informacyjny'];
  var ROLE_NOTE = { techniczny: 'zgłoszenia i aktualizacje', eskalacyjny: 'przekroczenie terminu', 'bezpieczeństwa': 'advisory CSAF i powiadomienia CRA', informacyjny: 'raport SLA i komunikaty wydań' };
  var PART = { handlowa: ['Handlowa', 'briefcase'], serwisowa: ['Serwisowa', 'gauge'], wdrozeniowa: ['Wdrożeniowa', 'rocket'] };
  var TYPES = [
    { id: 'serwisowa', label: 'Serwisowa', note: 'utrzymanie: plan SLA, zgłoszenia, instalacje', parts: ['serwisowa'] },
    { id: 'wdrozeniowa', label: 'Wdrożeniowa', note: 'kamienie odbioru i go-live', parts: ['wdrozeniowa'] },
    { id: 'mieszana', label: 'Mieszana', note: 'serwis i wdrożenie w jednym dokumencie', parts: ['serwisowa', 'wdrozeniowa'] },
    { id: 'licencyjna', label: 'Licencyjna', note: 'licencje bez obsługi zgłoszeń', parts: [] },
    { id: 'ramowa', label: 'Ramowa', note: 'warunki dla umów wykonawczych', parts: [] }
  ];
  var ESC_NOTE = function (plan) { return ['ostrzeżenie przy ' + plan.warnAt + '% czasu celu', 'przekroczenie terminu, uzgodnienia z klientem', 'przekroczenie P1 albo ponad 1 dzień rob. po terminie']; };

  // What each version of a contract changed (shown only on P14). Index 0 = the contract itself, then the annexes of PJ_DATA in order.
  var VERSION_NOTES = {
    'UM-2025-031': [
      { by: 'kw', changes: [['handlowa', 'Licencja i utrzymanie NextApp, 220 000 zł/rok'], ['serwisowa', 'Plan SLA Premium 24/7, kalendarz pn-pt 8-18, kontakty techniczny, eskalacyjny, bezpieczeństwa'], ['serwisowa', 'Produkty: NextApp 2.4']] },
      { by: 'ak', changes: [['serwisowa', 'Produkty: dodana linia 2.5 i środowisko testowe u klienta'], ['serwisowa', 'Instalacja testowa objęta planem SLA (P3-P4)']] },
      { by: 'kw', changes: [['wdrozeniowa', 'Nowa część wdrożeniowa: 3 kamienie odbioru, go-live 12.01.2027'], ['handlowa', 'Wartość: dodane 380 000 zł za wdrożenie, faktury według kamieni'], ['handlowa', 'Odnowienie: szansa 90 dni przed końcem części wdrożeniowej']] }
    ],
    'UM-2024-012': [{ by: 'kw', changes: [['handlowa', 'Licencja i utrzymanie NextApp, 64 000 zł/rok'], ['serwisowa', 'Plan SLA Standard 8x5, kalendarz pn-pt 8-16'], ['serwisowa', 'Produkty: NextApp 2.3, bezpłatne przejście na 2.4']] }],
    'UM-2026-007': [{ by: 'kw', changes: [['handlowa', 'Licencja i utrzymanie NextApp, 96 000 zł/rok'], ['serwisowa', 'Plan SLA Standard 8x5, kalendarz pn-pt 8-16'], ['serwisowa', 'Zobowiązanie: poprawka podatności krytycznej w 72 h']] }]
  };
  // acceptance criteria of the implementation milestones (część wdrożeniowa of UM-2025-031, Aneks 2)
  var ACCEPT = {
    'ms-test': 'środowisko testowe z danymi próbnymi; 40 scenariuszy odbioru bez błędów krytycznych',
    'ms-train': 'szkolenie 2 dni dla 6 administratorów; lista obecności i test końcowy',
    'ms-golive': 'migracja danych zakończona, 2 tygodnie pracy równoległej, protokół odbioru końcowego'
  };

  // ----- local state: drafts of new contracts, annex drafts, ended contracts, contact edits -----
  var localVersions = {}, ended = {}, query = '', filters = {};
  var all = function () { return D.contracts; };
  function byId(id) { return all().filter(function (c) { return c.id === id; })[0] || null; }
  var wanted = sc.param('umowa') || (sc.scene === 'zakoncz' ? 'UM-2024-012' : sc.scene === 'aneks' ? 'UM-2025-031' : PJ.ui.get('contract', 'UM-2025-031'));
  var sel = byId(wanted) ? wanted : 'UM-2025-031';
  // Module "Umowa i SLA" of a project (?projekt=): the one contract of that project's client, without the list of all contracts
  var scopeP = sc.param('projekt') ? D.project(sc.param('projekt')) : null;
  var scopeC = scopeP && scopeP.client ? D.contracts.filter(function (c) { return D.client(c.client).id === D.client(scopeP.client).id; })[0] : null;
  if (scopeC) {
    sel = scopeC.id;
    if (PJ.project().id !== scopeP.id) PJ.setProject(scopeP.id);
    PJ.setNav('mod:sla');
    PJ.slaViews(doc.querySelector('.pj-toolbar'), 'umowa');
  }

  // =============================================================================
  // Helpers
  // =============================================================================
  function company(c) { return D.company(c.company || c.client); }
  function plan(c) { return c.service ? D.plans[c.service.plan] : null; }
  function typeLabel(c) { return (TYPES.filter(function (t) { return t.id === c.type; })[0] || { label: c.type }).label.toLowerCase(); }
  function ticketsOf(c) { return D.tickets.filter(function (t) { return t.contract === c.id; }); }
  function installsOf(c) { return D.installs.filter(function (i) { return i.client === c.client; }); }
  function projectsOf(c) { return D.projects.filter(function (p) { return p.contract === c.id; }); }
  function worst(list) { return list.some(function (t) { return t.risk === 'przekroczone'; }) ? 'bad' : list.some(function (t) { return t.risk === 'zagrozone'; }) ? 'warn' : list.length ? 'ok' : 'muted'; }
  function pl(v) { var m = /^(\d{4})-(\d\d)-(\d\d)/.exec(v); return m ? m[3] + '.' + m[2] + '.' + m[1] : v; }
  function isoOfPl(v) { var m = /^\s*(\d{1,2})\.(\d{1,2})\.(\d{4})\s*$/.exec(v || ''); return m ? m[3] + '-' + ('0' + m[2]).slice(-2) + '-' + ('0' + m[1]).slice(-2) : null; }
  function stateOf(c) {
    if (ended[c.id]) return ['muted', 'kończy się ' + F.date(ended[c.id].date), 'kończy się'];
    if (c.draft) return ['info', 'szkic'];
    var today = D.NOW.slice(0, 10);
    return today < c.from ? ['info', 'od ' + F.date(c.from)] : today > c.to ? ['muted', 'wygasła'] : ['ok', 'obowiązuje'];
  }
  function stateKey(c) { return ended[c.id] ? 'konczy' : c.draft ? 'szkic' : 'obowiazuje'; }
  function versionsOf(c) {
    var notes = VERSION_NOTES[c.id] || [];
    var out = [{ n: 1, label: c.draft ? 'Szkic umowy' : 'Umowa', from: c.from, by: (notes[0] || {}).by || 'kw', changes: (notes[0] || { changes: [] }).changes, draft: !!c.draft }];
    (c.annexes || []).forEach(function (a, i) {
      var m = /^(Aneks \d+) \((\d{4}-\d\d-\d\d)\): (.+)$/.exec(a) || [null, a, c.from, ''];
      var n = notes[i + 1] || { by: 'kw', changes: [['serwisowa', m[3]]] };
      out.push({ n: i + 2, label: m[1], from: m[2], title: m[3], by: n.by, changes: n.changes });
    });
    return out.concat(localVersions[c.id] || []);
  }
  function currentVersion(c) { var v = versionsOf(c).filter(function (x) { return !x.draft; }); return v[v.length - 1]; }
  function personOf(initials) { return D.people.filter(function (p) { return p.initials === initials; })[0]; }
  function companyBtn(ref, cls) {
    var co = D.company(ref);
    if (!co) return '<span class="pj-muted">-</span>';
    return '<button class="pj-link p14-firm' + (cls ? ' ' + cls : '') + '" type="button" data-p14-company="' + co.id + '" data-peek="company:' + co.id + '">' + esc(co.name) + '</button>';
  }
  function personBtn(ref) {
    var id = String(ref).replace(/^person:/, ''), p = D.person(id);
    return p ? '<button class="pj-link" type="button" data-p14-person="' + id + '" data-peek="person:' + id + '">' + esc(p.name) + '</button>' : '';
  }
  function partTag(p) { return '<span class="p14-part-tag" data-part="' + p + '">' + esc(PART[p][0]) + '</span>'; }

  // ----- time: deadline preview in the calendar of the contract (the end comes from the shared D.time.addWork) -----
  function isoOf(min) { return new Date(min * 60000).toISOString().slice(0, 16); }
  function hm(min) { var d = new Date(min * 60000); return ('0' + d.getUTCHours()).slice(-2) + ':' + ('0' + d.getUTCMinutes()).slice(-2); }
  function dayName(min) { return DAYS[new Date(min * 60000).getUTCDay()]; }
  // the working pieces of a deadline (for the explanation under the result)
  function workParts(startIso, minutes, calId) {
    var cal = D.calendars[calId], m = D.time.toMin(startIso), parts = [];
    if (cal.continuous) return [[m, m + minutes]];
    var day = Math.floor(m / 1440) * 1440, rem = minutes;
    for (var i = 0; i < 400; i++, day += 1440) {
      var iso = isoOf(day).slice(0, 10);
      if (!D.time.isWorkday(iso)) continue;
      var s = Math.max(m, day + cal.from), e = day + Math.min(cal.to, (D.halfDays || {})[iso] || cal.to);
      if (e <= s) continue;
      if (rem <= e - s) { parts.push([s, s + rem]); return parts; }
      parts.push([s, e]); rem -= e - s;
    }
    return parts;
  }
  function parseDur(txt, calId) {
    var cal = D.calendars[calId], dayLen = cal.continuous ? 1440 : cal.to - cal.from, m;
    if ((m = /^(\d+) min/.exec(txt))) return +m[1];
    if ((m = /^(\d+) h/.exec(txt))) return +m[1] * 60;
    if ((m = /^(\d+) (dzień|dni)/.exec(txt))) return +m[1] * dayLen;
    return null;
  }
  // Premium 24/7: P1 reaction and workaround run around the clock; everything else in the support calendar of the contract
  function calOf(c, p, goal) { return c.service.plan === 'premium' && p === 'P1' && goal !== 'resolve' ? '24/7' : c.service.calendar; }
  function plDateTime(v) {
    var m = /^\s*(\d{1,2})\.(\d{1,2})\.(\d{4})(?:\s+(\d{1,2}):(\d{2}))?\s*$/.exec(v || '');
    if (!m) return null;
    var two = function (n) { return ('0' + n).slice(-2); };
    return m[3] + '-' + two(m[2]) + '-' + two(m[1]) + 'T' + two(m[4] || 0) + ':' + (m[5] || '00');
  }

  // =============================================================================
  // List of contracts
  // =============================================================================
  function visibleList() {
    var q = PJ.fold(query.trim());
    return all().filter(function (c) {
      var co = company(c);
      if (filters.typ && c.type !== filters.typ) return false;
      if (filters.plan && (!c.service || c.service.plan !== filters.plan)) return false;
      if (filters.stan && stateKey(c) !== filters.stan) return false;
      return !q || PJ.fold(c.id + ' ' + co.name + ' ' + co.short + ' ' + c.type).indexOf(q) >= 0;
    });
  }
  function cardHtml(c) {
    var co = company(c), p = plan(c), t = ticketsOf(c), s = stateOf(c), isRep = co.id === D.slaReport.client && !c.draft;
    return '<div class="p14-item' + (c.id === sel ? ' is-on' : '') + (c.draft ? ' is-draft' : '') + '" role="button" tabindex="0" data-contract="' + esc(c.id) + '" aria-current="' + (c.id === sel) + '">' +
      '<div class="p14-item-top"><span class="pj-key">' + esc(c.id) + '</span><span class="p14-item-type">' + esc(typeLabel(c)) + '</span><span class="pj-spacer"></span>' + PJ.st(s[0], s[2] || s[1]) +
      '<button class="pj-icon-btn is-sm p14-more" type="button" data-menu="p14-contract" data-ref="' + esc(c.id) + '" aria-label="Więcej akcji umowy" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="p14-item-firm">' + icon('building') + companyBtn(c.company) + '</div>' +
      '<div class="p14-item-row">' + (p ? '<span>' + icon('gauge') + esc(p.name) + '</span>' : '<span class="pj-muted">bez części serwisowej</span>') + '<span class="pj-muted">do ' + F.date(c.to) + '</span></div>' +
      (c.draft ? '<div class="p14-item-foot"><span class="p14-draft">' + icon('file-text') + 'szkic: część handlowa czeka na Sprzedaż</span></div>' :
        '<div class="p14-item-foot">' + (c.service ? PJ.st(worst(t), t.length + ' ' + PJ.plural(t.length, 'zgłoszenie', 'zgłoszenia', 'zgłoszeń')) : '') + '<span class="pj-spacer"></span>' +
        (co.slaLast && c.service ? '<span class="p14-sla' + (co.slaLast.ok ? ' is-ok' : ' is-bad') + '" data-tip="Wynik SLA za ' + esc(co.slaLast.month) + ' wobec celu: ' + esc(p.target) + '"><b' + (isRep ? ' data-bind="report.pct"' : '') + '>' + esc(co.slaLast.value) + '</b><small>' + esc(co.slaLast.month) + '</small></span>' : '') + '</div>') +
      '</div>';
  }
  function listHtml() {
    var rows = visibleList();
    if (!rows.length) return '<div class="pj-empty">' + icon('contract') + '<b>Nic nie pasuje</b><span>Zmień filtry albo tekst wyszukiwania.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p14="clear">Wyczyść filtry</button></div></div>';
    return rows.map(cardHtml).join('');
  }

  // =============================================================================
  // The selected contract
  // =============================================================================
  function headHtml(c) {
    var co = company(c), p = plan(c), t = ticketsOf(c), s = stateOf(c), v = currentVersion(c), isRep = co.id === D.slaReport.client && !c.draft;
    var proj = projectsOf(c).filter(function (x) { return !x.parent; })[0];
    var parts = ['handlowa'].concat(c.service ? ['serwisowa'] : [], c.implementation ? ['wdrozeniowa'] : []);
    var facts = '<span>' + icon('calendar') + F.date(c.from) + ' - ' + F.date(c.to) + '</span>' +
      (p ? '<span>' + icon('gauge') + 'plan <b>' + esc(p.name) + '</b></span>' : '') +
      '<span>' + icon('package') + esc(c.products || '-') + '</span>' +
      (c.service && !c.draft ? '<span>' + icon('briefcase') + '<a class="pj-link" href="p15-sla.html' + (proj ? '?projekt=' + proj.id : '') + '">' + t.length + ' ' + PJ.plural(t.length, 'otwarte zgłoszenie', 'otwarte zgłoszenia', 'otwartych zgłoszeń') + '</a></span>' : '') +
      (c.service && !c.draft ? '<span>' + icon('file-text') + (isRep ? '<a class="pj-link" href="p15-sla.html?scene=raport">SLA ' + esc(co.slaLast.month) + ': <b class="' + (co.slaLast.ok ? 'p14-ok' : 'p14-bad') + '" data-bind="report.pct">' + esc(co.slaLast.value) + '</b></a>' : 'SLA ' + esc(co.slaLast.month) + ': <b class="' + (co.slaLast.ok ? 'p14-ok' : 'p14-bad') + '">' + esc(co.slaLast.value) + '</b>') + '</span>' : '');
    return '<header class="p14-head">' +
      '<div class="p14-head-kicker">' + icon('contract') + '<span>Umowa ' + esc(c.typeLabel || typeLabel(c)) + '</span><span class="pj-key">' + esc(c.id) + '</span>' + PJ.st(s[0], s[1]) +
        (v ? '<span class="pj-muted">wersja ' + v.n + ' · ' + esc(v.label) + (v.n > 1 ? ' od ' + F.date(v.from) : '') + '</span>' : '') + '</div>' +
      '<div class="p14-head-row"><h1>' + companyBtn(c.company, 'is-big') + '</h1>' +
        '<button class="pj-icon-btn" type="button" data-menu="p14-contract" data-ref="' + esc(c.id) + '" aria-label="Więcej" data-tip="Więcej" aria-haspopup="menu">' + icon('more') + '</button></div>' +
      '<div class="p14-head-facts">' + facts + '</div>' +
      '<nav class="p14-jump" aria-label="Części umowy">' + parts.map(function (x) { return '<button class="p14-jump-btn" type="button" data-p14-jump="' + x + '">' + icon(PART[x][1]) + esc(PART[x][0]) + '</button>'; }).join('') +
        '<button class="p14-jump-btn" type="button" data-p14-jump="aneksy">' + icon('history') + 'Aneksy <span class="n">' + versionsOf(c).length + '</span></button>' +
        '<button class="p14-jump-btn" type="button" data-p14-jump="projekty">' + icon('folder') + 'Projekty i instalacje</button></nav>' +
      '</header>';
  }
  function partHead(title, ic, owner, right) {
    return '<header class="p14-part-head"><span class="p14-part-ico">' + icon(ic) + '</span><h2>' + esc(title) + '</h2><span class="p14-owner">' + owner + '</span><span class="pj-spacer"></span>' + (right || '') + '</header>';
  }
  function card(title, ic, inner, o) {
    o = o || {};
    return '<section class="p14-card' + (o.wide ? ' is-wide' : '') + '"><div class="pj-sec-title">' + icon(ic) + esc(title) + (o.n !== undefined ? '<span class="n">' + o.n + '</span>' : '') + (o.right ? '<span class="pj-spacer"></span>' + o.right : '') + '</div>' + inner + '</section>';
  }

  // ----- commercial part: read-only, owned by Sprzedaż -----
  function commercialHtml(c) {
    var k = c.commercial || {}, deal = k.deal ? D.deal(k.deal) : null;
    var rows = [
      ['Zamawiający', companyBtn(k.buyer || c.company) + '<span class="pj-muted">strona umowy, płaci</span>'],
      ['Użytkownik końcowy', companyBtn(k.endUser || c.company) + '<span class="pj-muted">tu są instalacje</span>'],
      ['Przedmiot', esc(k.subject || 'uzupełni Sprzedaż z oferty')],
      ['Wartość', esc(k.valueNote || '-')],
      ['Okres', esc(k.period || (pl(c.from) + ' - ' + pl(c.to)))],
      ['Odnowienie', esc(k.renewal || '-')],
      ['Fakturowanie', esc(k.invoicing || '-')],
      ['Szansa w Sprzedaży', deal ? '<button class="pj-link" type="button" data-p14-deal="' + deal.id + '" data-peek="deal:' + deal.id + '">' + esc(deal.title) + '</button><span class="pj-muted">' + esc(deal.stage) + '</span>' : '<span class="pj-muted">brak</span>'],
      ['Handlowiec', PJ.who(k.owner || 'kw', { size: 'sm' })]
    ];
    if (deal && deal.stage === 'wygrana' && !deal.project) rows.splice(rows.length - 1, 0, ['Projekt', '<a class="pj-link" href="p35-nowy-projekt.html?szansa=' + deal.id + '">Utwórz projekt z tej szansy</a><span class="pj-muted">szansa wygrana, projektu jeszcze nie ma</span>']);
    var billing = k.billing ? '<details class="p14-billing"><summary>' + icon('chevron-r') + 'Warunki rozliczenia godzin (' + k.billing.lines.length + ')</summary><ul>' + k.billing.lines.map(function (l) { return '<li>' + esc(l) + '</li>'; }).join('') + '</ul></details>' : '';
    return '<section class="p14-part" data-part-id="handlowa">' +
      partHead('Część handlowa', 'briefcase', icon('lock') + 'tylko odczyt · edytuje Sprzedaż', '<button class="btn btn-sm" type="button" data-p14="edit-sales" data-ref="' + esc(c.id) + '">' + icon('external') + 'Edytuj w Sprzedaży</button>') +
      '<div class="p14-card is-ro"><dl class="pj-props p14-props">' + rows.map(function (r) { return '<dt>' + esc(r[0]) + '</dt><dd>' + r[1] + '</dd>'; }).join('') + '</dl>' + billing + '</div></section>';
  }

  // ----- service part: owned by Projekty -----
  function matrixHtml(p) {
    return '<table class="pj-matrix p14-matrix"><thead><tr><th>P</th><th>Reakcja</th><th>Obejście</th><th>Rozwiązanie</th><th>Godziny</th></tr></thead><tbody>' + p.rows.map(function (r) {
      return '<tr><td>' + PJ.prio(r.p) + '</td><td><b>' + esc(r.reaction) + '</b></td><td>' + esc(r.workaround) + '</td><td>' + esc(r.resolve) + '</td><td class="pj-muted">' + esc(r.hours) + '</td></tr>';
    }).join('') + '</tbody></table>';
  }
  function planHtml(c) {
    var p = plan(c), s = c.service;
    return matrixHtml(p) +
      '<div class="p14-terms"><div><span class="p14-lbl">Cel umowny</span><b>' + esc(p.target) + '</b></div><div><span class="p14-lbl">Kredyt</span><b>' + esc(p.credit) + '</b></div>' +
      '<div><span class="p14-lbl">Ostrzeżenie i eskalacja</span><b>przy ' + p.warnAt + '% czasu celu</b></div><div><span class="p14-lbl">Dozwolone pauzy</span><span class="p14-chips">' + (s.pauses || p.pauses).map(function (x) { return '<span class="pj-label">' + esc(x) + '</span>'; }).join('') + '</span></div></div>';
  }
  function calendarHtml(c) {
    var p = plan(c), cal = D.calendars[c.service.calendar], premium = c.service.plan === 'premium';
    var week = ['pn', 'wt', 'śr', 'czw', 'pt', 'sob', 'nd'].map(function (d, i) {
      var on = i < 5 && !cal.continuous;
      return '<div class="p14-wd"><span>' + d + '</span><i class="p14-wd-bar">' + (cal.continuous ? '<i style="left:0;width:100%"></i>' : '<i style="left:' + (on ? cal.from / 1440 * 100 : 0) + '%;width:' + (on ? (cal.to - cal.from) / 1440 * 100 : 0) + '%"></i>') + (premium ? '<i class="is-247"></i>' : '') + '</i></div>';
    }).join('');
    var ticks = cal.continuous ? [0, 12, 24] : [0, cal.from / 60, cal.to / 60, 24];
    var hol = D.holidays.filter(function (h) { return h[0] >= D.NOW.slice(0, 10); }).slice(0, 5).map(function (h) { return F.date(h[0]); }).join(', ');
    return '<div class="p14-week">' + week + '<div class="p14-wd-axis">' + ticks.map(function (h) { return '<span style="left:' + (h / 24 * 100).toFixed(2) + '%">' + h + '</span>'; }).join('') + '</div></div>' +
      '<div class="p14-cal-note">' + (premium ? '<span class="p14-dot is-247"></span>P1: reakcja i obejście 24/7 · ' : '') + '<span class="p14-dot"></span>' + esc(cal.label) + ' · święta PL: ' + hol + ', 31.12 do 12:00 · strefa ' + esc(company(c).tz) + '</div>' +
      '<div class="p14-calc" data-p14="calc"><div class="p14-calc-in"><label>Priorytet<select class="select" data-p14="cp">' + p.rows.map(function (r) { return '<option' + (r.p === 'P2' ? ' selected' : '') + '>' + r.p + '</option>'; }).join('') + '</select></label>' +
      '<label>Cel<select class="select" data-p14="cg"><option value="reaction" selected>reakcja</option><option value="workaround">obejście</option><option value="resolve">rozwiązanie</option></select></label>' +
      '<label>Przyjęte<input class="input" type="text" inputmode="numeric" data-p14="ct" value="04.12.2026 17:30" placeholder="dd.mm.rrrr gg:mm" aria-label="Przyjęte (dd.mm.rrrr gg:mm)"></label></div><div class="p14-calc-out" data-p14="cout" aria-live="polite"></div></div>';
  }
  function escalationHtml(c) {
    var notes = ESC_NOTE(plan(c));
    var ours = (c.service.escalation || []).map(function (x, i) { var p = personOf(x[0]); return '<li>' + (p ? PJ.who(p.id, { size: 'sm' }) : esc(x[0])) + '<span>' + esc(x[1]) + ': ' + esc(notes[i] || '') + '</span></li>'; }).join('');
    var theirs = c.service.contacts.filter(function (x) { return x.role === 'techniczny' || x.role === 'eskalacyjny'; }).sort(function (a, b) { return a.role === 'techniczny' ? -1 : b.role === 'techniczny' ? 1 : 0; });
    return '<div class="p14-esc"><div><span class="p14-lbl">U nas (powiadomienie i e-mail)</span><ol>' + ours + '</ol></div>' +
      '<div><span class="p14-lbl">U klienta (e-mail)</span><ol>' + (theirs.map(function (x) { return '<li>' + personBtn(x.person) + '<span>' + esc(ROLE_NOTE[x.role]) + '</span></li>'; }).join('') || '<li class="pj-muted">brak kontaktu technicznego</li>') + '</ol></div></div>';
  }
  function contactsHtml(c) {
    var list = c.service.contacts;
    return (list.map(function (x) {
      var id = x.person.replace(/^person:/, ''), p = D.person(id), isSec = x.role === 'bezpieczeństwa';
      return '<div class="p14-contact' + (isSec ? ' is-sec' : '') + '"><span class="pj-av is-none is-sm">' + icon(isSec ? 'shield' : 'user') + '</span>' +
        '<span class="cell-2"><span class="cell-title">' + (personBtn(x.person) || esc(x.name)) + ' <span class="p14-role">' + esc(x.role) + '</span></span><span class="cell-sub">' + esc(p ? p.title : '') + ' · ' + esc(x.email) + '</span></span>' +
        '<button class="pj-icon-btn is-sm" type="button" data-copy="' + esc(x.email) + '" data-copy-label="Adres skopiowany" aria-label="Kopiuj adres" data-tip="Kopiuj adres">' + icon('copy') + '</button>' +
        '<button class="pj-icon-btn is-sm" type="button" data-menu="p14-contact" data-ref="' + esc(c.id + '|' + id) + '" aria-label="Akcje kontaktu" aria-haspopup="menu">' + icon('more') + '</button></div>';
    }).join('') || '<div class="pj-muted p14-small">Brak kontaktów umowy.</div>') +
      '<div class="p14-contacts-foot"><button class="btn btn-sm" type="button" data-menu="p14-addcontact" data-ref="' + esc(c.id) + '" aria-haspopup="menu">' + icon('user-plus') + 'Dodaj z osób firmy</button></div>' +
      '<div class="pj-box p14-noacc"><div class="pj-box-text">' + icon('lock', 'icon-sm') + ' Osoby pochodzą z Kontaktów; rola jest własnością umowy. Klient nie ma konta w TentaFlow: odpowiedzi i powiadomienia idą e-mailem, raport SLA jako PDF, advisory do kontaktu bezpieczeństwa.</div></div>';
  }
  function commitmentsHtml(c) {
    var co = company(c), shared = D.commitments.filter(function (x) { return x.client === co.id; });
    var own = (c.service.commitments || []).filter(function (txt) { return !shared.some(function (x) { return PJ.fold(x.title) === PJ.fold(txt); }); });
    var annex = (localVersions[c.id] || []).reduce(function (a, v) { return a.concat(v.changes.filter(function (ch) { return ch[2] === 'commit'; }).map(function (ch) { return ch[1] + (v.draft ? ' (aneks w przygotowaniu)' : ''); })); }, []);
    var html = shared.map(function (x) { return PJ.rowHtml('commitment:' + x.id); }).join('') + own.concat(annex).map(function (x) { return '<div class="p14-small p14-commit">' + icon('flag', 'icon-sm') + ' ' + esc(x) + ' <span class="pj-muted">(zapis umowy)</span></div>'; }).join('');
    return html || '<div class="pj-muted p14-small">Brak zobowiązań poza planem SLA.</div>';
  }
  function supportHtml(c) {
    var prods = c.service.products || [];
    var lines = D.lines.filter(function (l) { return prods.some(function (p) { return p[0] === l.product && p[1] === l.id; }); });
    return '<div class="p14-support"><p>' + esc(c.service.supportPeriod || c.supportPeriod || '-') + '</p>' + lines.map(function (l) {
      var left = Math.round((D.time.toMin(l.supportTo) - D.time.now()) / 1440);
      return '<div class="p14-line"><span class="pj-key">' + l.id + '</span><span class="pj-progress' + (left < 60 ? ' is-warn' : '') + '"><i style="--p:' + Math.max(0.03, Math.min(1, left / (5 * 365))).toFixed(2) + '"></i></span><span>do ' + F.date(l.supportTo) + '</span><span class="pj-muted">' + (left < 60 ? 'koniec za ' + left + ' dni' : esc(l.state)) + '</span></div>';
    }).join('') + '<div class="pj-muted p14-small">Polityka organizacji i zobowiązania umowne (wzorem CRA): wsparcie co najmniej 5 lat od wydania linii, aktualizacje bezpieczeństwa dostępne 10 lat. Jako przepis CRA obejmie wydania wprowadzone od 11.12.2027.</div></div>';
  }
  function serviceHtml(c) {
    if (!c.service) return '<section class="p14-part" data-part-id="serwisowa">' + partHead('Część serwisowa', 'gauge', 'edytują Projekty') +
      '<div class="pj-empty">' + icon('gauge') + '<b>Umowa nie ma części serwisowej</b><span>Plan SLA, zgłoszenia i kontakty umowy dochodzą aneksem.</span><div class="pj-actions"><button class="btn btn-sm" type="button" data-p14="annex" data-ref="' + esc(c.id) + '" data-preset="plan">' + icon('plus') + 'Dodaj część serwisową aneksem</button></div></div></section>';
    var p = plan(c);
    return '<section class="p14-part" data-part-id="serwisowa">' + partHead('Część serwisowa', 'gauge', 'edytują Projekty (PM, Koordynator zgłoszeń)') +
      '<div class="p14-grid">' +
      card('Plan SLA · ' + p.name, 'gauge', planHtml(c), { wide: true, right: '<button class="pj-link" type="button" data-menu="p14-plan" data-ref="' + esc(c.id) + '" aria-haspopup="menu">Zmień plan (aneks)</button>' }) +
      card('Kalendarz wsparcia i przeliczenie terminu', 'calendar', calendarHtml(c)) +
      card('Eskalacje', 'arrow-up', escalationHtml(c)) +
      card('Kontakty umowy', 'users', contactsHtml(c), { n: c.service.contacts.length }) +
      card('Zobowiązania', 'flag', commitmentsHtml(c)) +
      card('Produkty i okres wsparcia', 'shield-check', supportHtml(c), { wide: true }) +
      '</div></section>';
  }

  // ----- implementation part -----
  function implementationHtml(c) {
    var im = c.implementation;
    if (!im) return '<section class="p14-part" data-part-id="wdrozeniowa">' + partHead('Część wdrożeniowa', 'rocket', 'opcjonalna · edytują Projekty') +
      '<div class="p14-card p14-none">' + icon('rocket') + '<span>Umowa nie ma części wdrożeniowej. Kamienie odbioru i go-live dochodzą aneksem (np. po wygranej szansie).</span><button class="btn btn-sm" type="button" data-p14="annex" data-ref="' + esc(c.id) + '" data-preset="impl">' + icon('plus') + 'Dodaj aneksem</button></div></section>';
    var ms = (im.milestones || []).map(function (id) { return D.entity('milestone:' + id); }).filter(Boolean);
    var dep = D.deployment, proj = im.project ? D.project(im.project) : null;
    var tone = { dotrzymany: 'ok', zaplanowany: 'info' };
    var table = ms.length ? '<table class="pj-matrix p14-ms"><thead><tr><th>Kamień odbioru</th><th>Termin</th><th>Stan</th><th>Kryteria akceptacji</th></tr></thead><tbody>' + ms.map(function (m) {
      return '<tr><td><button class="pj-link" type="button" data-entity="milestone:' + m.id + '" data-peek="milestone:' + m.id + '">' + esc(m.title) + '</button></td><td class="pj-num">' + F.date(m.date) + '</td><td>' + PJ.st(tone[m.state] || 'muted', m.state) + '</td><td class="pj-muted">' + esc(ACCEPT[m.id] || '-') + (m.requires ? '<br><span class="p14-dep">' + icon('link', 'icon-sm') + 'wymaga ' + esc(m.requires) + '</span>' : '') + '</td></tr>';
    }).join('') + '</tbody></table>' : '<div class="pj-muted p14-small">Kamienie odbioru dodasz po utworzeniu szkicu albo przyjdą z oferty.</div>';
    var props = '<dl class="pj-props p14-props"><dt>Z aneksu</dt><dd>' + esc(im.annex || '-') + '</dd><dt>Projekt</dt><dd>' + (proj ? '<button class="pj-link" type="button" data-entity="project:' + proj.id + '">' + esc(proj.fullName) + '</button><span class="pj-key">' + esc(proj.key) + '</span>' : '<span class="pj-muted">powstanie przy przekazaniu do realizacji</span>') + '</dd>' +
      '<dt>Go-live</dt><dd>' + (im.golive ? '<b>' + pl(im.golive) + '</b>' : '-') + '</dd>' + (proj && proj.id === dep.project ? '<dt>Ryzyko</dt><dd>' + PJ.st('warn', dep.delay.stream + ' +' + dep.delay.days + ' dni rob.') + '<span class="pj-muted">' + esc(dep.delay.cause) + '</span></dd>' : '') + '</dl>';
    return '<section class="p14-part" data-part-id="wdrozeniowa">' + partHead('Część wdrożeniowa', 'rocket', 'edytują Projekty (PM)', proj && proj.id === dep.project ? '<a class="btn btn-sm" href="p07-roadmapa.html?scene=wdrozenie">' + icon('roadmap') + 'Harmonogram</a>' : '') +
      '<div class="p14-card">' + props + '<div class="p14-sub pj-sec-title">' + icon('milestone') + 'Kamienie odbioru<span class="n">' + ms.length + '</span></div>' + table + '</div></section>';
  }

  // ----- annexes as versions -----
  function versionsHtml(c) {
    var vs = versionsOf(c), cur = currentVersion(c);
    return '<section class="p14-part" data-part-id="aneksy">' + partHead('Aneksy i wersje', 'history', 'każda zmiana to wersja z datą obowiązywania', '<button class="btn btn-sm" type="button" data-p14="annex" data-ref="' + esc(c.id) + '">' + icon('plus') + 'Nowy aneks</button>') +
      '<ol class="p14-versions">' + vs.slice().reverse().map(function (v) {
        var on = cur && v.n === cur.n;
        return '<li class="p14-ver' + (on ? ' is-cur' : '') + (v.draft ? ' is-draft' : '') + '"><span class="p14-ver-n">v' + v.n + '</span>' +
          '<button class="p14-ver-main" type="button" data-p14-version="' + esc(c.id + '|' + v.n) + '"><span class="cell-title">' + esc(v.label) + (v.title ? ' · ' + esc(v.title) : '') + '</span>' +
          '<span class="cell-sub">' + (v.draft ? 'szkic do podpisu · od ' : 'obowiązuje od ') + pl(v.from) + ' · ' + esc((D.person(v.by) || { name: '' }).name) + '</span>' +
          '<span class="p14-ver-parts">' + v.changes.map(function (ch) { return partTag(ch[0]); }).filter(function (x, i, a) { return a.indexOf(x) === i; }).join('') + '</span></button>' +
          (on ? PJ.st('ok', 'bieżąca') : v.draft ? '<button class="pj-icon-btn is-sm" type="button" data-menu="p14-version" data-ref="' + esc(c.id + '|' + v.n) + '" aria-label="Akcje szkicu aneksu" aria-haspopup="menu">' + icon('more') + '</button>' : '<span class="pj-muted p14-small">archiwalna</span>') + '</li>';
      }).join('') + '</ol></section>';
  }

  // ----- projects and installations -----
  function projectsHtml(c) {
    var ps = projectsOf(c), roots = ps.filter(function (p) { return !p.parent || ps.indexOf(D.project(p.parent)) < 0; });
    var rows = roots.map(function (p) {
      var kids = ps.filter(function (x) { return x.parent === p.id; });
      return projRow(p, false) + kids.map(function (k) { return projRow(k, true); }).join('');
    }).join('');
    var inst = installsOf(c);
    return '<section class="p14-part" data-part-id="projekty">' + partHead('Projekty i instalacje', 'folder', 'projekty z tą firmą jako klientem, z podprojektami · instalacje z modułu Wydania') +
      '<div class="p14-grid">' + card('Projekty', 'folder', rows || '<div class="pj-muted p14-small">Projekt z tą firmą jako klientem powstanie z kreatora albo przy przekazaniu do realizacji.</div>', { n: ps.length }) +
      card('Instalacje', 'server', inst.map(function (i) { return PJ.rowHtml('install:' + i.id, { why: i.env + ' · NextApp ' + i.version + ' od ' + F.date(i.since) }); }).join('') || '<div class="pj-muted p14-small">Brak instalacji.</div>', { n: inst.length }) + '</div></section>';
  }
  function projRow(p, sub) {
    var t = D.types[p.type];
    return '<button class="pj-row p14-proj' + (sub ? ' is-sub' : '') + '" type="button" data-entity="project:' + p.id + '" data-peek="project:' + p.id + '"><span class="cell-ico" data-ptype="' + p.type + '">' + icon(t.icon) + '</span>' +
      '<span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub"><span class="pj-key">' + esc(p.key || '') + '</span> · ' + esc(t.label) + (p.next ? ' · ' + esc(p.next) : '') + '</span></span></button>';
  }

  function detailHtml(c) {
    return headHtml(c) + '<div class="p14-parts">' + commercialHtml(c) + serviceHtml(c) + implementationHtml(c) + versionsHtml(c) + projectsHtml(c) + '</div>';
  }
  function calc() {
    var host = body.querySelector('[data-p14="calc"]'), c = byId(sel);
    if (!host || !c || !c.service) return;
    var p = host.querySelector('[data-p14="cp"]').value, g = host.querySelector('[data-p14="cg"]').value, t = plDateTime(host.querySelector('[data-p14="ct"]').value);
    var row = plan(c).rows.filter(function (r) { return r.p === p; })[0], txt = row[g], calId = calOf(c, p, g), out = host.querySelector('[data-p14="cout"]');
    if (!t) { out.innerHTML = '<span class="pj-muted">Podaj chwilę przyjęcia w formacie dd.mm.rrrr gg:mm.</span>'; return; }
    var dur = parseDur(txt, calId);
    if (dur === null) { out.innerHTML = '<div class="p14-calc-res is-na">' + esc(txt === '-' ? 'nie dotyczy' : txt) + '</div><div class="p14-small pj-muted">' + (txt === '-' ? 'Plan nie ma tego celu dla ' + p + '.' : 'Termin wynika z planu wydań, nie z zegara.') + '</div>'; return; }
    var start = D.time.toMin(t), end = D.time.toMin(D.time.addWork(t, dur, calId)), parts = workParts(t, dur, calId);
    var shown = parts.length > 4 ? parts.slice(0, 2).concat([null], parts.slice(-1)) : parts;
    var lbl = { reaction: 'reakcja', workaround: 'obejście', resolve: 'rozwiązanie' }[g];
    out.innerHTML = '<div class="p14-calc-sentence">' + p + ' ' + dayName(start) + ' ' + hm(start) + ' ' + icon('arrow-r') + ' ' + lbl + ' <b>' + dayName(end) + ' ' + F.date(isoOf(end)) + ' ' + hm(end) + '</b></div>' +
      '<div class="p14-small pj-muted">' + esc(txt) + ' w kalendarzu ' + esc(D.calendars[calId].label) + (calId === '24/7' ? '' : ': ' + shown.map(function (x) { return x ? dayName(x[0]) + ' ' + hm(x[0]) + '-' + hm(x[1]) : '…'; }).join(', ')) + '</div>';
  }

  // =============================================================================
  // Render, selection, filters
  // =============================================================================
  body.innerHTML = '<div class="p14"><aside class="p14-list" aria-label="Umowy"><div class="p14-list-head"><span>Umowy</span><span class="pj-muted" data-p14="count"></span></div><div class="p14-list-body" data-p14="list" role="list"></div></aside>' +
    '<section class="p14-contract" data-p14="contract" aria-label="Umowa" tabindex="-1"></section></div>';
  var listEl = body.querySelector('[data-p14="list"]'), detailEl = body.querySelector('[data-p14="contract"]');
  function renderList() {
    listEl.innerHTML = listHtml();
    body.querySelector('[data-p14="count"]').textContent = visibleList().length + ' z ' + all().length;
    PJ.hydrate(listEl);
  }
  function renderDetail() {
    var c = byId(sel);
    detailEl.innerHTML = c ? detailHtml(c) : '<div class="pj-empty">' + icon('contract') + '<b>Wybierz umowę z listy</b></div>';
    PJ.hydrate(detailEl);
    calc();
  }
  function render() { renderList(); renderDetail(); }
  function pick(id, keepScroll) {
    if (!byId(id)) return;
    sel = id; PJ.ui.set('contract', id);
    render();
    if (!keepScroll) detailEl.scrollTop = 0;
  }

  var chips = PJ.filterChips(doc.querySelector('[data-p14="chips"]'), {
    name: 'umowy',
    defs: [
      { key: 'typ', label: 'Typ', icon: 'contract', pinned: true, options: TYPES.map(function (t) { return { v: t.id, label: t.label, count: all().filter(function (c) { return c.type === t.id; }).length }; }).filter(function (o) { return o.count; }) },
      { key: 'plan', label: 'Plan SLA', icon: 'gauge', pinned: true, options: Object.keys(D.plans).map(function (k) { return { v: k, label: D.plans[k].name, count: all().filter(function (c) { return c.service && c.service.plan === k; }).length }; }) },
      { key: 'stan', label: 'Stan', icon: 'circle-dot', options: [{ v: 'obowiazuje', label: 'Obowiązuje' }, { v: 'szkic', label: 'Szkic' }, { v: 'konczy', label: 'Kończy się' }] }
    ],
    onChange: function (v) { filters = v; renderList(); }
  });
  filters = chips.values();
  doc.querySelector('[data-p14="search"]').addEventListener('input', function (e) { query = e.target.value; renderList(); });
  doc.querySelector('[data-p14="new"]').addEventListener('click', function () { openNew(); });

  body.addEventListener('click', function (e) {
    var t = e.target, n;
    if (t.closest('[data-menu], [data-copy], [data-entity]')) return;
    if ((n = t.closest('[data-p14-company]'))) { showCompany(n.getAttribute('data-p14-company')); return; }
    if ((n = t.closest('[data-p14-person]'))) { showPerson(n.getAttribute('data-p14-person')); return; }
    if ((n = t.closest('[data-p14-deal]'))) { location.href = 'p37-szansa.html?szansa=' + n.getAttribute('data-p14-deal'); return; }
    if ((n = t.closest('[data-p14-version]'))) { var vv = n.getAttribute('data-p14-version').split('|'); showVersion(vv[0], +vv[1]); return; }
    if ((n = t.closest('[data-p14-jump]'))) { jump(n.getAttribute('data-p14-jump')); return; }
    if ((n = t.closest('[data-p14="edit-sales"]'))) { var ec = D.contract(n.getAttribute('data-ref')); if (ec && ec.commercial && ec.commercial.deal) { location.href = 'p37-szansa.html?szansa=' + ec.commercial.deal.replace(/^deal:/, ''); return; } salesToast('Część handlowa ' + n.getAttribute('data-ref') + ' (wartość, okres, odnowienie, fakturowanie) edytuje się w Sprzedaży → Umowy i odnowienia'); return; }
    if ((n = t.closest('[data-p14="annex"]'))) { openAnnex(n.getAttribute('data-ref'), { preset: n.getAttribute('data-preset') }); return; }
    if (t.closest('[data-p14="clear"]')) { query = ''; doc.querySelector('[data-p14="search"]').value = ''; chips.clear(); return; }
    if ((n = t.closest('[data-contract]'))) pick(n.getAttribute('data-contract'));
  });
  listEl.addEventListener('keydown', function (e) {
    var n = e.target.closest && e.target.closest('[data-contract]');
    if (!n || e.target !== n) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); pick(n.getAttribute('data-contract')); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      var x = e.key === 'ArrowDown' ? n.nextElementSibling : n.previousElementSibling;
      if (x && x.hasAttribute('data-contract')) { pick(x.getAttribute('data-contract')); var f = listEl.querySelector('[data-contract="' + x.getAttribute('data-contract') + '"]'); if (f) f.focus(); }
    }
  });
  detailEl.addEventListener('input', function (e) { if (e.target.closest('[data-p14="calc"]')) calc(); });
  detailEl.addEventListener('change', function (e) { if (e.target.closest('[data-p14="calc"]')) calc(); });
  function jump(id) {
    var s = detailEl.querySelector('[data-part-id="' + id + '"]');
    if (!s) return;
    detailEl.querySelectorAll('.p14-part.is-flash').forEach(function (x) { x.classList.remove('is-flash'); });
    s.scrollIntoView({ block: 'start', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
    s.classList.add('is-flash');
    setTimeout(function () { s.classList.remove('is-flash'); }, 1200);
  }
  function salesToast(text) { PJ.toast(text + '. Sprzedaż to osobna aplikacja platformy; w tym zestawie nie ma jej ekranu.', { tone: 'info', icon: 'trending-up' }); }
  function openKontakty(q) { window.open('p34-firma.html' + (q ? '?' + q : ''), '_blank', 'noopener'); }

  // =============================================================================
  // Context panel: company (Kontakty), contact person, version of the contract
  // =============================================================================
  function showCompany(id) {
    var co = D.company(id);
    if (!co) return;
    var ks = all().filter(function (c) { return (c.company || 'company:' + c.client) === 'company:' + co.id; });
    var persons = (co.persons || []).map(function (pid) { return D.person(pid); }).filter(Boolean);
    PJ.ctx({ type: 'Firma (Kontakty)', icon: 'building', key: 'NIP ' + co.nip, title: co.name, sub: ks.length ? PJ.st('ok', 'klient: aktywna umowa') : PJ.st('muted', 'bez umowy'),
      menu: function () { return [{ label: 'Otwórz w Kontaktach', icon: 'external', run: function () { openKontakty('firma=' + co.id); } }, { label: 'Kopiuj NIP', icon: 'copy', run: function () { PJ.copy(co.nip, 'NIP skopiowany'); } }, { label: 'Nowa umowa dla firmy…', icon: 'contract', run: function () { openNew({ company: co.id }); } }]; },
      tabs: [
        { id: 'karta', label: 'Karta', render: function () {
          return '<dl class="pj-props"><dt>NIP</dt><dd>' + esc(co.nip) + '</dd><dt>Kraj</dt><dd>' + esc(co.country) + '</dd><dt>Strefa</dt><dd>' + esc(co.tz) + '</dd>' + (co.group ? '<dt>Grupa</dt><dd>' + esc(co.group) + '</dd>' : '') +
            '<dt>Projekt</dt><dd>' + (co.project ? '<button class="pj-link" type="button" data-entity="project:' + co.project + '">' + esc(D.project(co.project).name) + '</button>' : '-') + '</dd></dl>' +
            '<div class="pj-actions p14-ctx-acts"><a class="btn btn-sm" href="p34-firma.html?firma=' + co.id + '">' + icon('external') + 'Otwórz w Kontaktach</a></div>' +
            '<p class="pj-muted p14-small">Dane firmy należą do Kontaktów; Projekty trzymają tylko odnośnik <span class="pj-key">company:' + esc(co.id) + '</span>.</p>';
        } },
        { id: 'umowy', label: 'Umowy', n: ks.length, render: function () {
          return ks.map(function (c) { var s = stateOf(c); return '<button class="pj-row" type="button" data-p14-pick="' + esc(c.id) + '"><span class="cell-ico">' + icon('contract') + '</span><span class="cell-2"><span class="cell-title">' + esc(c.id) + ' · ' + esc(typeLabel(c)) + '</span><span class="cell-sub">' + (plan(c) ? esc(plan(c).name) + ' · ' : '') + 'do ' + F.date(c.to) + '</span></span><span class="pj-row-meta">' + PJ.st(s[0], s[1]) + '</span></button>'; }).join('');
        } },
        { id: 'osoby', label: 'Osoby', n: persons.length, render: function () {
          return persons.map(function (p) {
            var roles = ks.map(function (c) { return c.service ? (c.service.contacts.filter(function (x) { return x.person === 'person:' + p.id; })[0] || {}).role : null; }).filter(Boolean);
            return '<button class="pj-row" type="button" data-p14-person="' + p.id + '" data-peek="person:' + p.id + '"><span class="cell-ico">' + icon('user') + '</span><span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">' + esc(p.title) + '</span></span><span class="pj-row-meta">' + roles.map(function (r) { return '<span class="pj-label">' + esc(r) + '</span>'; }).join('') + '</span></button>';
          }).join('');
        } }
      ] });
  }
  function showPerson(id) {
    var p = D.person(id);
    if (!p) return;
    var roles = all().filter(function (c) { return c.service; }).map(function (c) { var x = c.service.contacts.filter(function (k) { return k.person === 'person:' + id; })[0]; return x ? [c, x.role] : null; }).filter(Boolean);
    var dealRoles = D.deals.map(function (d) { var x = d.people.filter(function (k) { return k[0] === 'person:' + id; })[0]; return x ? [d, x[1]] : null; }).filter(Boolean);
    PJ.ctx({ type: 'Osoba (Kontakty) · ' + D.company(p.company).short, icon: 'user', title: p.name, sub: esc(p.title),
      menu: function () { return [{ label: 'Otwórz w Kontaktach', icon: 'external', run: function () { openKontakty('osoba=' + id); } }, { label: 'Kopiuj e-mail', icon: 'copy', run: function () { PJ.copy(p.email, 'Adres skopiowany'); } }]; },
      tabs: [{ id: 'osoba', label: 'Osoba', render: function () {
        return '<dl class="pj-props"><dt>Firma</dt><dd>' + companyBtn('company:' + p.company) + '</dd><dt>E-mail</dt><dd>' + esc(p.email) + '</dd>' + (p.phone ? '<dt>Telefon</dt><dd>' + esc(p.phone) + '</dd>' : '') + '</dl>' +
          '<section><div class="pj-sec-title">' + icon('contract') + 'Role w umowach<span class="n">' + roles.length + '</span></div>' + (roles.map(function (r) { return '<button class="pj-row" type="button" data-p14-pick="' + esc(r[0].id) + '"><span class="cell-ico">' + icon('contract') + '</span><span class="cell-2"><span class="cell-title">' + esc(r[0].id) + '</span><span class="cell-sub">kontakt ' + esc(r[1]) + ' · ' + esc(ROLE_NOTE[r[1]] || '') + '</span></span></button>'; }).join('') || '<div class="pj-muted p14-small">Nie jest kontaktem żadnej umowy.</div>') + '</section>' +
          (dealRoles.length ? '<section><div class="pj-sec-title">' + icon('trending-up') + 'Role w szansach (Sprzedaż)</div>' + dealRoles.map(function (r) { return '<div class="p14-small">' + esc(r[0].title) + ' · <b>' + esc(r[1]) + '</b></div>'; }).join('') + '</section>' : '') +
          '<div class="pj-actions p14-ctx-acts"><a class="btn btn-sm" href="p34-firma.html?osoba=' + id + '">' + icon('external') + 'Otwórz w Kontaktach</a></div>';
      } }] });
  }
  function showVersion(cid, n) {
    var c = byId(cid), v = versionsOf(c).filter(function (x) { return x.n === n; })[0];
    if (!v) return;
    PJ.ctx({ type: 'Wersja umowy ' + c.id, icon: 'history', key: 'v' + v.n, title: v.label + (v.title ? ' · ' + v.title : ''), sub: (v.draft ? PJ.st('info', 'szkic do podpisu') : PJ.st('ok', 'obowiązuje od ' + pl(v.from))),
      menu: function () { return [{ label: 'Pobierz dokument (PDF)', icon: 'download', run: function () { PJ.toast('Pobieranie: ' + c.id + '-v' + v.n + '.pdf', { icon: 'download' }); } }, { label: 'Porównaj z poprzednią wersją', icon: 'diff', disabled: v.n === 1 ? 'To pierwsza wersja umowy' : null, run: function () { PJ.toast('Porównanie v' + (v.n - 1) + ' → v' + v.n + ': ' + v.changes.length + ' ' + PJ.plural(v.changes.length, 'zmiana', 'zmiany', 'zmian'), { tone: 'info', icon: 'diff' }); } }]; },
      tabs: [{ id: 'zmiany', label: 'Zmiany', render: function () {
        return '<dl class="pj-props"><dt>Obowiązuje od</dt><dd>' + pl(v.from) + '</dd><dt>Przygotował</dt><dd>' + PJ.who(v.by, { size: 'sm' }) + '</dd></dl>' +
          '<section><div class="pj-sec-title">' + icon('diff') + 'Co zmienia<span class="n">' + v.changes.length + '</span></div><ul class="p14-changes">' + v.changes.map(function (ch) { return '<li>' + partTag(ch[0]) + '<span>' + esc(ch[1]) + '</span></li>'; }).join('') + '</ul></section>' +
          '<p class="pj-muted p14-small">Zegary zgłoszeń przyjętych przed datą wersji liczą się według wersji z chwili zgłoszenia; otwarte zgłoszenia przelicza się od daty obowiązywania, historia zostaje w raporcie SLA.</p>';
      } }] });
  }
  // shared entity views of companies, contact persons and contracts point to the old P14; on this screen they open the local ones
  doc.addEventListener('click', function (e) {
    var n = e.target.closest && e.target.closest('[data-entity], [data-p14-pick]');
    if (!n) return;
    if (n.hasAttribute('data-p14-pick')) { e.stopPropagation(); pick(n.getAttribute('data-p14-pick')); return; }
    var ref = n.getAttribute('data-entity'), kind = ref.split(':')[0], id = ref.slice(kind.length + 1), p;
    if (kind === 'company' || kind === 'client') { e.preventDefault(); e.stopPropagation(); showCompany(id); }
    else if (kind === 'person' && (p = D.person(id)) && p.kind === 'contact') { e.preventDefault(); e.stopPropagation(); showPerson(id); }
    else if (kind === 'contract') { e.preventDefault(); e.stopPropagation(); pick(id); }
  }, true);

  // =============================================================================
  // Menus
  // =============================================================================
  PJ.registerMenu('p14-contract', function (anchor, id) {
    var c = byId(id), co = company(c), isEnded = !!ended[c.id];
    return [
      { label: 'Pokaż firmę w panelu', icon: 'building', run: function () { showCompany(co.id); } },
      { label: 'Otwórz firmę w Kontaktach', icon: 'external', run: function () { openKontakty('firma=' + co.id); } },
      { sep: true },
      { label: 'Nowy aneks…', icon: 'file-text', disabled: c.draft ? 'Szkic zmienia się bez aneksu, do podpisania' : null, run: function () { openAnnex(c.id); } },
      { label: 'Zmień plan SLA…', icon: 'gauge', disabled: !c.service ? 'Umowa nie ma części serwisowej' : null, items: c.service ? planItems(c) : null },
      { label: 'Raport SLA za ostatni miesiąc', icon: 'file-text', disabled: !c.service || c.draft ? 'Raport SLA dotyczy części serwisowej obowiązującej umowy' : null, run: function () { window.open(co.id === D.slaReport.client ? 'p15-sla.html?scene=raport' : 'p15-sla.html', '_blank', 'noopener'); } },
      { label: 'Pobierz umowę (PDF)', icon: 'download', run: function () { PJ.toast('Pobieranie: ' + c.id + '.pdf z aneksami i załącznikiem SLA', { icon: 'download' }); } },
      { sep: true },
      c.draft ? { label: 'Odrzuć szkic', icon: 'trash', danger: true, run: function () { removeDraft(c); } }
        : isEnded ? { label: 'Cofnij zakończenie', icon: 'undo', run: function () { var e2 = ended[c.id]; delete ended[c.id]; render(); PJ.toast('Umowa ' + c.id + ' obowiązuje dalej', { undo: function () { ended[c.id] = e2; render(); } }); } }
        : { label: 'Zakończ umowę…', icon: 'archive', danger: true, run: function () { openEnd(c); } },
      { label: 'Archiwizuj', icon: 'archive', disabled: 'Archiwizacja po dacie końca umowy; umowy z dowodami SLA i CRA się nie usuwa' }
    ];
  });
  function planItems(c) {
    return [{ header: 'Plan dla ' + company(c).short + ' (nowa wersja)' }].concat(Object.keys(D.plans).map(function (k) {
      return { label: D.plans[k].name, checked: c.service.plan === k, run: function () { if (c.service.plan === k) PJ.toast('To jest bieżący plan umowy', { tone: 'info' }); else openAnnex(c.id, { plan: k }); } };
    }));
  }
  PJ.registerMenu('p14-plan', function (anchor, id) { return planItems(byId(id)); });
  PJ.registerMenu('p14-contact', function (anchor, ref) {
    var parts = ref.split('|'), c = byId(parts[0]), pid = parts[1], list = c.service.contacts, x = list.filter(function (k) { return k.person === 'person:' + pid; })[0];
    var onlySec = x.role === 'bezpieczeństwa' && list.filter(function (k) { return k.role === 'bezpieczeństwa'; }).length === 1;
    return [
      { label: 'Zmień rolę', icon: 'tag', items: [{ header: 'Rola w ' + c.id }].concat(ROLES.map(function (r) {
        return { label: r, checked: x.role === r, disabled: onlySec && r !== 'bezpieczeństwa' ? 'Umowa musi mieć kontakt bezpieczeństwa (CRA art. 14 ust. 8)' : null, run: function () { setRole(c, x, r); } };
      })) },
      { label: 'Pokaż w panelu', icon: 'panel-right', run: function () { showPerson(pid); } },
      { label: 'Otwórz w Kontaktach', icon: 'external', run: function () { openKontakty('osoba=' + pid); } },
      { sep: true },
      { label: 'Usuń z umowy', icon: 'minus-circle', danger: true, disabled: onlySec ? 'Umowa musi mieć kontakt bezpieczeństwa (CRA art. 14 ust. 8)' : null, run: function () {
        var i = list.indexOf(x); list.splice(i, 1); renderDetail();
        PJ.toast(x.name + ' nie jest już kontaktem ' + c.id + ' (osoba zostaje w Kontaktach)', { undo: function () { list.splice(i, 0, x); renderDetail(); } });
      } }
    ];
  });
  function setRole(c, x, r) {
    if (x.role === r) return;
    var before = x.role; x.role = r; render();
    PJ.toast(x.name + ': rola ' + r + ' w ' + c.id + ' (kontakty zmieniają się bez aneksu)', { undo: function () { x.role = before; render(); } });
  }
  PJ.registerMenu('p14-addcontact', function (anchor, id) {
    var c = byId(id), co = company(c), have = c.service.contacts.map(function (x) { return x.person; });
    var free = (co.persons || []).filter(function (pid) { return have.indexOf('person:' + pid) < 0; }).map(function (pid) { return D.person(pid); });
    return [{ header: 'Osoby firmy ' + co.short + ' (Kontakty)' }].concat(free.length ? free.map(function (p) {
      return { label: p.name, icon: 'user', end: p.title, items: [{ header: 'Rola w ' + c.id }].concat(ROLES.map(function (r) { return { label: r, run: function () {
        var x = { person: 'person:' + p.id, role: r, name: p.name, email: p.email }; c.service.contacts.push(x); render();
        PJ.toast(p.name + ' dodany do ' + c.id + ' jako kontakt ' + r, { undo: function () { c.service.contacts.splice(c.service.contacts.indexOf(x), 1); render(); } });
      } }; })) };
    }) : [{ note: 'Wszystkie osoby firmy są już kontaktami umowy' }]).concat([{ sep: true }, { label: 'Nowa osoba w Kontaktach…', icon: 'user-plus', run: function () { openKontakty('firma=' + co.id); } }]);
  });
  PJ.registerMenu('p14-version', function (anchor, ref) {
    var parts = ref.split('|'), c = byId(parts[0]), list = localVersions[c.id] || [], v = list.filter(function (x) { return x.n === +parts[1]; })[0];
    return [
      { label: 'Oznacz jako podpisany', icon: 'check', run: function () { v.draft = false; applyAnnex(c, v); render(); PJ.toast(v.label + ' podpisany; obowiązuje od ' + pl(v.from), { undo: function () { v.draft = true; revertAnnex(c, v); render(); } }); } },
      { label: 'Pokaż zmiany', icon: 'diff', run: function () { showVersion(c.id, v.n); } },
      { sep: true },
      { label: 'Odrzuć szkic aneksu', icon: 'trash', danger: true, run: function () { var i = list.indexOf(v); list.splice(i, 1); render(); PJ.toast('Odrzucono szkic: ' + v.label, { undo: function () { list.splice(i, 0, v); render(); } }); } }
    ];
  });

  // =============================================================================
  // Window: new contract (company from Kontakty, type, SLA plan template, contacts of the contract)
  // =============================================================================
  function nextNumber() { var n = D.contracts.reduce(function (m, k) { var x = /^UM-2026-(\d+)$/.exec(k.id); return x ? Math.max(m, +x[1]) : m; }, 0) + 1; return 'UM-2026-' + ('00' + n).slice(-3); }
  function openNew(o) {
    o = o || {};
    var no = nextNumber(), st = { co: o.company || 'szpital', type: o.type || 'mieszana', tpl: 'standard', q: '' };
    function companiesHtml() {
      var q = PJ.fold(st.q.trim());
      return D.companies.filter(function (c) { return !q || PJ.fold(c.name + ' ' + c.nip).indexOf(q) >= 0; }).map(function (c) {
        var ks = all().filter(function (k) { return k.client === c.id; });
        return '<label class="p14-pick' + (c.id === st.co ? ' is-on' : '') + '"><input type="radio" name="co" value="' + c.id + '"' + (c.id === st.co ? ' checked' : '') + '><span class="cell-ico">' + icon('building') + '</span><span class="cell-2"><span class="cell-title">' + esc(c.name) + '</span><span class="cell-sub">NIP ' + esc(c.nip) + (c.group ? ' · ' + esc(c.group) : '') + '</span></span>' +
          '<span class="p14-pick-meta">' + (ks.length ? ks.map(function (k) { return '<span class="pj-key">' + esc(k.id) + '</span>'; }).join(' ') : '<span class="pj-muted">bez umowy</span>') + '</span></label>';
      }).join('') || '<div class="pj-muted p14-small">Brak firmy o tej nazwie lub NIP w Kontaktach.</div>';
    }
    function contactsFormHtml() {
      var co = D.company(st.co), cur = {};
      (co.contacts || []).forEach(function (x) { cur[x.person] = x.role; });
      if (st.co === 'szpital') cur['person:wieczorek'] = 'eskalacyjny';
      if (!(co.persons || []).length) return '<div class="p14-nc-row"><span class="cell-2"><span class="cell-title">Firma nie ma jeszcze osób w Kontaktach</span><span class="cell-sub">wpisz kontakt bezpieczeństwa; osoba trafi do umowy, a do Kontaktów dodasz ją osobno</span></span></div><div class="pj-form p14-new-form"><label for="p14-nn">Imię i nazwisko</label><input class="input" id="p14-nn" data-nc-newname autocomplete="off"><label for="p14-ne">E-mail</label><input class="input" id="p14-ne" data-nc-newmail type="email" autocomplete="off"></div>';
      return (co.persons || []).map(function (pid) {
        var p = D.person(pid), r = cur['person:' + pid] || '';
        return '<div class="p14-nc-row"><span class="cell-2"><span class="cell-title">' + esc(p.name) + '</span><span class="cell-sub">' + esc(p.title) + ' · ' + esc(p.email) + '</span></span><select class="select" data-nc-person="' + pid + '" aria-label="Rola ' + esc(p.name) + '"><option value="">bez roli</option>' + ROLES.map(function (x) { return '<option' + (x === r ? ' selected' : '') + '>' + x + '</option>'; }).join('') + '</select></div>';
      }).join('');
    }
    function dealsHtml() {
      var ds = D.deals.filter(function (d) { return d.company === 'company:' + st.co; });
      return '<select class="select" name="deal"><option value="">bez szansy (umowa bez Sprzedaży)</option>' + ds.map(function (d) { return '<option value="' + d.id + '"' + (d.id === (o.deal || (st.co === 'szpital' ? 'sz-bms' : '')) ? ' selected' : '') + '>' + esc(d.title) + ' · ' + esc(d.stage) + '</option>'; }).join('') + '</select>';
    }
    var w = PJ.window({ title: 'Nowa umowa ' + no, icon: 'contract', size: 'lg',
      body: '<div class="p14-new">' +
        '<div class="p14-new-step"><div class="pj-sec-title">' + icon('building') + '1. Firma z Kontaktów</div><label class="search-box pj-search p14-new-q">' + icon('search') + '<input type="text" data-nc="q" placeholder="Szukaj firmy po nazwie lub NIP" aria-label="Szukaj firmy" autocomplete="off"></label>' +
          '<div class="p14-picks" data-nc="cos">' + companiesHtml() + '</div><button class="pj-link p14-small" type="button" data-nc="newco">' + icon('plus', 'icon-sm') + ' Nowa firma w Kontaktach (NIP)</button></div>' +
        '<div class="p14-new-step"><div class="pj-sec-title">' + icon('contract') + '2. Typ umowy i części</div><div class="p14-types">' + TYPES.map(function (t) {
          return '<label class="p14-tpl"><input type="radio" name="type" value="' + t.id + '"' + (t.id === st.type ? ' checked' : '') + '><span><b>' + esc(t.label) + '</b><span>' + esc(t.note) + '</span><span class="p14-ver-parts">' + ['handlowa'].concat(t.parts).map(partTag).join('') + '</span></span></label>';
        }).join('') + '</div><div class="pj-form p14-new-form"><label>Szansa w Sprzedaży</label><div data-nc="deal">' + dealsHtml() + '</div><span class="pj-form-hint">Część handlowa (przedmiot, wartość, fakturowanie) przyjdzie z oferty; w Projektach jest tylko do odczytu.</span>' +
          '<label>Okres</label><div class="p14-new-period"><input class="input" name="from" value="01.02.2027" aria-label="Od (dd.mm.rrrr)"><span>do</span><input class="input" name="to" value="31.01.2030" aria-label="Do (dd.mm.rrrr)"></div></div></div>' +
        '<div class="p14-new-step" data-nc="service"><div class="pj-sec-title">' + icon('gauge') + '3. Część serwisowa: szablon planu SLA</div><div class="p14-tpls">' + Object.keys(D.plans).map(function (k) {
          var p = D.plans[k];
          return '<label class="p14-tpl"><input type="radio" name="tpl" value="' + k + '"' + (k === st.tpl ? ' checked' : '') + '><span><b>' + esc(p.name) + '</b><span>' + esc(p.target) + '</span><span>' + esc(p.rows[0].hours) + '</span></span></label>';
        }).join('') + '</div><div data-nc="tplprev"></div>' +
          '<div class="pj-form p14-new-form"><label>Kalendarz wsparcia</label><select class="select" name="cal">' + Object.keys(D.calendars).map(function (k) { return '<option value="' + k + '"' + (k === 'pl-8-16' ? ' selected' : '') + '>' + esc(D.calendars[k].label) + '</option>'; }).join('') + '</select><span class="pj-form-hint">Kalendarz należy do umowy: dwie umowy tej samej firmy mogą mieć różne godziny.</span></div>' +
          '<div class="pj-sec-title p14-sub">' + icon('users') + 'Kontakty umowy z osób firmy</div><div data-nc="contacts">' + contactsFormHtml() + '</div><span class="pj-form-hint">Kontakt bezpieczeństwa jest wymagany: advisory i powiadomienia z CRA art. 14 ust. 8 idą na jego adres.</span></div>' +
        '<div class="p14-new-step" data-nc="impl"><div class="pj-sec-title">' + icon('rocket') + '4. Część wdrożeniowa</div><p class="p14-small pj-muted">Kamienie odbioru i go-live dodasz w szkicu albo przyjdą z zamrożonej oferty przy „Przekaż do realizacji”. Podprojekt z szablonu Realizacja powstaje w tym samym kroku, w projekcie szansy.</p></div>' +
        '</div>',
      foot: '<span class="p14-foot-note">' + icon('info', 'icon-sm') + 'Szkic nie uruchamia zegarów SLA, dopóki umowa nie obowiązuje</span><button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-nc="create">' + icon('check') + 'Utwórz szkic umowy</button>',
      onOpen: function (bd) {
        function q(s) { return bd.querySelector(s); }
        var on = q('.p14-pick.is-on'); if (on) on.scrollIntoView({ block: 'nearest' });
        function prev() {
          var p = D.plans[q('input[name="tpl"]:checked').value];
          q('[data-nc="tplprev"]').innerHTML = matrixHtml(p) + '<div class="p14-small pj-muted">Kredyt: ' + esc(p.credit) + ' · pauzy: ' + esc(p.pauses.join(', ')) + ' · ostrzeżenie przy ' + p.warnAt + '%. Wartości zmienisz w szkicu przed podpisaniem.</div>';
          q('[name="cal"]').value = p.id === 'premium' ? 'pl-8-18' : 'pl-8-16';
        }
        function parts() {
          var t = TYPES.filter(function (x) { return x.id === q('input[name="type"]:checked').value; })[0];
          q('[data-nc="service"]').hidden = t.parts.indexOf('serwisowa') < 0;
          q('[data-nc="impl"]').hidden = t.parts.indexOf('wdrozeniowa') < 0;
        }
        bd.addEventListener('change', function (e) {
          if (e.target.name === 'tpl') prev();
          if (e.target.name === 'type') parts();
          if (e.target.name === 'co') { st.co = e.target.value; q('[data-nc="cos"]').innerHTML = companiesHtml(); q('[data-nc="contacts"]').innerHTML = contactsFormHtml(); q('[data-nc="deal"]').innerHTML = dealsHtml(); }
        });
        q('[data-nc="q"]').addEventListener('input', function (e) { st.q = e.target.value; q('[data-nc="cos"]').innerHTML = companiesHtml(); });
        q('[data-nc="newco"]').addEventListener('click', function () { PJ.toast('Nowa firma powstaje w Kontaktach: po wpisaniu NIP dane przychodzą z rejestru firm', { tone: 'info', icon: 'building', action: { label: 'Otwórz Kontakty', run: function () { openKontakty(''); } } }); });
        prev(); parts();
        q('[data-nc="create"]').addEventListener('click', function () {
          var t = TYPES.filter(function (x) { return x.id === q('input[name="type"]:checked').value; })[0], hasService = t.parts.indexOf('serwisowa') >= 0;
          var from = isoOfPl(q('[name="from"]').value), to = isoOfPl(q('[name="to"]').value);
          if (!from || !to || to <= from) { q('[name="to"]').classList.add('is-invalid'); PJ.toast('Podaj okres umowy w formacie dd.mm.rrrr (koniec po początku)', { tone: 'warn' }); return; }
          var contacts = [];
          bd.querySelectorAll('[data-nc-person]').forEach(function (s) { if (s.value) { var p = D.person(s.getAttribute('data-nc-person')); contacts.push({ person: 'person:' + p.id, role: s.value, name: p.name, email: p.email }); } });
          var nn = q('[data-nc-newname]'), ne = q('[data-nc-newmail]');
          if (nn && nn.value.trim() && /^\S+@\S+\.\S+$/.test(ne.value.trim())) contacts.push({ person: 'person:nowy-' + st.co, role: 'bezpieczeństwa', name: nn.value.trim(), email: ne.value.trim() });
          if (hasService && !contacts.some(function (x) { return x.role === 'bezpieczeństwa'; })) {
            bd.querySelectorAll('[data-nc-person]').forEach(function (s) { s.classList.add('is-invalid'); });
            if (nn) { nn.classList.add('is-invalid'); ne.classList.add('is-invalid'); }
            PJ.toast('Wskaż kontakt bezpieczeństwa (wymagany dla CRA)', { tone: 'warn' }); return;
          }
          var pk = q('input[name="tpl"]:checked').value, co = D.company(st.co), dealId = q('[name="deal"]').value;
          var c = { id: no, kind: 'contract', draft: true, client: co.id, company: 'company:' + co.id, type: t.id, typeLabel: t.label.toLowerCase(), from: from, to: to,
            products: hasService ? 'NextApp 2.4, 2.5' : '-', annexes: [], plan: hasService ? pk : null,
            commercial: { buyer: 'company:' + co.id, endUser: 'company:' + co.id, subject: null, valueNote: 'uzupełni Sprzedaż z oferty', period: pl(from) + ' - ' + pl(to), renewal: '-', invoicing: '-', deal: dealId ? 'deal:' + dealId : null, owner: 'kw' },
            service: hasService ? { plan: pk, calendar: q('[name="cal"]').value, products: [['nextapp', '2.4'], ['nextapp', '2.5']], supportPeriod: 'do 30.06.2029 (linia 2.4), do 31.12.2031 (linia 2.5)', commitments: [], pauses: D.plans[pk].pauses.slice(),
              escalation: [['RK', 'Koordynator zgłoszeń'], ['AK', 'PM']], contacts: contacts } : null,
            implementation: t.parts.indexOf('wdrozeniowa') >= 0 ? { annex: 'umowa (szkic)', project: null, milestones: [], golive: null } : null };
          w.close();
          D.addContract(c); pick(c.id);
          PJ.toast('Utworzono szkic ' + no + ' · ' + co.short + ' · ' + t.label.toLowerCase() + (hasService ? ' · ' + D.plans[pk].name : ''), { undo: function () { removeDraft(c, true); } });
        });
      } });
  }
  function removeDraft(c, silent) {
    if (!c.draft || !D.contract(c.id)) return;
    D.removeContract(c.id);
    if (sel === c.id) sel = 'UM-2025-031';
    PJ.ctx(null); render();
    if (!silent) PJ.toast('Odrzucono szkic ' + c.id, { undo: function () { D.addContract(c); pick(c.id); } });
  }

  // =============================================================================
  // Window: annex = new version with a date of effect
  // =============================================================================
  function openAnnex(cid, o) {
    o = o || {};
    var c = byId(cid);
    if (!c || c.draft) { PJ.toast('Szkic umowy zmienia się bez aneksu', { tone: 'info' }); return; }
    var n = versionsOf(c).length, label = 'Aneks ' + n, open = ticketsOf(c).length;
    var prods = c.service ? c.service.products.map(function (p) { return p[1]; }) : [];
    var preset = { plan: !!o.plan || o.preset === 'plan', impl: o.preset === 'impl', commit: !o.plan && !o.preset && c.id === 'UM-2025-031' };
    var w = PJ.window({ title: label + ' do ' + c.id, icon: 'file-text', size: 'lg',
      body: '<div class="p14-annex">' +
        '<div class="pj-form p14-new-form"><label>Obowiązuje od</label><input class="input" name="from" value="01.01.2027" aria-label="Obowiązuje od (dd.mm.rrrr)"><span class="pj-form-hint">Wersja ' + (n + 1) + '. Wcześniejsze wersje zostają w historii umowy.</span></div>' +
        '<div class="pj-sec-title p14-sub">' + icon('diff') + 'Co zmienia</div><div class="p14-ax">' +
        axRow('plan', 'Plan SLA', 'gauge', '<select class="select" name="plan">' + Object.keys(D.plans).map(function (k) { return '<option value="' + k + '"' + (k === (o.plan || (c.service && c.service.plan === 'premium' ? 'standard' : 'premium')) ? ' selected' : '') + '>' + esc(D.plans[k].name) + '</option>'; }).join('') + '</select>', preset.plan, !c.service && !preset.plan) +
        axRow('cal', 'Kalendarz wsparcia', 'calendar', '<select class="select" name="cal">' + Object.keys(D.calendars).map(function (k) { return '<option value="' + k + '"' + (c.service && k === c.service.calendar ? ' selected' : '') + '>' + esc(D.calendars[k].label) + '</option>'; }).join('') + '</select>', false, !c.service) +
        axRow('lines', 'Produkty i linie', 'package', ['2.3', '2.4', '2.5'].map(function (l) { return '<label class="p14-inl"><input type="checkbox" name="line" value="' + l + '"' + (prods.indexOf(l) >= 0 ? ' checked' : '') + '> NextApp ' + l + '</label>'; }).join(''), false, !c.service) +
        axRow('commit', 'Zobowiązanie', 'flag', '<input class="input" name="commit" value="Eksport raportu SLA do PDF do 31.03.2027 (NA-235)" aria-label="Treść zobowiązania">', preset.commit, !c.service) +
        axRow('impl', 'Część wdrożeniowa', 'rocket', '<span class="p14-small pj-muted">' + (c.implementation ? 'zmiana kamieni odbioru lub terminu go-live' : 'nowa część: kamienie odbioru i go-live z oferty') + '</span>', preset.impl, false) +
        '<div class="p14-ax-row is-locked" aria-disabled="true" data-tip="Wartość, okres, odnowienie i fakturowanie zmienia Sprzedaż; aneks pobierze je stamtąd"><span class="p14-ax-check">' + icon('lock') + '</span><span class="p14-ax-label">' + icon('briefcase') + 'Część handlowa</span><span class="p14-small pj-muted">edytuje Sprzedaż</span></div>' +
        '</div><div class="pj-box p14-ax-prev" data-ax="prev"></div></div>',
      foot: '<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ax="create">' + icon('check') + 'Utwórz szkic aneksu</button>',
      onOpen: function (bd) {
        function q(s) { return bd.querySelector(s); }
        function changes() {
          var out = [];
          if (q('[data-ax-on="plan"]').checked) { var pk = q('[name="plan"]').value; out.push(['serwisowa', c.service ? 'Plan SLA: ' + plan(c).name + ' → ' + D.plans[pk].name : 'Nowa część serwisowa: plan SLA ' + D.plans[pk].name, 'plan', pk]); }
          if (q('[data-ax-on="cal"]').checked) { var ck = q('[name="cal"]').value; if (!c.service || ck !== c.service.calendar) out.push(['serwisowa', 'Kalendarz wsparcia: ' + D.calendars[ck].label, 'cal', ck]); }
          if (q('[data-ax-on="lines"]').checked) {
            var ls = Array.prototype.map.call(bd.querySelectorAll('[name="line"]:checked'), function (x) { return x.value; });
            var add = ls.filter(function (l) { return prods.indexOf(l) < 0; }), rem = prods.filter(function (l) { return ls.indexOf(l) < 0; });
            if (add.length || rem.length) out.push(['serwisowa', 'Produkty: ' + (add.length ? 'dodane ' + add.join(', ') : '') + (add.length && rem.length ? '; ' : '') + (rem.length ? 'usunięte ' + rem.join(', ') : ''), 'lines', ls]);
          }
          if (q('[data-ax-on="commit"]').checked && q('[name="commit"]').value.trim()) out.push(['serwisowa', q('[name="commit"]').value.trim(), 'commit']);
          if (q('[data-ax-on="impl"]').checked) out.push(['wdrozeniowa', c.implementation ? 'Kamienie odbioru: zmiana terminu go-live' : 'Nowa część wdrożeniowa: kamienie odbioru i go-live', 'impl']);
          return out;
        }
        function prev() {
          bd.querySelectorAll('[data-ax-on]').forEach(function (x) { x.closest('.p14-ax-row').classList.toggle('is-on', x.checked); });
          var ch = changes(), from = isoOfPl(q('[name="from"]').value);
          q('[data-ax="prev"]').innerHTML = ch.length ? '<div class="pj-box-title">' + icon('history') + label + ' · wersja ' + (n + 1) + (from ? ' od ' + pl(from) : '') + '</div><ul class="p14-changes">' + ch.map(function (x) { return '<li>' + partTag(x[0]) + '<span>' + esc(x[1]) + '</span></li>'; }).join('') + '</ul>' +
            (c.service ? '<div class="pj-box-text">Zgłoszenia przyjęte przed datą liczą się według wersji ' + n + '. Otwarte w dniu zmiany (' + open + ') przelicza się od tej daty; historia zostaje w raporcie SLA.</div>' : '')
            : '<div class="pj-box-text">Zaznacz, co zmienia aneks.</div>';
        }
        bd.addEventListener('change', prev); bd.addEventListener('input', prev);
        prev();
        q('[data-ax="create"]').addEventListener('click', function () {
          var ch = changes(), from = isoOfPl(q('[name="from"]').value);
          if (!from || from <= D.NOW.slice(0, 10)) { q('[name="from"]').classList.add('is-invalid'); PJ.toast('Data obowiązywania musi być późniejsza niż dziś (dd.mm.rrrr)', { tone: 'warn' }); return; }
          if (!ch.length) { PJ.toast('Zaznacz, co zmienia aneks', { tone: 'warn' }); return; }
          var v = { n: n + 1, label: label, from: from, by: D.me, draft: true, title: ch[0][1].replace(/:.*$/, ''), changes: ch };
          (localVersions[c.id] = localVersions[c.id] || []).push(v);
          w.close(); pick(c.id, true); jump('aneksy');
          PJ.toast('Szkic: ' + label + ' do ' + c.id + ' od ' + pl(from) + ' · ' + ch.length + ' ' + PJ.plural(ch.length, 'zmiana', 'zmiany', 'zmian'), { undo: function () { var l = localVersions[c.id]; l.splice(l.indexOf(v), 1); render(); } });
        });
      } });
  }
  function annexCount(c) { return versionsOf(c).filter(function (v) { return v.n > 1 && !v.draft; }).length; }
  function axRow(id, label, ic, ctrl, on, locked) {
    if (locked) return '<div class="p14-ax-row is-locked" aria-disabled="true" data-tip="Umowa nie ma części serwisowej; najpierw dodaj plan SLA"><span class="p14-ax-check">' + icon('lock') + '</span><span class="p14-ax-label">' + icon(ic) + esc(label) + '</span></div>';
    return '<div class="p14-ax-row' + (on ? ' is-on' : '') + '"><label class="p14-ax-label"><input type="checkbox" data-ax-on="' + id + '"' + (on ? ' checked' : '') + '>' + icon(ic) + esc(label) + '</label><span class="p14-ax-ctrl">' + ctrl + '</span></div>';
  }
  // a signed annex changes the service part of the contract in this mockup (plan, calendar, lines); undo restores it
  function applyAnnex(c, v) {
    if (!c.service) return;
    v.before = { plan: c.service.plan, calendar: c.service.calendar, products: c.service.products.slice(), cplan: c.plan };
    v.changes.forEach(function (ch) {
      if (ch[2] === 'plan') { c.service.plan = ch[3]; c.plan = ch[3]; }
      if (ch[2] === 'cal') c.service.calendar = ch[3];
      if (ch[2] === 'lines') c.service.products = ch[3].map(function (l) { return ['nextapp', l]; });
    });
  }
  function revertAnnex(c, v) { if (!v.before) return; c.service.plan = v.before.plan; c.plan = v.before.cplan; c.service.calendar = v.before.calendar; c.service.products = v.before.products; }

  // =============================================================================
  // Ending a contract: the one effects window (PJ.impactWindow)
  // =============================================================================
  function openEnd(c) {
    var co = company(c), t = ticketsOf(c), inst = installsOf(c), proj = projectsOf(c), root = proj.filter(function (p) { return !p.parent; })[0];
    // only a renewal deal decides the renewal; a related deal (an annex like the Wodociągi migration) does not
    var deal = c.commercial && c.commercial.renewalDeal ? D.deal(c.commercial.renewalDeal) : null, sec = c.service ? c.service.contacts.filter(function (x) { return x.role === 'bezpieczeństwa'; })[0] : null;
    var lines = D.lines.filter(function (l) { return inst.some(function (i) { return i.version.indexOf(l.id + '.') === 0; }); });
    var risky = t.filter(function (x) { return x.risk !== 'ok'; });
    var openMs = c.implementation ? (c.implementation.milestones || []).map(function (id) { return D.entity('milestone:' + id); }).filter(function (m) { return m && m.state !== 'dotrzymany'; }) : [];
    var radio = function (name, opts) { return '<div class="p14-end-opts">' + opts.map(function (o, i) { return '<label class="p14-inl"><input type="radio" name="' + name + '" value="' + o[0] + '"' + (i === 0 ? ' checked' : '') + '><span><b>' + esc(o[1]) + '</b><span class="pj-muted">' + esc(o[2]) + '</span></span></label>'; }).join('') + '</div>'; };
    PJ.impactWindow({
      title: 'Zakończyć umowę ' + c.id + '?', icon: 'contract', windowIcon: 'archive', name: c.id + ' · ' + co.name,
      kicker: esc(typeLabel(c)) + (plan(c) ? ' · ' + esc(plan(c).name) : '') + ' · obowiązuje do ' + pl(c.to),
      goneTitle: 'Co się zmieni w dniu zakończenia', goneIcon: 'clock',
      gone: [
        c.service ? ['gauge', 'Plan SLA przestaje liczyć terminy nowych zgłoszeń', 'zgłoszenia przyjęte po dacie końca nie dostają zegara SLA; koordynator przyjmie je jako zwykłe zadania albo odrzuci'] : null,
        c.service ? ['mail', '<b>' + c.service.contacts.length + '</b> ' + PJ.plural(c.service.contacts.length, 'kontakt umowy przestaje', 'kontakty umowy przestają', 'kontaktów umowy przestaje') + ' dostawać powiadomienia o zgłoszeniach', sec ? 'wyjątek: ' + esc(sec.name) + ' dostaje advisory bezpieczeństwa do końca wsparcia linii (CRA)' : ''] : null,
        ['wallet', 'Harmonogram fakturowania kończy się w Rozliczeniach', 'część handlowa należy do Sprzedaży: zmiana trafi do niej jako zdarzenie umowy']
      ].filter(Boolean),
      stays: [
        c.service ? ['briefcase', '<b>' + t.length + '</b> ' + PJ.plural(t.length, 'otwarte zgłoszenie', 'otwarte zgłoszenia', 'otwartych zgłoszeń') + ': ' + t.map(function (x) { return '<span class="pj-key">' + x.key + '</span>'; }).join(', '), risky.length ? risky.length + ' ' + PJ.plural(risky.length, 'wymaga', 'wymagają', 'wymaga') + ' uwagi (zagrożone, przekroczone albo w pauzie); decyzja niżej' : 'wszystkie w terminie; decyzja niżej'] : null,
        inst.length ? ['server', PJ.plural(inst.length, 'Instalacja', 'Instalacje', 'Instalacje') + ': ' + inst.map(function (i) { return esc(i.env) + ' NextApp ' + esc(i.version); }).join(', '), 'instalacje zostają w rejestrze: z nich wynika, komu wysłać advisory' + (lines.length ? '; linia ' + lines.map(function (l) { return l.id + ' wspierana do ' + F.date(l.supportTo); }).join(', ') : '')] : null,
        openMs.length ? ['milestone', '<b>' + openMs.length + '</b> ' + PJ.plural(openMs.length, 'kamień odbioru przed terminem', 'kamienie odbioru przed terminem', 'kamieni odbioru przed terminem'), openMs.map(function (m) { return esc(m.title) + ' ' + F.date(m.date); }).join(', ') + '; wdrożenie trzeba zamknąć albo przenieść do nowej umowy'] : null,
        deal ? ['trending-up', 'Szansa „' + esc(deal.title) + '” w Sprzedaży', 'odnowienie: decyzja niżej; prowadzi ' + esc(D.person(deal.owner).name)] : null,
        ['archive', annexCount(c) ? 'Umowa, ' + annexCount(c) + ' ' + PJ.plural(annexCount(c), 'aneks', 'aneksy', 'aneksów') + ' i raporty SLA' : 'Umowa i raporty SLA', 'archiwum przez ' + D.retention.craYears + ' lat (dowody SLA i CRA); umowy się nie usuwa'],
        root ? ['folder', 'Projekt ' + esc(root.name) + (proj.length > 1 ? ' z ' + (proj.length - 1) + ' ' + PJ.plural(proj.length - 1, 'podprojektem', 'podprojektami', 'podprojektami') : ''), 'po zamknięciu zgłoszeń zaproponujemy archiwizację projektu (Projekty → archiwizuj)'] : null
      ].filter(Boolean),
      extra: '<section class="pj-del-sec p14-end"><div class="pj-sec-title">' + icon('sliders') + 'Decyzje</div>' +
        '<div class="pj-form p14-new-form"><label>Data zakończenia</label><input class="input" name="end" value="' + pl(c.to) + '" aria-label="Data zakończenia (dd.mm.rrrr)"></div>' +
        (c.service ? '<div class="p14-lbl">Otwarte zgłoszenia</div>' + radio('tickets', [['finish', 'Dokończ w terminach umowy', 'zegary liczą do zamknięcia zgłoszeń przyjętych przed datą końca'], ['close', 'Zamknij w dniu końca', 'powód „koniec umowy”, e-mail do zgłaszających']]) : '') +
        (inst.length ? '<div class="p14-lbl">Instalacje</div>' + radio('installs', [['keep', 'Zostaw w rejestrze', 'advisory bezpieczeństwa dalej do kontaktu bezpieczeństwa'], ['retire', 'Oznacz jako wycofane u klienta', 'po potwierdzeniu klienta; advisory przestają być wysyłane']]) : '') +
        '<div class="p14-lbl">Odnowienie</div>' + radio('renewal', deal ? [['keep', 'Zostaw szansę w Sprzedaży', 'handlowiec dostanie powiadomienie o końcu umowy'], ['lost', 'Poproś Sprzedaż o zamknięcie szansy', 'jako przegranej, z powodem z tej umowy']] : [['none', 'Bez odnowienia', 'w Sprzedaży nie ma szansy dla tej umowy'], ['new', 'Poproś Sprzedaż o szansę odnowienia', 'handlowiec dostanie zadanie']]) +
        '</section>',
      undo: 'Do daty zakończenia można to cofnąć w menu umowy; potem umowa jest archiwalna i tylko do odczytu.',
      confirm: 'Zakończ umowę', confirmIcon: 'archive', typeName: c.id,
      onConfirm: function (bd) {
        var end = isoOfPl((bd.querySelector('[name="end"]') || {}).value) || c.to;
        var tk = bd.querySelector('[name="tickets"]:checked'), dec = { date: end, tickets: tk ? tk.value : null };
        ended[c.id] = dec; render();
        PJ.toast('Umowa ' + c.id + ' kończy się ' + pl(end) + (dec.tickets === 'close' ? '; zgłoszenia zostaną zamknięte w dniu końca' : dec.tickets ? '; otwarte zgłoszenia dokończymy w terminach' : ''), { icon: 'archive', undo: function () { delete ended[c.id]; render(); } });
      }
    });
  }

  // picking a client project in the panel selects its contract
  PJ.on('project', function (p) { if (p && p.contract && p.contract !== sel) pick(p.contract); });

  render();
  if (sc.scene === 'nowa') openNew({ company: sc.param('firma') || 'szpital', type: 'mieszana', deal: sc.param('szansa') });
  else if (sc.scene === 'aneks') openAnnex('UM-2025-031');
  else if (sc.scene === 'zakoncz') openEnd(byId('UM-2024-012'));
})();
