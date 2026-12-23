// ===== File: data.js - the shared story of the Projekty mockups (window.PJ_DATA): people, agents, clients, contracts, projects, releases, tasks, tickets, security, data elements, roadmap, procedures =====
// Classic script, no dependencies. Load after shared/sprite.js and before shared/pj.js.
// ONE source of numbers: every figure that appears on more than one screen is computed here into PJ_DATA.facts and reaches
// the screens through data-bind (see pj.js). Screens never type those numbers themselves.
//
// PUBLIC SURFACE: window.PJ_DATA (D)
//   D.NOW, D.org, D.me                       '2026-12-03T10:30', {name}, id of the signed-in person (pj.js may change it)
//   D.people, D.agents, D.clients, D.contracts, D.plans, D.projects, D.types, D.modules
//   D.lines, D.releases, D.installs, D.tasks, D.mrs, D.tickets, D.findings, D.psirt, D.sbom, D.items (NextApp elements)
//   D.roadmap, D.deployment, D.commitments, D.risks, D.cra, D.procedures, D.testRounds, D.envs, D.git, D.inbox, D.work, D.slaReport
//   D.securityServices, D.meshNodes        security tools as TentaFlow services (Serwisy; s.catalog: image, variants, sizes)
//                                          and the mesh nodes they run on (docker, ram, cpu, note)
//   D.incidents, D.incident(key)           closed severe incident INC-2026-003 (CRA clocks, timeline axis and marks)
//   D.holidays                             [[iso, name]] of the PL calendar; D.time.holiday(iso), D.time.isWorkday(iso)
//   D.procedures[].terms                   {note, items: [{ids, step, kind, label, value, tip}]} deadlines on the drawings
//   D.companies (= D.clients), D.persons    companies of Kontakty (company:<id>) and their contact persons (person:<id>, kind 'contact')
//   D.contracts[]                          parts: commercial (Sprzedaż, read-only here; billing = pool, rate, rules), service (SLA plan,
//                                          calendar, contacts with contract roles), implementation (UM-2025-031, Aneks 2)
//   D.projects[]                           parent / children / fullName: client projects en, wo, sz with subprojects
//   D.projectTree(), D.familyOf(id)        roots with their children; a project with its subprojects
//   D.tasksOf(id, withChildren), D.ticketsOf(id, withChildren), D.findingsOf(id), D.sbomOf(id), D.releasesOf(id), D.linesOf(id)
//                                          what a module shows for the project of the panel (never another project's data)
//   D.tfTasks, D.tfFindings, D.tfSbom      TentaFlow (GitHub, Kanban, line 0.4); D.wdTasks / D.deploymentTasks: WD schedule
//   D.tickets[]                            clocks computed from the plan and the calendar (TARGETS), risk from the clocks,
//                                          nextClock = the nearest unmet target; D.facts.sla.lists = the same sets everywhere
//   D.deals, D.offers, D.activities, D.budgets   Sprzedaż (szanse, oferty v1-v2 with the calculation), Aktywności, Finanse of WD
//   D.documents (per project), D.repos, D.ml      modules Dokumentacja (P21), Repozytoria (P22, P17), ML Studio (P26)
//   D.platformInbox, D.inboxKind           the platform inbox (P27) next to D.inbox; D.trash, D.orgTrash, D.retention (P28)
//   D.agentTests                           plans and runs of the agent tests in the GUI (P23)
//   lookups: D.person(id) (people, agents, contacts), D.project(id), D.client(id), D.company(id), D.deal(id), D.offer(id), D.task(key), D.ticket(key), D.finding(key),
//            D.item(id), D.release(v), D.mr(id), D.proc(id), D.itemsOf(projectId), D.entity('kind:id')
//   time:    D.time.toMin(iso), D.time.work(fromIso, toIso, cal), D.time.addWork(iso, min, cal), D.time.clock(clockDef) -> {status, v, text, ...}
//   format:  D.fmt.int(n), D.fmt.bytes(n), D.fmt.date(iso), D.fmt.dt(iso), D.fmt.dur(min, cal), D.fmt.plural(n, a, b, c)
//   D.facts                                 numbers for data-bind, computed from the data above
(function () {
  'use strict';

  // =============================================================================
  // Time: DZIŚ = Thursday 03.12.2026, 10:30 Europe/Warsaw. Wall-clock minutes are computed in UTC arithmetic.
  // =============================================================================
  var NOW = '2026-12-03T10:30';
  // Public holidays of the PL calendar (the one list every calendar, deadline and Gantt chart of the set uses)
  var HOLIDAY_LIST = [['2026-11-01', 'Wszystkich Świętych'], ['2026-11-11', 'Narodowe Święto Niepodległości'], ['2026-12-24', 'Wigilia'], ['2026-12-25', 'Boże Narodzenie'],
    ['2026-12-26', 'Drugi dzień świąt'], ['2027-01-01', 'Nowy Rok'], ['2027-01-06', 'Trzech Króli']];
  var HOLIDAYS = {};
  HOLIDAY_LIST.forEach(function (h) { HOLIDAYS[h[0]] = h[1]; });
  // Working days that end early (minute of the day the work stops): 31.12 afternoon is free in the PL calendar of the set
  var HALF_DAYS = { '2026-12-31': 720 };
  var CALENDARS = {
    '24/7': { label: '24/7', continuous: true },
    'pl-8-18': { label: 'pn-pt 8-18, kalendarz PL', from: 480, to: 1080 },
    'pl-8-16': { label: 'pn-pt 8-16, kalendarz PL', from: 480, to: 960 }
  };
  function pad(n) { return (n < 10 ? '0' : '') + n; }
  function toMin(s) {
    var m = /^(\d{4})-(\d\d)-(\d\d)(?:T(\d\d):(\d\d))?$/.exec(s);
    return Math.round(Date.UTC(+m[1], +m[2] - 1, +m[3], +(m[4] || 0), +(m[5] || 0)) / 60000);
  }
  function isoDay(min) { var d = new Date(min * 60000); return d.getUTCFullYear() + '-' + pad(d.getUTCMonth() + 1) + '-' + pad(d.getUTCDate()); }
  function workMinutes(a, b, calId) {
    var cal = CALENDARS[calId || '24/7'];
    if (b <= a) return 0;
    if (cal.continuous) return b - a;
    var total = 0;
    for (var day = Math.floor(a / 1440) * 1440; day < b; day += 1440) {
      var wd = new Date(day * 60000).getUTCDay();
      if (wd === 0 || wd === 6 || HOLIDAYS[isoDay(day)]) continue;
      var s = Math.max(a, day + cal.from), e = Math.min(b, day + Math.min(cal.to, HALF_DAYS[isoDay(day)] || cal.to));
      if (e > s) total += e - s;
    }
    return total;
  }
  // The moment `minutes` of working time after `a` in the calendar: SLA deadlines are computed, never typed
  function addWork(a, minutes, calId) {
    var cal = CALENDARS[calId || '24/7'];
    if (cal.continuous) return a + minutes;
    var left = minutes;
    for (var day = Math.floor(a / 1440) * 1440; ; day += 1440) {
      var wd = new Date(day * 60000).getUTCDay();
      if (wd === 0 || wd === 6 || HOLIDAYS[isoDay(day)]) continue;
      var s = Math.max(a, day + cal.from), e = day + Math.min(cal.to, HALF_DAYS[isoDay(day)] || cal.to);
      if (e <= s) continue;
      if (e - s >= left) return s + left;
      left -= e - s;
    }
  }
  function isoOf(min) { var d = new Date(min * 60000); return isoDay(min) + 'T' + pad(d.getUTCHours()) + ':' + pad(d.getUTCMinutes()); }
  function plural(n, one, few, many) {
    var m10 = n % 10, m100 = n % 100;
    if (n === 1) return one;
    return m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? few : many;
  }
  // Duration wording: continuous time in hours up to 72 h, then days; working time in working days of the calendar.
  function fmtDur(min, calId) {
    var cal = CALENDARS[calId || '24/7'];
    min = Math.max(0, Math.round(min));
    if (cal.continuous) {
      if (min >= 72 * 60) { var d = Math.floor(min / 1440), hh = Math.floor((min % 1440) / 60); return d + ' ' + plural(d, 'dzień', 'dni', 'dni') + (hh ? ' ' + hh + ' h' : ''); }
      var h = Math.floor(min / 60), m = min % 60;
      return h ? h + ' h' + (m ? ' ' + m + ' min' : '') : m + ' min';
    }
    var len = cal.to - cal.from;
    if (min >= len) { var wd = Math.floor(min / len), wh = Math.floor((min % len) / 60), wm = min % 60; return wd + ' ' + plural(wd, 'dzień', 'dni', 'dni') + (wh ? ' ' + wh + ' h' : '') + (wm ? ' ' + wm + ' min' : '') + ' rob.'; }
    var h2 = Math.floor(min / 60), m2 = min % 60;
    return (h2 ? h2 + ' h' + (m2 ? ' ' + m2 + ' min' : '') : m2 + ' min') + ' rob.';
  }
  function fmtDate(iso) {
    var p = iso.split('T')[0].split('-');
    return p[2] + '.' + p[1] + (p[0] !== '2026' ? '.' + p[0] : '');
  }
  function fmtDt(iso) { return fmtDate(iso) + (iso.indexOf('T') > 0 ? ' ' + iso.split('T')[1] : ''); }
  function fmtTimeOrDt(iso) { return iso.slice(0, 10) === NOW.slice(0, 10) && iso.indexOf('T') > 0 ? iso.split('T')[1] : fmtDt(iso); }
  // A clock target: {label, due, cal, used?, start?, met?: {at, by}, paused?: {since, reason, side, usedBefore}, na?, late?: {release, date}}
  // status: met | pause | ok | warn | bad. bad = overdue; warn = less than 25% of the target left OR the fix is planned after the
  // deadline (late); ok otherwise. v = fraction still left, 0..1. Overdue time is counted in the calendar of the target.
  function clock(c) {
    var now = toMin(NOW), out = { label: c.label, cal: c.cal || '24/7', due: c.due };
    if (c.na) { out.status = 'na'; out.v = 1; out.text = 'nie dotyczy'; return out; }
    if (c.met) { out.status = 'met'; out.v = 1; out.text = 'dotrzymane ' + fmtTimeOrDt(c.met.at); out.by = c.met.by; return out; }
    var used = c.used;
    if (used === undefined && c.start) {
      var total = workMinutes(toMin(c.start), toMin(c.due), out.cal);
      used = total ? 1 - workMinutes(now, toMin(c.due), out.cal) / total : 1;
    }
    used = Math.max(0, used || 0);
    out.used = used;
    out.v = Math.max(0, Math.min(1, 1 - used));
    if (c.paused) { out.status = 'pause'; out.text = 'pauza od ' + fmtDt(c.paused.since); out.paused = c.paused; out.left = c.paused.left; return out; }
    var due = toMin(c.due);
    if (due <= now) { out.status = 'bad'; out.overdue = workMinutes(due, now, out.cal); out.v = 0; out.text = 'po terminie ' + fmtDur(out.overdue, out.cal); return out; }
    out.left = workMinutes(now, due, out.cal);
    out.late = c.late || null;
    out.status = out.v < 0.25 || c.late ? 'warn' : 'ok';
    out.text = 'zostało ' + fmtDur(out.left, out.cal);
    return out;
  }
  function fmtInt(n) { return String(Math.round(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ' '); }
  function fmtBytes(b) {
    var u = [['GB', 1e9], ['MB', 1e6], ['KB', 1e3]];
    for (var i = 0; i < u.length; i++) if (b >= u[i][1]) { var v = b / u[i][1]; return (v >= 100 ? Math.round(v) : (Math.round(v * 10) / 10)).toString().replace('.', ',') + ' ' + u[i][0]; }
    return b + ' B';
  }

  // Deterministic pseudo-random numbers (mulberry32) for the generators below
  function rng(seed) {
    var a = seed >>> 0;
    return function () { a = (a + 0x6D2B79F5) >>> 0; var t = a; t = Math.imul(t ^ (t >>> 15), t | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  }
  function pick(r, list) { return list[Math.floor(r() * list.length)]; }

  // =============================================================================
  // Organisation, people, agents
  // =============================================================================
  var org = { name: 'Solutio sp. z o.o.', short: 'Solutio' };
  function person(id, name, initials, av, fns, extra) {
    var p = { id: id, kind: 'person', name: name, first: name.split(' ')[0], initials: initials, av: av, functions: fns, fn: fns.join(', '), load: 70, email: id + '@solutio.pl' };
    for (var k in extra) p[k] = extra[k];
    return p;
  }
  var people = [
    person('ak', 'Anna Kowalska', 'AK', 1, ['PM'], { load: 82, note: 'PM NextApp; zastępuje koordynatora zgłoszeń' }),
    person('mn', 'Marek Nowak', 'MN', 2, ['Developer'], { load: 96 }),
    person('pz', 'Piotr Zieliński', 'PZ', 3, ['Developer'], { load: 88, note: 'główny dev: Import OPC' }),
    person('ew', 'Ewa Wiśniewska', 'EW', 4, ['Tester'], { load: 84 }),
    person('tl', 'Tomasz Lewandowski', 'TL', 5, ['Designer'], { load: 58 }),
    person('kd', 'Karolina Dąbrowska', 'KD', 6, ['Release Manager'], { load: 72 }),
    person('jw', 'Jan Wójcik', 'JW', 7, ['DevOps'], { load: 64, absence: 'nieobecny 07-08.12' }),
    person('jm', 'Joanna Mazur', 'JM', 8, ['Security / PSO'], { load: 91, note: 'przedstawiciel producenta w ENISA SRP' }),
    person('rk', 'Robert Krawczyk', 'RK', 5, ['Koordynator zgłoszeń'], { load: 77 }),
    person('ps', 'Paweł Szymański', 'PS', 2, ['Developer'], { load: 61, note: 'zastępca głównego deva Import OPC' }),
    person('kw', 'Krzysztof Wróbel', 'KW', 3, ['Handlowiec'], { load: 66, note: 'Sprzedaż: szanse i oferty klientów' }),
    person('mk', 'Magdalena Kamińska', 'MK', 8, ['Dyrektor Działu Realizacji', 'Właściciel procesów'], { load: 40, note: 'właściciel procesów organizacji: zmienia procedury obowiązkowe' }),
    // Dział Sprzedaży: a director, two team leads and their sales people (reporting lines of orgUnits)
    person('dh', 'Dariusz Hoffman', 'DH', 4, ['Dyrektor handlowy'], { load: 55 }),
    person('ib', 'Iwona Bąk', 'IB', 6, ['Kierownik sprzedaży'], { load: 70 }),
    person('gs', 'Grzegorz Sadowski', 'GS', 1, ['Kierownik sprzedaży'], { load: 74 }),
    person('ol', 'Oliwia Lis', 'OL', 7, ['Handlowiec'], { load: 62 }),
    person('nw', 'Natalia Wilk', 'NW', 2, ['Handlowiec'], { load: 68 }),
    person('fa', 'Filip Adamski', 'FA', 5, ['Handlowiec'], { load: 59 })
  ];
  // applications of the platform each person may open (RBAC gives the application, założenia 22.5): Sprzedaż and Rozliczenia
  // only for sales, management and finance; the sidebar hides an application the person has no right to
  var APPS_ALL = ['projekty', 'kontakty', 'notatki', 'kalendarz', 'chat', 'ml', 'agenci', 'flow'];
  var APPS_FIN = { ak: 1, kw: 1, mk: 1, dh: 1, ib: 1, gs: 1, ol: 1, nw: 1, fa: 1 };
  people.forEach(function (p) { p.apps = APPS_ALL.concat(APPS_FIN[p.id] ? ['sprzedaz', 'rozliczenia'] : []); });
  var agents = [
    { id: 'ag-test', kind: 'agent', name: 'Agent testujący', initials: 'AT', model: 'qwen3-coder', local: true, fn: 'Tester' },
    { id: 'ag-sec', kind: 'agent', name: 'Agent security', initials: 'AS', model: 'qwen3-coder', local: true, fn: 'Security' },
    { id: 'ag-review', kind: 'agent', name: 'Agent review', initials: 'AR', model: 'gpt-oss-120b', local: true, fn: 'Review kodu' },
    { id: 'ag-dev', kind: 'agent', name: 'Agent programista', initials: 'AP', model: 'qwen3-coder', local: true, fn: 'Drobne poprawki' },
    { id: 'ag-doc', kind: 'agent', name: 'Agent dokumentalista', initials: 'AD', model: 'gpt-oss-120b', local: true, fn: 'Dokumentacja' },
    { id: 'ag-explore', kind: 'agent', name: 'Agent eksplorator', initials: 'AE', model: 'qwen3-vl', local: true, fn: 'Eksploracja interfejsu' }
  ];

  // =============================================================================
  // Clients, contracts, SLA plans
  // =============================================================================
  var plans = {
    premium: {
      id: 'premium', name: 'Premium 24/7',
      rows: [
        { p: 'P1', reaction: '30 min', workaround: '4 h', resolve: '2 dni rob.', hours: '24/7 (rozwiązanie w dniach rob.)' },
        { p: 'P2', reaction: '2 h', workaround: '1 dzień rob.', resolve: '5 dni rob.', hours: 'pn-pt 8-18, kalendarz PL' },
        { p: 'P3', reaction: '8 h rob.', workaround: '-', resolve: '20 dni rob.', hours: 'pn-pt 8-18' },
        { p: 'P4', reaction: '2 dni rob.', workaround: '-', resolve: 'następne wydanie', hours: 'pn-pt 8-18' }
      ],
      target: '95% zgłoszeń P1-P2 w terminie w miesiącu',
      credit: '5% opłaty miesięcznej za miesiąc poniżej celu, maksymalnie 20%',
      pauses: ['czeka na klienta', 'brak dostępu po stronie klienta', 'okno serwisowe klienta'],
      warnAt: 75
    },
    standard: {
      id: 'standard', name: 'Standard 8x5',
      rows: [
        { p: 'P1', reaction: '2 h rob.', workaround: '1 dzień rob.', resolve: '5 dni rob.', hours: 'pn-pt 8-16, kalendarz PL' },
        { p: 'P2', reaction: '4 h rob.', workaround: '3 dni rob.', resolve: '10 dni rob.', hours: 'pn-pt 8-16, kalendarz PL' },
        { p: 'P3', reaction: '1 dzień rob.', workaround: '-', resolve: '30 dni rob.', hours: 'pn-pt 8-16' },
        { p: 'P4', reaction: '3 dni rob.', workaround: '-', resolve: 'następne wydanie', hours: 'pn-pt 8-16' }
      ],
      target: '90% zgłoszeń P1-P2 w terminie w kwartale',
      credit: '3% opłaty kwartalnej, maksymalnie 10%',
      pauses: ['czeka na klienta', 'brak dostępu po stronie klienta'],
      warnAt: 75
    }
  };
  // =============================================================================
  // Companies and persons (Kontakty, core): a client is a company with an active contract (założenia 7.1, 22).
  // Projects keep only references (company:, person:). clients = the same objects under the old name (screens of wave 2 read it).
  // =============================================================================
  function contactPerson(id, name, company, title, email, phone) {
    var parts = name.split(' ');
    return { id: id, kind: 'contact', name: name, first: parts[0], initials: (parts[0][0] + (parts[1] || ' ')[0]).toUpperCase(), av: 4, company: company, title: title, email: email, phone: phone || null, functions: [], fn: title };
  }
  var persons = [
    contactPerson('grabowski', 'Tomasz Grabowski', 'energetyka', 'Kierownik utrzymania IT', 't.grabowski@energetyka-centrum.pl', '+48 22 510 44 10'),
    contactPerson('pawlak', 'Agnieszka Pawlak', 'energetyka', 'Dyrektor IT', 'a.pawlak@energetyka-centrum.pl', '+48 22 510 44 01'),
    contactPerson('soc-energetyka', 'SOC Energetyka', 'energetyka', 'Zespół bezpieczeństwa (skrzynka)', 'soc@energetyka-centrum.pl'),
    contactPerson('zalewski', 'Michał Zalewski', 'energetyka', 'Kierownik zakupów', 'm.zalewski@energetyka-centrum.pl', '+48 22 510 44 30'),
    contactPerson('malinowski', 'Krzysztof Malinowski', 'wodociagi', 'Kierownik działu IT', 'k.malinowski@wodociagi-miejskie.pl', '+48 58 320 11 20'),
    contactPerson('it-wodociagi', 'Dział IT Wodociągów', 'wodociagi', 'Kontakt bezpieczeństwa (skrzynka)', 'it@wodociagi-miejskie.pl'),
    contactPerson('sikora', 'Beata Sikora', 'szpital', 'Kierownik działu technicznego', 'b.sikora@szpital-kopernik.pl', '+48 56 610 22 40'),
    contactPerson('iod-szpital', 'Inspektor bezpieczeństwa IT', 'szpital', 'Kontakt bezpieczeństwa (skrzynka)', 'iod-it@szpital-kopernik.pl'),
    contactPerson('wieczorek', 'Jacek Wieczorek', 'szpital', 'Zastępca dyrektora ds. administracji', 'j.wieczorek@szpital-kopernik.pl', '+48 56 610 22 02'),
    contactPerson('bielak', 'Marek Bielak', 'huta', 'Dyrektor utrzymania ruchu', 'm.bielak@huta-podkarpacie.pl', '+48 17 740 11 05')
  ];
  var personOfContact = {};
  persons.forEach(function (x) { personOfContact[x.id] = x; });
  // contact of a contract: a person of the company with a contract role
  function cc(personId, role) { var x = personOfContact[personId]; return { person: 'person:' + personId, role: role, name: x.name, email: x.email }; }
  var companies = [
    { id: 'energetyka', ref: 'company:energetyka', kind: 'company', name: 'Energetyka Centrum S.A.', short: 'Energetyka', nip: '525-118-42-07', country: 'PL', tz: 'Europe/Warsaw', group: 'Grupa Energetyczna Centrum',
      contract: 'UM-2025-031', project: 'en', contacts: [cc('grabowski', 'techniczny'), cc('pawlak', 'eskalacyjny'), cc('soc-energetyka', 'bezpieczeństwa')],
      slaLast: { month: 'listopad 2026', value: '88,9%', ok: false } },
    { id: 'wodociagi', ref: 'company:wodociagi', kind: 'company', name: 'Wodociągi Miejskie sp. z o.o.', short: 'Wodociągi', nip: '584-021-77-36', country: 'PL', tz: 'Europe/Warsaw', group: null,
      contract: 'UM-2024-012', project: 'wo', contacts: [cc('malinowski', 'techniczny'), cc('it-wodociagi', 'bezpieczeństwa')],
      slaLast: { month: 'III kwartał 2026', value: '93%', ok: true } },
    { id: 'szpital', ref: 'company:szpital', kind: 'company', name: 'Szpital Wojewódzki im. Kopernika', short: 'Szpital', nip: '879-200-61-14', country: 'PL', tz: 'Europe/Warsaw', group: null,
      contract: 'UM-2026-007', project: 'sz', contacts: [cc('sikora', 'techniczny'), cc('iod-szpital', 'bezpieczeństwa')],
      slaLast: { month: 'III kwartał 2026', value: '100%', ok: true } },
    // prospects of Sprzedaż: companies of Kontakty without a contract, so not clients yet
    { id: 'port', ref: 'company:port', kind: 'company', name: 'Port Lotniczy Gdańsk S.A.', short: 'Port Gdańsk', nip: '957-071-12-48', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'cieplownia', ref: 'company:cieplownia', kind: 'company', name: 'Ciepłownia Miejska Toruń sp. z o.o.', short: 'Ciepłownia Toruń', nip: '879-017-63-90', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'politechnika', ref: 'company:politechnika', kind: 'company', name: 'Politechnika Pomorska', short: 'Politechnika', nip: '584-020-35-93', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'huta', ref: 'company:huta', kind: 'company', name: 'Huta Szkła Podkarpacie S.A.', short: 'Huta Podkarpacie', nip: '684-000-51-27', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'mpt', ref: 'company:mpt', kind: 'company', name: 'Miejskie Przedsiębiorstwo Transportu Nadmorze', short: 'MPT Nadmorze', nip: '586-010-44-71', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'bank', ref: 'company:bank', kind: 'company', name: 'Bank Spółdzielczy Mazowsze', short: 'BS Mazowsze', nip: '774-000-83-15', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'logis', ref: 'company:logis', kind: 'company', name: 'Logis Trans sp. z o.o.', short: 'Logis Trans', nip: '593-248-90-12', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'urzad', ref: 'company:urzad', kind: 'company', name: 'Urząd Miasta Nadmorze', short: 'UM Nadmorze', nip: '586-231-23-26', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'farm', ref: 'company:farm', kind: 'company', name: 'Farmacja Północ S.A.', short: 'Farmacja Północ', nip: '583-315-07-64', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'mleczarnia', ref: 'company:mleczarnia', kind: 'company', name: 'Spółdzielnia Mleczarska Kaszuby', short: 'SM Kaszuby', nip: '589-000-17-39', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null },
    { id: 'koleje', ref: 'company:koleje', kind: 'company', name: 'Koleje Regionalne Pomorze sp. z o.o.', short: 'Koleje Pomorze', nip: '958-166-02-48', country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, project: null, contacts: [], slaLast: null }
  ];
  companies.forEach(function (c) { c.persons = persons.filter(function (x) { return x.company === c.id; }).map(function (x) { return x.id; }); });
  // a client is a company with a contract; prospects stay only in Kontakty and Sprzedaż
  var clients = companies.filter(function (c) { return c.contract; });
  // Contracts (core service of contracts): one object with parts. commercial = edited in Sprzedaż (read-only in Projekty),
  // service = SLA plan, calendar, support, commitments, contacts; implementation = acceptance milestones and go-live (optional).
  var contracts = [
    { id: 'UM-2025-031', kind: 'contract', client: 'energetyka', company: 'company:energetyka', type: 'mieszana', typeLabel: 'mieszana (serwis i wdrożenie)', plan: 'premium',
      products: 'NextApp 2.4, 2.5', from: '2025-04-01', to: '2028-03-31', supportPeriod: 'do 30.06.2029 (linia 2.4), do 31.12.2031 (linia 2.5)',
      annexes: ['Aneks 1 (12.11.2025): środowisko testowe', 'Aneks 2 (01.09.2026): wdrożenie DCIM'], commitments: [],
      commercial: { buyer: 'company:energetyka', endUser: 'company:energetyka', subject: 'Licencja i utrzymanie NextApp, wdrożenie DCIM', value: 220000, valueNote: '220 000 zł/rok (część serwisowa) + 380 000 zł (wdrożenie, Aneks 2)',
        period: '01.04.2025 - 31.03.2028', renewal: 'szansa odnowienia 90 dni przed końcem części wdrożeniowej', invoicing: 'serwis kwartalnie z góry; wdrożenie według kamieni odbioru', deal: 'deal:en-odnowienie', renewalDeal: 'deal:en-odnowienie', owner: 'kw' },
      service: { plan: 'premium', calendar: 'pl-8-18', products: [['nextapp', '2.4'], ['nextapp', '2.5']], supportPeriod: 'do 30.06.2029 (linia 2.4), do 31.12.2031 (linia 2.5)', commitments: [],
        pauses: ['czeka na klienta', 'brak dostępu po stronie klienta', 'okno serwisowe klienta'], escalation: [['RK', 'Koordynator zgłoszeń'], ['AK', 'PM'], ['MK', 'Dyrektor Działu Realizacji']],
        contacts: [cc('grabowski', 'techniczny'), cc('pawlak', 'eskalacyjny'), cc('soc-energetyka', 'bezpieczeństwa')] },
      implementation: { annex: 'Aneks 2 (01.09.2026)', project: 'wd', milestones: ['ms-test', 'ms-train', 'ms-golive'], golive: '2027-01-12', value: 380000 } },
    { id: 'UM-2024-012', kind: 'contract', client: 'wodociagi', company: 'company:wodociagi', type: 'serwisowa', typeLabel: 'serwisowa', plan: 'standard',
      products: 'NextApp 2.3', from: '2024-02-01', to: '2027-01-31', supportPeriod: 'do 31.12.2026 (linia 2.3), bezpłatne przejście na 2.4', annexes: [], commitments: [],
      commercial: { buyer: 'company:wodociagi', endUser: 'company:wodociagi', subject: 'Licencja i utrzymanie NextApp', value: 64000, valueNote: '64 000 zł/rok', period: '01.02.2024 - 31.01.2027', renewal: 'brak szansy odnowienia (szansa „Wodociągi - migracja 2.3 → 2.4” to aneks, nie odnowienie)', invoicing: 'rocznie z góry', deal: 'deal:wo-migracja', renewalDeal: null, owner: 'kw' },
      service: { plan: 'standard', calendar: 'pl-8-16', products: [['nextapp', '2.3']], supportPeriod: 'do 31.12.2026 (linia 2.3), bezpłatne przejście na 2.4', commitments: [],
        pauses: ['czeka na klienta', 'brak dostępu po stronie klienta'], escalation: [['RK', 'Koordynator zgłoszeń'], ['AK', 'PM']], contacts: [cc('malinowski', 'techniczny'), cc('it-wodociagi', 'bezpieczeństwa')] },
      implementation: null },
    { id: 'UM-2026-007', kind: 'contract', client: 'szpital', company: 'company:szpital', type: 'serwisowa', typeLabel: 'serwisowa', plan: 'standard',
      products: 'NextApp 2.4', from: '2026-03-01', to: '2029-02-28', supportPeriod: 'do 30.06.2029 (linia 2.4)', annexes: [], commitments: ['poprawka podatności krytycznej w 72 h'],
      commercial: { buyer: 'company:szpital', endUser: 'company:szpital', subject: 'Licencja i utrzymanie NextApp', value: 96000, valueNote: '96 000 zł/rok', period: '01.03.2026 - 28.02.2029', renewal: '-', invoicing: 'kwartalnie', deal: null, owner: 'kw' },
      service: { plan: 'standard', calendar: 'pl-8-16', products: [['nextapp', '2.4']], supportPeriod: 'do 30.06.2029 (linia 2.4)', commitments: ['poprawka podatności krytycznej w 72 h'],
        pauses: ['czeka na klienta', 'brak dostępu po stronie klienta'], escalation: [['RK', 'Koordynator zgłoszeń'], ['AK', 'PM']], contacts: [cc('sikora', 'techniczny'), cc('iod-szpital', 'bezpieczeństwa')] },
      implementation: null }
  ];

  // =============================================================================
  // Project types, modules, projects
  // =============================================================================
  // requires = module of the project; app = application of the platform whose data the module shows (Sprzedaż, Rozliczenia).
  // A module without a screen in this set shows a hint toast (Klient i sprzedaż: screens of wave 3, P30-P33).
  var modules = [
    { id: 'dane', group: 'Podstawa', label: 'Dane', icon: 'database', screen: 'p03-dane.html', always: true },
    { id: 'chat', group: 'Podstawa', label: 'Chat', icon: 'message', screen: 'p18-chat.html' },
    { id: 'dokumentacja', group: 'Podstawa', label: 'Dokumentacja', icon: 'book', screen: 'p21-dokumentacja.html' },
    { id: 'zadania', group: 'Praca', label: 'Zadania', icon: 'board', screen: 'p05-zadania.html' },
    { id: 'sprinty', group: 'Praca', label: 'Sprinty i backlog', icon: 'sprint', screen: 'p05-zadania.html?scene=backlog', requires: 'zadania' },
    { id: 'rytm', group: 'Praca', label: 'Rytm zespołu', icon: 'sun', screen: 'p38-rytm.html', requires: 'zadania', note: 'daily, tydzień, przebieg sprintu i ryzyka; składa się z historii zadań, bez pisania raportów' },
    { id: 'wymagania', group: 'Praca', label: 'Wymagania', icon: 'clipboard', screen: 'p39-wymagania.html', requires: 'zadania', note: 'wymagania z dokumentów klienta (SWZ, PDF, Word, Excel) i szkic harmonogramu do poprawy; po zatwierdzeniu powstają z niego zadania i Harmonogram' },
    { id: 'roadmapa', group: 'Praca', label: 'Roadmapa', icon: 'roadmap', screen: 'p07-roadmapa.html', requires: 'zadania' },
    { id: 'czas', group: 'Praca', label: 'Czas pracy', icon: 'timer', screen: 'p24-czas.html', requires: 'zadania' },
    { id: 'repozytoria', group: 'Wytwarzanie', label: 'Repozytoria', icon: 'repo', screen: 'p22-repozytoria.html', requires: 'zadania' },
    { id: 'wydania', group: 'Wytwarzanie', label: 'Wydania', icon: 'rocket', screen: 'p08-wydania.html', requires: 'zadania' },
    { id: 'testy', group: 'Wytwarzanie', label: 'Testy', icon: 'flask', screen: 'p23-testy.html', note: 'runda wydania (P09) jest osiągalna z Testów i z Wydań' },
    { id: 'bezpieczenstwo', group: 'Wytwarzanie', label: 'Bezpieczeństwo', icon: 'shield', screen: 'p10-podatnosci.html', requires: 'wydania',
      children: [{ id: 'sbom', label: 'SBOM', icon: 'package', screen: 'p11-sbom.html' }] },
    { id: 'cra', group: 'Wytwarzanie', label: 'Zgodność CRA', icon: 'badge-check', screen: 'p16-zgodnosc.html', requires: 'bezpieczenstwo' },
    { id: 'sla', group: 'Klient i sprzedaż', label: 'Umowa i SLA', icon: 'gauge', screen: 'p15-sla.html', requires: 'zadania' },
    { id: 'aktywnosci', group: 'Klient i sprzedaż', label: 'Aktywności', icon: 'activity', screen: 'p32-aktywnosci.html' },
    { id: 'finanse', group: 'Klient i sprzedaż', label: 'Finanse', icon: 'wallet', app: 'Rozliczenia', screen: 'p33-finanse.html' },
    { id: 'ml', group: 'AI', label: 'ML Studio', icon: 'brain', screen: 'p26-ml.html' },
    { id: 'agenci', group: 'AI', label: 'Agenci', icon: 'bot', screen: 'p25-agenci.html' }
  ];
  // applications of the platform installed in the organisation (a module showing their data needs them)
  var apps = { 'Sprzedaż': true, 'Rozliczenia': true, 'Kontakty': true };
  // Templates (założenia 2.2). A client project (template klient) is the parent; Realizacja and Utrzymanie are its subprojects.
  // =============================================================================
  // Templates (decision 2026-12-05): projects have no kinds. A template sets the modules at start, the required roles and the
  // default matrix function x module ('A' manage, 'W' write, 'R' read, '-' none); its label stays on the project as a label.
  // requiredRoles: ids of functions from the role catalog; 'dzial' = at least one org unit in the project's access.
  // =============================================================================
  var FIN_FUNCTIONS = ['PM', 'Handlowiec', 'Dyrektor Działu Realizacji'];
  var MODULE_IDS = modules.map(function (m) { return m.id; });
  // the level of a function in a module before the template's own rules
  var FN_BASE = {
    'PM': { '*': 'A' },
    'Handlowiec': { '*': 'R', aktywnosci: 'W', chat: 'W' },
    // rytm 'W': own note and blocker in the daily, a risk of one's own; the summary, the weekly report and closing a sprint need 'A'
    'Developer': { '*': 'R', dane: 'W', chat: 'W', dokumentacja: 'W', zadania: 'W', sprinty: 'W', rytm: 'W', czas: 'W', repozytoria: 'W', testy: 'W', ml: 'W' },
    'Tester': { '*': 'R', chat: 'W', zadania: 'W', rytm: 'W', czas: 'W', testy: 'A' },
    'Designer': { '*': 'R', dane: 'W', chat: 'W', dokumentacja: 'W', zadania: 'W', rytm: 'W', czas: 'W' },
    'DevOps': { '*': 'R', chat: 'W', zadania: 'W', rytm: 'W', czas: 'W', repozytoria: 'A', wydania: 'W', testy: 'W' },
    'Security / PSO': { '*': 'R', chat: 'W', zadania: 'W', rytm: 'W', bezpieczenstwo: 'A', cra: 'W' },
    'Release Manager': { '*': 'R', chat: 'W', zadania: 'W', rytm: 'W', roadmapa: 'W', wydania: 'A', testy: 'W', dokumentacja: 'W' },
    'Koordynator zgłoszeń': { '*': 'R', chat: 'W', zadania: 'W', rytm: 'W', aktywnosci: 'W', sla: 'A' },
    'Obserwator': { '*': 'R', chat: 'W' },
    'Audytor CRA': { '*': '-', dokumentacja: 'R', wydania: 'R', bezpieczenstwo: 'R', cra: 'R', dane: 'R' }
  };
  function projectTemplate(id, label, icon, desc, modules, requiredRoles, fns, o) {
    o = o || {};
    var allModules = MODULE_IDS;
    var matrix = {};
    // the matrix covers every module (a project may switch on more than its template starts with)
    fns.forEach(function (fn) {
      var row = {};
      allModules.forEach(function (m) {
        var b = FN_BASE[fn] || { '*': 'R' }, lv = b[m] || b['*'];
        // the margin and the calculation: only the functions with access to finance (PJ_DATA.financeFunctions)
        if (m === 'finanse') lv = FIN_FUNCTIONS.indexOf(fn) >= 0 ? (fn === 'PM' ? 'A' : 'R') : '-';
        row[m] = lv;
      });
      matrix[fn] = row;
    });
    return { id: id, label: label, icon: icon, desc: desc, modules: modules, requiredRoles: requiredRoles, sharingOnly: !!o.sharingOnly, matrix: matrix };
  }
  var templates = [
    projectTemplate('dokumenty', 'Dokumenty i chat', 'book', 'Dane, rozmowa z nimi i dokumenty. Bez ról: właściciel i lista udostępnienia.', ['dane', 'chat', 'dokumentacja'], ['PM'], ['PM', 'Obserwator'], { sharingOnly: true }),
    projectTemplate('klient', 'Projekt klienta', 'building', 'Wspólne dane, dokumenty i rozmowa o kliencie; realizacja i utrzymanie jako podprojekty.', ['dane', 'chat', 'dokumentacja', 'zadania'], ['PM', 'dzial'], ['PM', 'Handlowiec', 'Developer', 'Obserwator']),
    projectTemplate('realizacja', 'Realizacja', 'rocket', 'Harmonogram wdrożenia, czas pracy, aktywności i część wdrożeniowa umowy.', ['dane', 'chat', 'zadania', 'rytm', 'wymagania', 'roadmapa', 'czas', 'aktywnosci', 'finanse'], ['PM', 'dzial'], ['PM', 'Developer', 'Designer', 'DevOps', 'Tester', 'Obserwator']),
    projectTemplate('utrzymanie', 'Utrzymanie', 'gauge', 'Zgłoszenia pod SLA z umowy, czas pracy i aktywności.', ['dane', 'chat', 'zadania', 'rytm', 'sla', 'czas', 'aktywnosci'], ['PM', 'Koordynator zgłoszeń', 'dzial'], ['PM', 'Koordynator zgłoszeń', 'Developer', 'Obserwator']),
    projectTemplate('produkt', 'Rozwój produktu', 'package', 'Produkt z repozytoriami, wydaniami, testami, bezpieczeństwem i CRA.', ['dane', 'chat', 'dokumentacja', 'zadania', 'sprinty', 'rytm', 'roadmapa', 'repozytoria', 'wydania', 'testy', 'bezpieczenstwo', 'cra', 'agenci'], ['PM', 'dzial'],
      ['PM', 'Developer', 'Tester', 'Designer', 'Security / PSO', 'Release Manager', 'DevOps', 'Obserwator', 'Audytor CRA']),
    projectTemplate('rnd', 'R&D', 'flask', 'Prace badawcze z roadmapą, repozytorium i czasem pracy.', ['dane', 'chat', 'dokumentacja', 'zadania', 'rytm', 'roadmapa', 'czas', 'repozytoria'], ['PM', 'dzial'], ['PM', 'Developer', 'Designer', 'Obserwator']),
    projectTemplate('ml', 'ML', 'brain', 'Dane i powiązane projekty ML Studio.', ['dane', 'chat', 'ml'], ['PM'], ['PM', 'Developer', 'Obserwator']),
    projectTemplate('pusty', 'Pusty', 'folder', 'Tylko Dane; moduły włączysz później.', ['dane'], ['PM'], ['PM'])
  ];
  var types = {};
  templates.forEach(function (t) { types[t.id] = t; });
  // org units (SPEC 5): the organisation, its departments and a team; head counts as a member
  var orgUnits = [
    { id: 'solutio', name: 'Solutio', parent: null, head: 'mk', members: [] },
    { id: 'sprzedaz', name: 'Dział Sprzedaży', parent: 'solutio', head: 'dh', members: [] },
    { id: 'kluczowi', name: 'Zespół Klientów Kluczowych', parent: 'sprzedaz', head: 'ib', members: ['kw', 'ol'] },
    { id: 'nowy-biznes', name: 'Zespół Nowego Biznesu', parent: 'sprzedaz', head: 'gs', members: ['nw', 'fa'] },
    { id: 'realizacja', name: 'Dział Realizacji', parent: 'solutio', head: 'mk', members: ['ak', 'rk', 'jw'] },
    { id: 'rozwoj', name: 'Dział Rozwoju Produktu', parent: 'solutio', head: 'kd', members: ['mn', 'pz', 'ps', 'ew', 'tl', 'kd'] },
    { id: 'bezpieczenstwo', name: 'Zespół Bezpieczeństwa', parent: 'rozwoj', head: 'jm', members: ['jm'] }
  ];
  // groups of people (shared lists, not org units)
  var groups = [{ id: 'zespol-ml', name: 'Zespół ML', members: ['pz', 'ps', 'ew'] }, { id: 'zarzad', name: 'Zarząd', members: ['mk', 'kd', 'ak'] }];
  // a project: template (the former "type" stays as a read-only alias of it), client 'company:<id>' or null, contract or null
  function project(id, name, template, key, extra) {
    var p = { id: id, kind: 'project', name: name, template: template, key: key, modules: types[template].modules.slice(), pm: 'ak', parent: null, client: null, contract: null };
    for (var k in extra) p[k] = extra[k];
    if (p.client && p.client.indexOf('company:') !== 0) p.client = 'company:' + p.client;
    // company: the same reference; clientId: the bare company id for lookups of tickets, installs and contracts
    p.company = p.client; p.clientId = p.client ? p.client.slice(8) : null;
    p.type = p.template;
    return p;
  }
  // Identifiers of the existing projects (nextapp, tentaflow, ec, wd, wm, sw, przetargi, ml-anomalie) never change: screens and
  // wave 2 use them. The client parents (en, wo, sz) only join.
  var projects = [
    project('nextapp', 'NextApp', 'produkt', 'NA', { fav: true, unit: 'rozwoj', access: [{ kind: 'unit', ref: 'rozwoj', level: 'collab', withChildren: true, expires: null }], product: 'Solutio (NextApp)', about: 'DCIM, zarządzanie nieruchomościami i BMS z integracją urządzeń po Modbus, BACnet i SNMP', deploy: 'u klienta i SaaS', repo: { provider: 'gitlab', url: 'gitlab.solutio.pl/dcim/nextapp', branch: 'main', commit: 'a3f9c1e' }, method: 'Scrum',
      sprint: { name: 'Sprint 49', from: '2026-11-23', to: '2026-12-04', day: 9, days: 10 }, nextSprint: { name: 'Sprint 50', from: '2026-12-07', to: '2026-12-18' }, next: 'Wydanie 2.5.0 · 15.12',
      modules: types.produkt.modules.concat(['czas']) }),
    project('tentaflow', 'TentaFlow', 'produkt', 'TF', { unit: 'rozwoj', access: [{ kind: 'unit', ref: 'rozwoj', level: 'collab', withChildren: true, expires: null }], product: 'TentaFlow', about: 'platforma AI: przepływy, modele, agenci i mesh', deploy: 'self-hosted', repo: { provider: 'github', url: 'github.com/tentaflow/tentaflow', branch: 'main', commit: '7be20d4' },
      method: 'Kanban', line: '0.4 (0.4.0-beta.1, kanał beta)', next: 'Wydanie 0.4.0-beta.2 · 17.12', modules: types.produkt.modules.filter(function (m) { return m !== 'sprinty'; }) }),
    project('en', 'Energetyka - DCIM', 'klient', 'EN', { client: 'energetyka', unit: 'realizacja', access: [{ kind: 'unit', ref: 'realizacja', level: 'collab', withChildren: false, expires: null }, { kind: 'unit', ref: 'sprzedaz', level: 'read', withChildren: true, expires: null }], contract: 'UM-2025-031', fav: true, children: ['wd', 'ec'], next: 'Wdrożenie DCIM · go-live 12.01.2027' }),
    project('wd', 'Realizacja - wdrożenie DCIM', 'realizacja', 'WD', { parent: 'en', client: 'energetyka', unit: 'realizacja', access: [{ kind: 'person', ref: 'pz', level: 'collab', withChildren: false, expires: null }], narrow: [{ kind: 'unit', ref: 'sprzedaz' }], contract: 'UM-2025-031', golive: '2027-01-12', requires: 'NextApp 2.5.0', next: 'Szkolenia administratorów · 08.12', modules: ['dane', 'chat', 'zadania', 'rytm', 'wymagania', 'roadmapa', 'czas', 'aktywnosci', 'finanse', 'testy', 'agenci'] }),
    project('ec', 'Utrzymanie NextApp', 'utrzymanie', 'EC', { parent: 'en', client: 'energetyka', unit: 'realizacja', access: [], narrow: [{ kind: 'unit', ref: 'sprzedaz' }], contract: 'UM-2025-031', fav: true, next: 'Raport SLA listopad · do zatwierdzenia' }),
    project('wo', 'Wodociągi - NextApp', 'klient', 'WO', { client: 'wodociagi', unit: 'realizacja', access: [{ kind: 'unit', ref: 'realizacja', level: 'collab', withChildren: false, expires: null }, { kind: 'unit', ref: 'sprzedaz', level: 'read', withChildren: true, expires: null }], contract: 'UM-2024-012', children: ['wm'], next: 'Utrzymanie NextApp · przejście z 2.3 na 2.4' }),
    project('wm', 'Utrzymanie NextApp', 'utrzymanie', 'WM', { parent: 'wo', client: 'wodociagi', unit: 'realizacja', access: [], narrow: [{ kind: 'unit', ref: 'sprzedaz' }], contract: 'UM-2024-012', next: 'Przejście z 2.3 na 2.4 · do 31.12' }),
    project('sz', 'Szpital - NextApp', 'klient', 'SZ', { client: 'szpital', unit: 'realizacja', access: [{ kind: 'unit', ref: 'realizacja', level: 'collab', withChildren: false, expires: null }, { kind: 'unit', ref: 'sprzedaz', level: 'read', withChildren: true, expires: null }], contract: 'UM-2026-007', children: ['sw'], next: 'Utrzymanie NextApp · aktualizacja do 2.4.4' }),
    project('sw', 'Utrzymanie NextApp', 'utrzymanie', 'SW', { parent: 'sz', client: 'szpital', unit: 'realizacja', access: [], narrow: [{ kind: 'unit', ref: 'sprzedaz' }], contract: 'UM-2026-007', next: 'Aktualizacja do 2.4.4 · po 10.12' }),
    project('przetargi', 'Przetargi 2026', 'dokumenty', null, { pm: 'mk', unit: 'sprzedaz', access: [{ kind: 'unit', ref: 'sprzedaz', level: 'collab', withChildren: true, expires: null }, { kind: 'person', ref: 'mk', level: 'manage', withChildren: false, expires: null }], next: 'Przetarg Gdańsk · oferta do 18.12' }),
    project('ml-anomalie', 'Detekcja anomalii zasilania', 'ml', null, { pm: 'pz', unit: 'rozwoj', access: [{ kind: 'group', ref: 'zespol-ml', level: 'collab', withChildren: false, expires: null }, { kind: 'person', ref: 'ak', level: 'read', withChildren: false, expires: null }], next: 'Trening v3 · w toku' }),
    project('rd', 'Prognozy zużycia energii', 'rnd', 'RD', { pm: 'pz', unit: 'rozwoj', access: [{ kind: 'unit', ref: 'rozwoj', level: 'collab', withChildren: false, expires: null }], about: 'Badanie modeli prognozy zużycia energii w serwerowniach na podstawie danych pomiarowych DCIM', next: 'Porównanie modeli · 18.12' })
  ];
  // a subproject inherits from its parent (obecne Projekty: inheritModules, inheritTaskTypes, isPrivate)
  projects.forEach(function (p) { if (p.parent) p.inherit = { modules: false, types: true, priv: false }; });
  // full name of a subproject: "Energetyka - DCIM › Utrzymanie NextApp"
  projects.forEach(function (p) {
    var par = p.parent ? projects.filter(function (x) { return x.id === p.parent; })[0] : null;
    p.fullName = par ? par.name + ' › ' + p.name : p.name;
    if (!p.children) p.children = [];
  });
  var recentProjects = ['nextapp', 'ec', 'tentaflow', 'przetargi'];

  // =============================================================================
  // NextApp: support lines, releases, installations
  // =============================================================================
  var productModules = ['Uprawnienia i hasła', 'OMS / Widok szafy', 'Import OPC', 'Procedury zmiany', 'Integracja SDP', 'Dashboard EMI', 'API raportów'];
  var lines = [
    { id: '2.5', product: 'nextapp', state: 'stabilizacja', supportTo: '2031-12-31', supportNote: '5 lat od wydania linii (art. 13 ust. 8 CRA)', releases: ['2.5.0'], note: 'kandydat 2.5.0-rc.2, środowisko test-2.5.0-rc2, wydanie planowane 15.12' },
    { id: '2.4', product: 'nextapp', state: 'wspierana', supportTo: '2029-06-30', releases: ['2.4.3', '2.4.4'], note: '2.4.3 bieżące, 2.4.4 łatkowe planowane 10.12' },
    { id: '2.3', product: 'nextapp', state: 'koniec wsparcia', supportTo: '2026-12-31', releases: ['2.3.9', '2.3.10'], note: '2.3.10 bezpieczeństwa w toku; bezpłatne przejście na 2.4' },
    { id: '0.4', product: 'tentaflow', state: 'beta', supportTo: null, supportNote: 'do zadeklarowania dla pierwszej linii stabilnej', releases: ['0.4.0-beta.1', '0.4.0-beta.2'], note: 'kanał beta, instalacja self-hosted' }
  ];
  // product: 'nextapp' unless given
  var releases = [
    { v: '2.5.0', kind: 'release', line: '2.5', type: 'funkcjonalne', state: 'stabilizacja', planned: '2026-12-15', candidate: '2.5.0-rc.2', env: 'test-2.5.0-rc2', author: 'jw', lead: 'kd', approver: 'kd',
      gates: [
        { id: 'regresja', label: 'Testy regresji', state: 'w-toku', note: '' },
        { id: 'bezpieczenstwo', label: 'Bezpieczeństwo', state: 'czeka', note: '1 High bez decyzji (F-1042)' },
        { id: 'changelog', label: 'Changelog', state: 'szkic', note: 'szkic modelu do zatwierdzenia' },
        { id: 'dokumentacja', label: 'Dokumentacja', state: 'w-toku', note: '6 z 9 sekcji gotowych' },
        { id: 'zatwierdzenie', label: 'Zatwierdzenie RM', state: 'czeka', note: 'zatwierdza Karolina Dąbrowska; kandydata zbudował Jan Wójcik' }
      ] },
    { v: '2.4.4', kind: 'release', line: '2.4', type: 'łatkowe', state: 'planowane', planned: '2026-12-10', candidate: '2.4.4-rc.1', env: 'test-2.4.4', author: 'jw', lead: 'kd', approver: 'kd',
      gates: [
        { id: 'regresja', label: 'Testy regresji', state: 'czeka', note: 'start po scaleniu NA-231' },
        { id: 'bezpieczenstwo', label: 'Bezpieczeństwo', state: 'ok', note: 'brak High bez decyzji' },
        { id: 'changelog', label: 'Changelog', state: 'szkic', note: 'do zatwierdzenia przez KD' },
        { id: 'dokumentacja', label: 'Dokumentacja', state: 'ok', note: 'notatka wydania' },
        { id: 'zatwierdzenie', label: 'Zatwierdzenie RM', state: 'czeka', note: '' }
      ] },
    { v: '2.4.3', kind: 'release', line: '2.4', type: 'łatkowe', state: 'wydane', released: '2026-10-22' },
    { v: '2.3.10', kind: 'release', line: '2.3', type: 'bezpieczeństwa', state: 'w-toku', planned: '2026-12-11', note: 'poprawka SEC-2026-014 i backport NA-231 (import OPC) dla linii 2.3' },
    { v: '2.3.9', kind: 'release', line: '2.3', type: 'łatkowe', state: 'wydane', released: '2026-08-19' },
    { v: '0.4.0-beta.1', kind: 'release', product: 'tentaflow', line: '0.4', type: 'funkcjonalne', channel: 'beta', state: 'wydane', released: '2026-11-26' },
    { v: '0.4.0-beta.2', kind: 'release', product: 'tentaflow', line: '0.4', type: 'funkcjonalne', channel: 'beta', state: 'planowane', planned: '2026-12-17', candidate: '0.4.0-beta.2', author: 'jw', lead: 'kd', approver: 'kd',
      gates: [
        { id: 'regresja', label: 'Testy regresji', state: 'w-toku', note: 'runda 0.4.0-beta.2: 31 z 48 wykonanych (65%), CI GitHub Actions' },
        { id: 'bezpieczenstwo', label: 'Bezpieczeństwo', state: 'ok', note: 'brak High; 1 Medium z decyzją' },
        { id: 'changelog', label: 'Changelog', state: 'szkic', note: 'szkic z PR scalonych od beta.1' },
        { id: 'dokumentacja', label: 'Dokumentacja', state: 'w-toku', note: 'notatka wydania' },
        { id: 'zatwierdzenie', label: 'Zatwierdzenie RM', state: 'czeka', note: '' }
      ] }
  ];
  var installs = [
    { id: 'i-ec-prod', client: 'energetyka', product: 'nextapp', env: 'produkcja', version: '2.4.3', since: '2026-10-29' },
    { id: 'i-ec-test', client: 'energetyka', product: 'nextapp', env: 'test', version: '2.5.0-rc.2', since: '2026-11-30' },
    { id: 'i-wm-prod', client: 'wodociagi', product: 'nextapp', env: 'produkcja', version: '2.3.9', since: '2026-08-27' },
    { id: 'i-sw-prod', client: 'szpital', product: 'nextapp', env: 'produkcja', version: '2.4.3', since: '2026-11-05' }
  ];

  // =============================================================================
  // Procedures (library of the organisation) and their steps; step ids are the data-id of the BPMN drawings
  // =============================================================================
  // [id, label, board category, data-id of the step in procesy/<file>.svg (BPMN id)]
  // who takes a step: [function, rule]; a step without an entry goes to the module's developer (P13 shows the rule, PJ.stepRule reads it)
  var STEP_RULES = { 'do-weryfikacji': ['Koordynator zgłoszeń', 'rejestruje i potwierdza zgłoszenie'], rejestracja: ['Koordynator zgłoszeń', 'rejestruje zgłoszenie z kanału'], kwalifikacja: ['Koordynator zgłoszeń', 'kwalifikuje wg macierzy umowy'],
    triage: ['PM', 'PM projektu ocenia wagę i priorytet'], wymagania: ['PM', 'PM projektu spisuje wymagania'], 'projekt-ui': ['Designer', 'projektant interfejsu'], testy: ['Tester', 'tester projektu; agent testujący równolegle'],
    'code-review': ['Developer', 'inny developer niż autor zmiany'], gotowe: ['Release Manager', 'Release Manager zatwierdza do wydania'], wydanie: ['Release Manager', 'Release Manager zatwierdza do wydania'], akceptacja: ['PM', 'PM zbiera akceptację klienta'], zamkniecie: ['PM', 'PM zamyka zgłoszenie'] };
  function steps(list) { return list.map(function (s) { var r = STEP_RULES[s[0]] || ['Developer', 'developer modułu, najmniej obciążony']; return { id: s[0], label: s[1], cat: s[2], bpmn: s[3], fn: r[0], rule: r[1] }; }); }
  var procedures = [
    { id: 'rozwoj-funkcji', kind: 'proc', name: 'Rozwój funkcji', file: 'rozwoj-funkcji', for: 'funkcjonalność, techniczne', version: 'v3', inProgress: 14, mandatory: false,
      steps: steps([['do-zrobienia', 'Do zrobienia', 'todo', 'Start_Feature'], ['wymagania', 'Wymagania', 'todo', 'Task_Analysis'], ['projekt-ui', 'Projekt UI', 'doing', 'Task_UiDesign'], ['implementacja', 'Implementacja', 'doing', 'Task_Implement'], ['code-review', 'Code review', 'review', 'Task_CodeReview'], ['testy', 'Testy', 'review', 'Task_Test'], ['gotowe', 'Gotowe', 'done', 'Task_ReadyRelease']]) },
    { id: 'obsluga-bledu', kind: 'proc', name: 'Obsługa błędu', file: 'obsluga-bledu', for: 'błąd produktu', version: 'v4', inProgress: 9, mandatory: false,
      steps: steps([['do-weryfikacji', 'Do weryfikacji', 'todo', 'Task_Verify'], ['triage', 'Triage', 'todo', 'Task_Triage'], ['do-zrobienia', 'Do zrobienia', 'todo', 'Fix_Start'], ['poprawka', 'Poprawka', 'doing', 'Fix_Task'], ['code-review', 'Code review', 'review', 'Fix_Review'], ['testy', 'Testy', 'review', 'Fix_Retest'], ['backport', 'Backport', 'review', 'Fix_Backport'], ['wydanie', 'Wydanie', 'done', 'Recv_Release']]) },
    { id: 'zgloszenie-sla', kind: 'proc', name: 'Zgłoszenie klienta pod SLA', file: 'zgloszenie-klienta-sla', for: 'zgłoszenie klienta', version: 'v2', mandatory: false,
      steps: steps([['rejestracja', 'Rejestracja', 'todo', 'Task_Register'], ['kwalifikacja', 'Kwalifikacja', 'todo', 'Task_Qualify'], ['diagnoza', 'Diagnoza', 'doing', 'B_Diagnose'], ['obejscie', 'Obejście', 'doing', 'B_Deliver'], ['rozwiazanie', 'Rozwiązanie', 'doing', 'C_CallFix'], ['akceptacja', 'Akceptacja klienta', 'review', 'Catch_Acceptance'], ['zamkniecie', 'Zamknięcie', 'done', 'Task_Close']]) },
    { id: 'podatnosc', kind: 'proc', name: 'Podatność (PSIRT, CRA)', file: 'podatnosc-psirt-cra', for: 'podatność, sprawa PSIRT', version: 'v2', mandatory: true,
      steps: steps([['przyjecie', 'Przyjęcie', 'todo', 'Task_Ack'], ['ocena', 'Ocena', 'doing', 'Task_Decide'], ['wczesne-ostrzezenie', 'Wczesne ostrzeżenie 24 h', 'doing', 'W_EarlyWarning'], ['zgloszenie-72h', 'Zgłoszenie 72 h', 'doing', 'W_Notification'], ['naprawa', 'Naprawa i backport', 'doing', 'Call_FixPerLine'], ['powiadomienie', 'Powiadomienie klientów', 'review', 'Svc_NotifyCustomers'], ['raport-koncowy', 'Raport końcowy', 'done', 'F_FinalReport']]) },
    { id: 'incydent', kind: 'proc', name: 'Poważny incydent (CRA)', file: 'incydent-cra', for: 'incydent', version: 'v1', inProgress: 0, mandatory: true,
      steps: steps([['wykrycie', 'Wykrycie i ocena', 'todo', 'Task_Assess'], ['wczesne-ostrzezenie', 'Wczesne ostrzeżenie 24 h', 'doing', 'W_EarlyWarning'], ['zgloszenie-72h', 'Zgłoszenie 72 h', 'doing', 'W_Notification'], ['obsluga', 'Obsługa incydentu', 'doing', 'Task_Contain'], ['raport-koncowy', 'Raport końcowy', 'done', 'Cra_FinalReport']]) },
    { id: 'akceptacja-budzetu', kind: 'proc', name: 'Akceptacja budżetu', file: 'akceptacja-budzetu', for: 'oferta (Sprzedaż)', version: 'v1', mandatory: false, inProgress: 1,
      steps: steps([['kalkulacja', 'Kalkulacja oferty', 'todo', 'Task_Calculate'], ['wniosek', 'Wniosek o akceptację', 'todo', 'Task_Request'], ['akceptacja', 'Akceptacja budżetu', 'review', 'Task_Approve'], ['wysylka', 'Wysyłka do klienta', 'doing', 'Task_Send'], ['decyzja', 'Decyzja klienta', 'done', 'Task_Decision']]) },
    { id: 'wydanie', kind: 'proc', name: 'Wydanie', file: 'wydanie', for: 'wydanie', version: 'v2', mandatory: false,
      steps: steps([['kandydat', 'Kandydat', 'todo', 'Task_Candidate'], ['testy-regresji', 'Testy regresji', 'doing', 'Task_Regression'], ['bramka-bezpieczenstwa', 'Bramka bezpieczeństwa', 'review', 'Task_SecGate'], ['changelog', 'Changelog', 'review', 'Task_Changelog'], ['zatwierdzenie', 'Zatwierdzenie', 'review', 'Task_Approve'], ['publikacja', 'Publikacja', 'done', 'Svc_Publish']]) }
  ];

  // Deadlines of every procedure (procesy/README.md): legend entries and tooltips of the timers on the drawings.
  // ids = data-id of the events on the drawing, step = step of the procedure the event belongs to (drawing from data)
  var PROC_TERMS = {
    'rozwoj-funkcji': { note: 'Brak timerów w modelu: terminy zadań wynikają z planu sprintu i wersji docelowej.', items: [] },
    'obsluga-bledu': { note: 'OLA: terminy wewnętrzne od wejścia do naprawy, kalendarz zespołu pn-pt 8-16 ze świętami PL; timer rozbraja koniec naprawy.', items: [
      { ids: ['Ola_Critical'], step: 'poprawka', kind: 'timer', label: 'Krytyczny', value: '1 dzień rob.', tip: 'OLA błędu krytycznego: 1 dzień rob. (8 h pracy) od wejścia do naprawy, kalendarz zespołu, eskalacja do PM' },
      { ids: ['Ola_Major'], step: 'poprawka', kind: 'timer', label: 'Istotny', value: '5 dni rob.', tip: 'OLA błędu istotnego: 5 dni rob. od wejścia do naprawy, kalendarz zespołu, eskalacja do PM' },
      { ids: ['Ola_Minor'], step: 'poprawka', kind: 'timer', label: 'Mało istotny', value: '15 dni rob.', tip: 'OLA błędu mało istotnego: 15 dni rob. od wejścia do naprawy, kalendarz zespołu, eskalacja do PM' }
    ] },
    'zgloszenie-sla': { note: 'Cele SLA liczy usługa zegara w kalendarzu z umowy; na rysunku to wiadomości: ostrzeżenie przy 75% czasu i przekroczenie w terminie.', items: [
      { ids: ['Bnd_ReactWarn', 'Bnd_ReactBreach'], step: 'kwalifikacja', kind: 'sla', label: 'Reakcja', value: 'z umowy', tip: 'Termin reakcji z umowy, kalendarz umowy, eskalacja do koordynatora przy 75%; po terminie: PM, kierownik i kontakt eskalacyjny klienta (e-mail)' },
      { ids: ['BndB_WorkWarn', 'BndB_WorkBreach'], step: 'obejscie', kind: 'sla', label: 'Obejście', value: 'z umowy', tip: 'Termin obejścia z umowy, kalendarz umowy, ostrzeżenie koordynatora przy 75%; po terminie eskalacja do PM i kontaktu eskalacyjnego klienta' },
      { ids: ['BndB_ResWarn', 'BndB_ResBreach', 'BndC_ResWarn', 'BndC_ResBreach'], step: 'rozwiazanie', kind: 'sla', label: 'Rozwiązanie', value: 'z umowy', tip: 'Termin rozwiązania z umowy w dniach rob. kalendarza umowy, ostrzeżenie przy 75%; pilnowany w diagnozie i w poprawce' },
      { ids: ['BndB_Recalc', 'BndC_Recalc'], step: 'diagnoza', kind: 'sla', label: 'Termin przeliczony', value: 'po pauzie', tip: 'Usługa zegara przelicza terminy po pauzie „czeka na klienta” albo po zmianie priorytetu (wiadomość sla.deadline_recalculated)' },
      { ids: ['B_Remind', 'B_Close'], step: 'diagnoza', kind: 'timer', label: 'Brak odpowiedzi klienta', value: '3 / 8 dni rob.', tip: 'Po pytaniu do klienta: przypomnienie po 3 dniach rob., zamknięcie bez odpowiedzi po 8 dniach rob. (kalendarz zespołu)' },
      { ids: ['B_Silence'], step: 'obejscie', kind: 'timer', label: 'Akceptacja obejścia', value: '5 dni rob.', tip: 'Brak odpowiedzi na obejście przez 5 dni rob. oznacza akceptację milczącą' },
      { ids: ['Timer_Acceptance'], step: 'akceptacja', kind: 'timer', label: 'Odbiór milczący', value: '10 dni rob.', tip: 'Brak potwierdzenia odbioru przez 10 dni rob. oznacza odbiór milczący zgodnie z umową' }
    ] },
    podatnosc: { note: 'Terminy CRA (art. 14) w czasie ciągłym od powzięcia wiedzy; eskalacja do PSO i zarządu.', items: [
      { ids: ['Bnd_Ack'], step: 'przyjecie', kind: 'timer', label: 'Potwierdzenie przyjęcia', value: '2 dni rob.', tip: 'Praktyka CVD, nie przepis: potwierdzenie przyjęcia zgłaszającemu w 2 dni rob., potem przypomnienie PSO' },
      { ids: ['W_EarlyWarning_Warn', 'W_EarlyWarning_Breach'], step: 'wczesne-ostrzezenie', kind: 'timer', label: 'Wczesne ostrzeżenie', value: '18 h / 24 h', tip: 'CRA art. 14 ust. 2 lit. a: najpóźniej 24 h od powzięcia wiedzy, czas ciągły; ostrzeżenie po 18 h' },
      { ids: ['Win72_Warn', 'Win72_Breach'], step: 'zgloszenie-72h', kind: 'timer', label: 'Zgłoszenie podatności', value: '54 h / 72 h', tip: 'CRA art. 14 ust. 2 lit. b: 72 h od powzięcia wiedzy, czas ciągły; ostrzeżenie po 54 h' },
      { ids: ['F_FinalReport_Warn', 'F_FinalReport_Breach'], step: 'raport-koncowy', kind: 'timer', label: 'Raport końcowy', value: '10 / 14 dni', tip: 'CRA art. 14 ust. 2 lit. c: 14 dni od udostępnienia środka naprawczego lub zaradczego; ostrzeżenie po 10 dniach' }
    ] },
    incydent: { note: 'Terminy CRA (art. 14 ust. 4) w czasie ciągłym; miesiąc to w modelu 28 dni, bo silnik nie zna okresu P1M.', items: [
      { ids: ['W_EarlyWarning_Warn', 'W_EarlyWarning_Breach'], step: 'wczesne-ostrzezenie', kind: 'timer', label: 'Wczesne ostrzeżenie', value: '18 h / 24 h', tip: 'CRA art. 14 ust. 4 lit. a: najpóźniej 24 h od powzięcia wiedzy o poważnym incydencie; ostrzeżenie po 18 h' },
      { ids: ['Win72_Warn', 'Win72_Breach'], step: 'zgloszenie-72h', kind: 'timer', label: 'Zgłoszenie incydentu', value: '54 h / 72 h', tip: 'CRA art. 14 ust. 4 lit. b: 72 h od powzięcia wiedzy; ostrzeżenie po 54 h' },
      { ids: ['Cra_FinalReport_Warn', 'Cra_FinalReport_Breach'], step: 'raport-koncowy', kind: 'timer', label: 'Raport końcowy', value: '1 miesiąc (liczone ostrożnie jako 28 dni)', tip: 'CRA art. 14 ust. 4 lit. c: 1 miesiąc od zgłoszenia 72-godzinnego; silnik nie zna okresu P1M, więc model liczy ostrożnie 28 dni (najkrótszy miesiąc), ostrzeżenie po 21 dniach' }
    ] },
    'akceptacja-budzetu': { note: 'Terminy liczy kalendarz pracy organizacji (pn-pt 8-16, kalendarz PL); godziny 8-18 dotyczą tylko planu SLA Premium. Zatwierdzający wynika z łańcucha struktury organizacyjnej i progów roli; zatwierdzenie tylko w aplikacji, e-mail jedynie powiadamia.', items: [
      { ids: ['Timer_Remind'], step: 'akceptacja', kind: 'timer', label: 'Przypomnienie', value: '1 dzień rob.', tip: 'Bez decyzji przez 1 dzień rob. zatwierdzający dostaje przypomnienie w Skrzynce i e-mailem z odnośnikiem do aplikacji (bez linku z tokenem)' },
      { ids: ['Timer_Escalate'], step: 'akceptacja', kind: 'timer', label: 'Eskalacja', value: '3 dni rob.', tip: 'Po 3 dniach rob. bez decyzji sprawa przechodzi do zastępcy albo przełożonego zatwierdzającego ze struktury organizacyjnej; autor oferty nigdy nie zatwierdza własnej kalkulacji' }
    ] },
    wydanie: { note: 'Brak timerów: harmonogram wydań prowadzi Release Manager. Bramki: regresja, bezpieczeństwo, changelog, dokumentacja, zatwierdzenie przez inną osobę niż autor kandydata.', items: [] }
  };
  procedures.forEach(function (p) { p.terms = PROC_TERMS[p.id] || { note: '', items: [] }; });

  // =============================================================================
  // NextApp tasks (instances of procedures), merge requests
  // =============================================================================
  var TYPE_LABEL = { feature: 'Funkcjonalność', bug: 'Błąd', tech: 'Techniczne', security: 'Bezpieczeństwo', client: 'Zgłoszenie klienta', epic: 'Epik', task: 'Zadanie wdrożenia' };
  function task(key, type, title, who, proc, step, extra) {
    var t = { key: key, kind: 'task', project: 'nextapp', type: type, title: title, who: who, proc: proc, step: step, sprint: 'Sprint 49', created: '2026-11-20' };
    for (var k in extra) t[k] = extra[k];
    return t;
  }
  var tasks = [
    task('NA-231', 'bug', 'Import OPC zawiesza się przy arkuszu > 100 tys. wierszy', 'pz', 'obsluga-bledu', 'code-review', {
      sev: 'krytyczny', prio: 'P2', due: '2026-12-04', module: 'Import OPC', created: '2026-12-01',
      mr: 'mr-481', branch: 'NA-231-opc-import-batch', pipeline: 'ok', review: 'mn', stepNote: 'MR !481, pipeline zielony, review MN',
      lines: ['2.3', '2.4', '2.5'], backport: { '2.5': 'scalone', '2.4': 'review', '2.3': 'do-zrobienia' }, resolves: ['EC-118', 'WM-42'],
      fixIn: ['2.4.4', '2.5.0', '2.3.10'], points: 5,
      desc: 'Import arkusza z serwerowni B (124 300 wierszy) zatrzymuje się na 100 000. wierszu bez komunikatu. Pamięć procesu rośnie do limitu, a zadanie importu zostaje w stanie „w toku”. Poprawka dzieli import na paczki po 50 tys. wierszy i zapisuje postęp po każdej paczce.' }),
    task('NA-228', 'feature', 'Nakładka Góra szafy - kafelki mocy', 'mn', 'rozwoj-funkcji', 'testy', {
      due: '2026-12-04', module: 'OMS / Widok szafy', mr: 'mr-479', branch: 'NA-228-rack-power-tiles', pipeline: 'failed', verdicts: '2/3', stepNote: '2 z 3 werdyktów', points: 8, epic: 'NA-212', fixIn: ['2.5.0'] }),
    task('NA-226', 'feature', 'Nowy widok struktury przełożonych', 'tl', 'rozwoj-funkcji', 'projekt-ui', { due: '2026-12-09', module: 'Uprawnienia i hasła', points: 5, sprint: 'Sprint 50' }),
    task('NA-224', 'bug', 'Zegar SLA nie pauzuje w statusie Czeka na informacje', 'ag-dev', 'obsluga-bledu', 'code-review', {
      sev: 'istotny', prio: 'P3', due: '2026-12-08', module: 'Integracja SDP', mr: 'mr-482', branch: 'NA-224-sla-pause', pipeline: 'ok', review: 'mn', stepNote: 'MR !482', points: 2, fixIn: ['2.5.0'] }),
    task('NA-220', 'tech', 'Aktualizacja jQuery 3.7.0 → 3.7.1', 'mn', 'rozwoj-funkcji', 'do-zrobienia', { due: '2026-12-04', module: 'OMS / Widok szafy', closes: ['F-1039'], stepNote: 'zamyka F-1039', points: 1, fixIn: ['2.5.0', '2.4.4'] }),
    task('NA-219', 'security', 'Poprawka SEC-2026-014', 'ps', 'podatnosc', 'naprawa', {
      conf: true, prio: 'P1', due: '2026-12-11', module: 'API raportów', psirt: 'SEC-2026-014', branch: 'sec/NA-219-report-export-authz', mr: 'mr-477', pipeline: 'ok',
      lines: ['2.3', '2.4', '2.5'], backport: { '2.5': 'scalone', '2.4': 'testy', '2.3': 'w-toku' }, stepNote: 'backport per linia', fixIn: ['2.5.0', '2.4.4', '2.3.10'], points: 5 }),
    task('NA-215', 'bug', 'Literówka w oknie Procedury zmiany', null, 'obsluga-bledu', 'do-zrobienia', { sev: 'mało istotny', module: 'Procedury zmiany', points: 1, sprint: 'Backlog' }),
    task('NA-233', 'bug', 'Błąd 500 po dwukrotnym kliknięciu Zapisz w Ustawieniach systemowych', 'ag-explore', 'obsluga-bledu', 'do-weryfikacji', {
      sev: 'istotny', module: 'Uprawnienia i hasła', occurrences: 3, stepNote: '3 wystąpienia', created: '2026-12-03', sprint: 'Backlog' }),
    task('NA-235', 'feature', 'Eksport raportu SLA do PDF', null, 'rozwoj-funkcji', 'do-zrobienia', { module: 'API raportów', sprint: 'Backlog', commitment: 'c-pdf', stepNote: 'zobowiązanie wobec Energetyki do 31.03.2027', points: 8, epic: 'NA-213' }),
    // the rest of the board and the backlog
    task('NA-232', 'bug', 'Wykres EMI gubi ostatni punkt pomiaru', 'mn', 'obsluga-bledu', 'poprawka', { sev: 'istotny', module: 'Dashboard EMI', due: '2026-12-07', branch: 'NA-232-emi-last-point', points: 2 }),
    task('NA-229', 'feature', 'Filtr urządzeń po strefie zasilania', 'ps', 'rozwoj-funkcji', 'implementacja', { module: 'OMS / Widok szafy', due: '2026-12-04', branch: 'NA-229-power-zone-filter', points: 3, epic: 'NA-212' }),
    task('NA-230', 'tech', 'Testy e2e tablicy szaf na nowym runnerze', 'jw', 'rozwoj-funkcji', 'implementacja', { module: 'OMS / Widok szafy', due: '2026-12-04', points: 3 }),
    task('NA-222', 'bug', 'Sortowanie po dacie w Imporcie OPC ignoruje strefę czasową', 'pz', 'obsluga-bledu', 'testy', { sev: 'istotny', module: 'Import OPC', due: '2026-12-04', retest: true, points: 2, fixIn: ['2.4.4', '2.5.0'] }),
    task('NA-227', 'tech', 'Podpis cosign i provenance SLSA w pipeline wydania', 'jw', 'rozwoj-funkcji', 'code-review', { module: 'API raportów', due: '2026-12-04', mr: 'mr-478', pipeline: 'ok', review: 'kd', points: 3, epic: 'NA-211' }),
    task('NA-225', 'feature', 'Rola Audytor tylko do odczytu', 'mn', 'rozwoj-funkcji', 'gotowe', { module: 'Uprawnienia i hasła', points: 3 }),
    task('NA-218', 'feature', 'Dashboard EMI: kafelek PUE', 'ps', 'rozwoj-funkcji', 'gotowe', { module: 'Dashboard EMI', points: 3 }),
    task('NA-217', 'tech', 'Aktualizacja .NET 10.0.1', 'jw', 'rozwoj-funkcji', 'gotowe', { module: 'API raportów', points: 2 }),
    task('NA-216', 'bug', 'Procedury zmiany: brak walidacji daty końca', 'mn', 'obsluga-bledu', 'wydanie', { sev: 'istotny', module: 'Procedury zmiany', points: 1 }),
    task('NA-221', 'feature', 'Integracja SDP: mapowanie kategorii zgłoszeń', 'ps', 'rozwoj-funkcji', 'wymagania', { module: 'Integracja SDP', sprint: 'Sprint 50', points: 5 }),
    task('NA-234', 'feature', 'Automatyczne aktualizacje bezpieczeństwa domyślnie włączone', null, 'rozwoj-funkcji', 'do-zrobienia', { module: 'Uprawnienia i hasła', sprint: 'Sprint 50', cra: 'I(2)(c)', points: 8, epic: 'NA-211' }),
    task('NA-236', 'feature', 'Bezpieczne trwałe usunięcie danych użytkownika', null, 'rozwoj-funkcji', 'do-zrobienia', { module: 'Uprawnienia i hasła', sprint: 'Sprint 50', cra: 'I(2)(m)', points: 5, epic: 'NA-211' }),
    task('NA-214', 'feature', 'Integracja SDP v2', null, 'rozwoj-funkcji', 'do-zrobienia', { module: 'Integracja SDP', sprint: 'Backlog', points: 13 }),
    task('NA-210', 'epic', 'Wydajność importu OPC', 'pz', 'rozwoj-funkcji', 'implementacja', { module: 'Import OPC', sprint: 'Backlog' }),
    task('NA-211', 'epic', 'Zgodność CRA w 2.5', 'ak', 'rozwoj-funkcji', 'implementacja', { module: 'API raportów', sprint: 'Backlog' }),
    task('NA-212', 'epic', 'Kafelki mocy w widoku szafy', 'mn', 'rozwoj-funkcji', 'implementacja', { module: 'OMS / Widok szafy', sprint: 'Backlog' }),
    task('NA-213', 'epic', 'Raporty SLA dla klientów', 'ak', 'rozwoj-funkcji', 'wymagania', { module: 'API raportów', sprint: 'Backlog' })
  ];
  var mrs = [
    { id: 'mr-481', kind: 'mr', provider: 'gitlab', num: '!481', title: 'NA-231: import OPC w paczkach po 50 tys. (backport 2.4)', task: 'NA-231', author: 'pz', review: 'mn', reviewState: 'czeka', source: 'NA-231-opc-import-batch-2.4', target: 'release/2.4', pipeline: 'ok', checks: [['build', 'ok'], ['testy jednostkowe', 'ok'], ['SAST', 'ok'], ['sekrety', 'ok'], ['e2e-import', 'ok']], state: 'otwarte', commits: 4 },
    { id: 'mr-476', kind: 'mr', provider: 'gitlab', num: '!476', title: 'NA-231: import OPC w paczkach po 50 tys.', task: 'NA-231', author: 'pz', review: 'mn', reviewState: 'zatwierdzone', source: 'NA-231-opc-import-batch', target: 'main', pipeline: 'ok', checks: [['build', 'ok'], ['testy jednostkowe', 'ok'], ['SAST', 'ok']], state: 'scalone', commits: 6 },
    { id: 'mr-482', kind: 'mr', provider: 'gitlab', num: '!482', title: 'NA-224: pauza zegara SLA w statusie Czeka na informacje', task: 'NA-224', author: 'ag-dev', review: 'mn', reviewState: 'czeka', source: 'NA-224-sla-pause', target: 'main', pipeline: 'ok', checks: [['build', 'ok'], ['testy jednostkowe', 'ok'], ['SAST', 'ok']], state: 'otwarte', commits: 2 },
    { id: 'mr-479', kind: 'mr', provider: 'gitlab', num: '!479', title: 'NA-228: kafelki mocy na nakładce Góra szafy', task: 'NA-228', author: 'mn', review: 'pz', reviewState: 'zatwierdzone', source: 'NA-228-rack-power-tiles', target: 'main', pipeline: 'failed', checks: [['build', 'ok'], ['testy jednostkowe', 'ok'], ['e2e-tablica', 'failed']], state: 'otwarte', commits: 9 },
    { id: 'mr-478', kind: 'mr', provider: 'gitlab', num: '!478', title: 'NA-227: cosign i provenance w pipeline wydania', task: 'NA-227', author: 'jw', review: 'kd', reviewState: 'czeka', source: 'NA-227-cosign', target: 'main', pipeline: 'ok', checks: [['build', 'ok'], ['podpis', 'ok']], state: 'otwarte', commits: 3 },
    { id: 'mr-477', kind: 'mr', provider: 'gitlab', num: '!477', title: 'NA-219: autoryzacja eksportu raportów', task: 'NA-219', author: 'ps', review: 'jm', reviewState: 'zatwierdzone', source: 'sec/NA-219-report-export-authz', target: 'main', pipeline: 'ok', checks: [['build', 'ok'], ['testy uprawnień', 'ok']], state: 'scalone', conf: true, commits: 3 },
    { id: 'pr-88', kind: 'mr', provider: 'github', num: 'PR #88', title: 'TF-142: węzeł przepływu z limitem tokenów', task: 'TF-142', project: 'tentaflow', author: 'mn', review: 'ps', reviewState: 'czeka', source: 'TF-142-token-limit', target: 'main', pipeline: 'ok', checks: [['build (cargo)', 'ok'], ['clippy', 'ok'], ['testy e2e (Playwright)', 'ok'], ['SAST (opengrep)', 'ok'], ['sekrety (gitleaks)', 'ok']], state: 'otwarte', commits: 5 }
  ];

  // TentaFlow (GitHub tentaflow/tentaflow, Kanban, line 0.4): its own board; the tasks come from GitHub issues and PRs
  function tfTask(key, type, title, who, proc, step, extra) {
    var t = task(key, type, title, who, proc, step, extra);
    t.project = 'tentaflow'; t.sprint = null;
    return t;
  }
  var tfTasks = [
    tfTask('TF-142', 'feature', 'Węzeł przepływu z limitem tokenów', 'mn', 'rozwoj-funkcji', 'code-review', { module: 'Flow Builder', mr: 'pr-88', branch: 'TF-142-token-limit', pipeline: 'ok', review: 'ps', stepNote: 'PR #88, checki zielone, review PS', fixIn: ['0.4.0-beta.2'], due: '2026-12-11', issue: '#141', created: '2026-11-24' }),
    tfTask('TF-145', 'tech', 'Przypięcie syft 1.57.2 w Generatorze SBOM', 'jw', 'rozwoj-funkcji', 'code-review', { module: 'Serwisy', mr: 'pr-90', branch: 'TF-145-syft-pin', pipeline: 'run', review: 'jm', stepNote: 'PR #90, CI w toku', fixIn: ['0.4.0-beta.2'], due: '2026-12-09', issue: '#144', created: '2026-12-02' }),
    tfTask('TF-147', 'bug', 'Ponowne parowanie węzła po zmianie klucza', 'pz', 'obsluga-bledu', 'testy', { sev: 'istotny', module: 'Mesh', mr: 'pr-91', branch: 'TF-147-repair-pairing', pipeline: 'ok', review: 'mn', stepNote: 'PR #91 zatwierdzony, testy e2e', fixIn: ['0.4.0-beta.2'], due: '2026-12-10', issue: '#146', created: '2026-11-30' }),
    tfTask('TF-148', 'bug', 'Strumień odpowiedzi urywa się po zmianie modelu w trakcie rozmowy', null, 'obsluga-bledu', 'triage', { sev: 'istotny', module: 'Gateway', stepNote: 'zgłoszone z beta.1', issue: '#147', created: '2026-12-02' }),
    tfTask('TF-137', 'tech', 'Przypięcie opengrep 2.1.0 i cosign 3.1.6 w CI', 'jw', 'rozwoj-funkcji', 'implementacja', { module: 'CI', stepNote: 'workflow GitHub Actions; zamyka F-2014 (rustls-webpki)', fixIn: ['0.4.0-beta.2'], due: '2026-12-15', issue: '#134', created: '2026-11-26' }),
    tfTask('TF-135', 'feature', 'Agent: limit kroków narzędzi w ustawieniach projektu', null, 'rozwoj-funkcji', 'do-zrobienia', { module: 'Agenci', issue: '#130', created: '2026-11-17' }),
    tfTask('TF-140', 'feature', 'Limit równoległych przebiegów przepływu', 'pz', 'rozwoj-funkcji', 'gotowe', { module: 'Flow Builder', stepNote: 'scalone (#87)', fixIn: ['0.4.0-beta.2'], issue: '#138', created: '2026-11-20' }),
    tfTask('TF-139', 'feature', 'Edycja slim bez lokalnych silników', 'jw', 'rozwoj-funkcji', 'gotowe', { module: 'Instalator', mr: 'pr-86', stepNote: 'PR #86 scalony', fixIn: ['0.4.0-beta.2'], issue: '#135', created: '2026-11-12' })
  ];
  // Wdrożenie DCIM (WD): tasks of the deployment schedule (P07 Gantt and P05 of the subproject read the same list)
  // [id, stream, title, start, end (baseline Plan v1), {done, p (progress), who, deps, ms, cur: [start, end] after the re-plan of the delay of M2}]
  // cur is what P07 computes for the scene "wdrozenie"; the tasks of P05/P06 carry it as start/due and the baseline as baseStart/baseDue
  var deploymentTasks = [
    ['I1', 'Infrastruktura', 'Serwery i sieć', '2026-10-12', '2026-10-30', { done: true, p: 1, who: 'jw' }],
    ['I2', 'Infrastruktura', 'Środowisko testowe', '2026-11-02', '2026-11-17', { done: true, p: 1, who: 'jw', deps: ['I1'] }],
    ['I3', 'Infrastruktura', 'Środowisko produkcyjne', '2026-11-23', '2026-12-11', { p: 0.6, who: 'jw', deps: ['I2'] }],
    ['M1', 'Migracja danych', 'Analiza źródeł danych', '2026-11-02', '2026-11-20', { done: true, p: 1, who: 'pz' }],
    ['M2', 'Migracja danych', 'Migracja próbna', '2026-11-23', '2026-12-04', { p: 0.7, who: 'pz', deps: ['M1'], cur: ['2026-11-23', '2026-12-09'] }],
    ['M3', 'Migracja danych', 'Weryfikacja danych z klientem', '2026-12-07', '2026-12-15', { who: 'ak', deps: ['M2'], cur: ['2026-12-10', '2026-12-18'] }],
    ['N1', 'Integracje', 'Integracja SDP', '2026-11-16', '2026-12-04', { p: 0.85, who: 'ps' }],
    ['N2', 'Integracje', 'Integracja EMI (Modbus, BACnet)', '2026-11-23', '2026-12-11', { p: 0.5, who: 'mn' }],
    ['S1', 'Szkolenia', 'Materiały szkoleniowe', '2026-11-23', '2026-12-04', { p: 0.9, who: 'tl' }],
    ['S2', 'Szkolenia', 'Szkolenia administratorów', '2026-12-08', '2026-12-09', { who: 'tl', deps: ['S1'], ms: 'ms-train' }],
    ['S3', 'Szkolenia', 'Szkolenia operatorów', '2026-12-21', '2026-12-22', { who: 'tl', deps: ['S2'] }],
    ['O1', 'Odbiory', 'Instalacja NextApp 2.5.0 na teście', '2026-12-16', '2026-12-17', { who: 'jw', deps: ['EXT'] }],
    ['O2', 'Odbiory', 'Testy akceptacyjne (UAT)', '2026-12-18', '2026-12-30', { who: 'ak', deps: ['M3', 'O1', 'N1', 'N2'], cur: ['2026-12-21', '2026-12-31'] }],
    ['M4', 'Migracja danych', 'Migracja docelowa', '2027-01-05', '2027-01-11', { who: 'pz', deps: ['O2', 'I3'] }]
  ];
  var wdTasks = deploymentTasks.map(function (d, i) {
    var o = d[5], step = o.done ? 'gotowe' : o.p ? 'implementacja' : 'do-zrobienia';
    return { key: 'WD-' + (11 + i), kind: 'task', project: 'wd', type: 'task', title: d[2], who: o.who || null, proc: 'rozwoj-funkcji', step: step, sprint: null,
      module: d[1], due: o.cur ? o.cur[1] : d[4], start: o.cur ? o.cur[0] : d[3], baseStart: d[3], baseDue: d[4], progress: o.p || 0, gantt: d[0], created: '2026-10-05' };
  });

  // =============================================================================
  // Client tickets (state at 10:30). Clocks per target: reaction, workaround, resolve.
  // =============================================================================
  // Targets of the SLA plans in working minutes of the plan's calendar (założenia 7.1; SPEC 5). P4 resolves in the next release.
  var TARGETS = {
    premium: { cal: 'pl-8-18', P1: { reaction: [30, '24/7'], workaround: [240, '24/7'], resolve: [1200] }, P2: { reaction: [120], workaround: [600], resolve: [3000] },
      P3: { reaction: [480], resolve: [12000] }, P4: { reaction: [1200], resolve: 'release' } },
    standard: { cal: 'pl-8-16', P1: { reaction: [120], workaround: [480], resolve: [2400] }, P2: { reaction: [240], workaround: [1440], resolve: [4800] },
      P3: { reaction: [480], resolve: [14400] }, P4: { reaction: [1440], resolve: 'release' } }
  };
  var CLOCK_LABEL = { reaction: 'Reakcja', workaround: 'Obejście', resolve: 'Rozwiązanie' };
  var PROJECT_OF_CLIENT = { energetyka: 'ec', wodociagi: 'wm', szpital: 'sw' };
  // o: {reported, met: {reaction: [at, by], workaround: [at, by]}, paused: {since, reason, side}, release (P4 or the fixing release)}
  // Every deadline comes from the plan and the calendar; `used` from the time worked against the target; the risk from the clocks.
  function ticket(key, client, p, title, o) {
    var t = { key: key, kind: 'ticket', client: client, company: 'company:' + client, project: PROJECT_OF_CLIENT[client], p: p, title: title, proc: 'zgloszenie-sla' };
    for (var k in o) if (k !== 'met' && k !== 'paused') t[k] = o[k];
    var c = contracts.filter(function (x) { return x.client === client; })[0], plan = TARGETS[c.plan], row = plan[p], start = toMin(o.reported), now = toMin(NOW);
    t.contract = c.id;
    t.clocks = {};
    ['reaction', 'workaround', 'resolve'].forEach(function (id) {
      var def = row[id], out = { label: CLOCK_LABEL[id] };
      if (!def) { out.na = true; t.clocks[id] = out; return; }
      if (def === 'release') {
        var rel = releaseByVersion(o.release);
        out.cal = plan.cal; out.due = rel.planned + 'T' + pad(CALENDARS[plan.cal].to / 60) + ':00'; out.note = 'następne wydanie (' + rel.v + ')';
      } else {
        out.cal = def[1] || plan.cal; out.target = def[0]; out.due = isoOf(addWork(start, def[0], out.cal));
      }
      var met = o.met && o.met[id];
      if (met) { out.met = { at: met[0], by: met[1] }; out.metIn = fmtDur(workMinutes(start, toMin(met[0]), out.cal), out.cal); }
      else if (id === 'resolve' && o.paused) {
        var usedMin = workMinutes(start, toMin(o.paused.since), out.cal), total = out.target || workMinutes(start, toMin(out.due), out.cal);
        out.used = usedMin / total;
        out.paused = { since: o.paused.since, reason: o.paused.reason, side: o.paused.side, left: total - usedMin, resumeDue: isoOf(addWork(now, total - usedMin, out.cal)) };
        out.dueHeld = out.due; out.due = null;
      } else out.start = o.reported;
      // a fix planned after the deadline: the ticket is at risk although time is left (SPEC 5, rule of "zagrożone")
      if (id === 'resolve' && o.fixRelease && !met) {
        var fr = releaseByVersion(o.fixRelease);
        out.fix = { release: fr.v, date: fr.planned };
        if (out.due && fr.planned > out.due.slice(0, 10)) out.late = { release: fr.v, date: fr.planned };
      }
      t.clocks[id] = out;
    });
    var st = ['reaction', 'workaround', 'resolve'].map(function (id) { return clock(t.clocks[id]).status; });
    t.risk = st.indexOf('pause') >= 0 ? 'pauza' : st.indexOf('bad') >= 0 ? 'przekroczone' : st.indexOf('warn') >= 0 ? 'zagrozone' : 'ok';
    return t;
  }
  function releaseByVersion(v) { return releases.filter(function (r) { return r.v === v; })[0]; }
  var tickets = [
    ticket('EC-121', 'energetyka', 'P1', 'Brak odczytów EMI z serwerowni B', { channel: 'monitoring', reported: '2026-12-03T09:58', step: 'diagnoza', who: 'pz', coordinator: 'rk',
      met: { reaction: ['2026-12-03T10:11', 'rk'] } }),
    ticket('EC-118', 'energetyka', 'P2', 'Import danych z OPC nie kończy się przy dużych arkuszach', { channel: 'email', reported: '2026-12-01T08:50', step: 'rozwiazanie', who: 'pz', coordinator: 'rk', resolvedBy: 'NA-231', fixRelease: '2.4.4',
      workaroundText: 'import w paczkach po 50 tys.', recommendation: 'Poprawka w 2.4.4 (10.12) jest po terminie 08.12 - rozważ wydanie poprawki dla Energetyki',
      met: { reaction: ['2026-12-01T09:04', 'rk'], workaround: ['2026-12-01T15:20', 'pz'] } }),
    ticket('EC-119', 'energetyka', 'P3', 'Raport zmian w szafach pomija przeniesienia', { channel: 'email', reported: '2026-11-26T11:20', step: 'diagnoza', who: 'ps', coordinator: 'rk',
      met: { reaction: ['2026-11-26T13:05', 'rk'] }, paused: { since: '2026-12-02T14:00', reason: 'czeka na klienta: logi z serwera aplikacji', side: 'klient' } }),
    ticket('WM-40', 'wodociagi', 'P2', 'Raport EMI pokazuje złe jednostki', { channel: 'telefon', reported: '2026-11-18T15:30', step: 'rozwiazanie', who: 'mn', coordinator: 'rk',
      met: { reaction: ['2026-11-18T15:52', 'rk'], workaround: ['2026-11-20T10:15', 'mn'] } }),
    ticket('WM-42', 'wodociagi', 'P2', 'Import OPC przerywa się bez komunikatu', { channel: 'email', reported: '2026-12-01T13:10', step: 'rozwiazanie', who: 'pz', coordinator: 'rk', resolvedBy: 'NA-231', fixRelease: '2.3.10',
      met: { reaction: ['2026-12-01T13:52', 'rk'], workaround: ['2026-12-02T09:30', 'pz'] } }),
    ticket('SW-17', 'szpital', 'P3', 'Brak polskich znaków w eksporcie CSV', { channel: 'email', reported: '2026-11-30T13:10', step: 'diagnoza', who: 'ps', coordinator: 'rk',
      met: { reaction: ['2026-11-30T14:02', 'rk'] } }),
    // the other open tickets that make the totals of the SLA dashboard (all within their targets)
    ticket('EC-120', 'energetyka', 'P3', 'Opóźnione odświeżanie widoku szafy po imporcie', { channel: 'telefon', reported: '2026-12-02T09:40', step: 'diagnoza', who: 'mn', coordinator: 'rk',
      met: { reaction: ['2026-12-02T11:15', 'rk'] } }),
    ticket('EC-117', 'energetyka', 'P4', 'Eksport listy urządzeń do XLSX', { channel: 'email', reported: '2026-11-25T14:20', step: 'rozwiazanie', who: null, coordinator: 'rk', release: '2.5.0',
      met: { reaction: ['2026-11-26T08:30', 'rk'] } }),
    ticket('EC-116', 'energetyka', 'P3', 'Niepoprawna suma mocy w raporcie dziennym', { channel: 'email', reported: '2026-11-24T10:05', step: 'akceptacja', who: 'mn', coordinator: 'rk',
      met: { reaction: ['2026-11-24T10:40', 'rk'] } }),
    ticket('WM-41', 'wodociagi', 'P3', 'Brak powiadomień e-mail o przekroczeniu progu temperatury', { channel: 'monitoring', reported: '2026-11-27T08:20', step: 'diagnoza', who: 'ps', coordinator: 'rk',
      met: { reaction: ['2026-11-27T09:10', 'rk'] } }),
    ticket('WM-43', 'wodociagi', 'P3', 'Pytanie o konfigurację kopii zapasowej bazy', { channel: 'email', isNew: true, reported: '2026-12-03T08:41', step: 'kwalifikacja', who: null, coordinator: 'rk', pNote: 'wstępnie' }),
    ticket('SW-16', 'szpital', 'P4', 'Słownik lokalizacji: literówki w nazwach pięter', { channel: 'email', reported: '2026-11-19T12:00', step: 'rozwiazanie', who: null, coordinator: 'rk', release: '2.4.4',
      met: { reaction: ['2026-11-20T09:00', 'rk'] } }),
    ticket('SW-18', 'szpital', 'P3', 'Wolne ładowanie mapy serwerowni na tabletach', { channel: 'telefon', isNew: true, reported: '2026-12-03T10:12', step: 'kwalifikacja', who: null, coordinator: 'rk', pNote: 'wstępnie' })
  ];
  // who reported each ticket (a person of Kontakty); channel monitoring has no person
  var REPORTER = { 'EC-118': 'grabowski', 'EC-119': 'grabowski', 'EC-120': 'grabowski', 'EC-116': 'grabowski', 'EC-117': 'pawlak',
    'WM-40': 'malinowski', 'WM-42': 'malinowski', 'WM-43': 'it-wodociagi', 'SW-16': 'sikora', 'SW-17': 'sikora', 'SW-18': 'sikora' };
  tickets.forEach(function (t) { t.reporter = REPORTER[t.key] ? 'person:' + REPORTER[t.key] : null; });
  // the clock that decides now: the nearest unmet target (a new ticket counts its reaction, not the resolution)
  tickets.forEach(function (t) {
    var open = ['reaction', 'workaround', 'resolve'].filter(function (id) { var c = t.clocks[id]; return !c.na && !c.met; });
    t.nextClock = open[0] || 'resolve';
  });
  // tickets closed this week (they live in the SLA report and in the dashboard filter "Zamknięte"), delivered solutions,
  // the priority matrix (impact x urgency) of the service part of the contracts and the incoming e-mail of P15 "nowe"
  var closedTickets = [
    { key: 'EC-114', client: 'energetyka', p: 'P2', title: 'Brak synchronizacji czasu z serwerem NTP po restarcie', at: '2026-12-01T12:40', reason: 'Rozwiązane', acc: 'potwierdzony: Tomasz Grabowski, e-mail 01.12 12:31', result: 'w terminie: rozwiązanie w 3 dni rob. z 5' },
    { key: 'WM-39', client: 'wodociagi', p: 'P3', title: 'Raport miesięczny bez logo klienta', at: '2026-11-30T16:00', reason: 'Rozwiązane', acc: 'milczący: 10 dni rob. bez odpowiedzi od dostarczenia 16.11', result: 'w terminie: rozwiązanie w 6 dni rob. z 30' }
  ];
  var DELIVERED = { 'EC-116': { at: '2026-11-26T14:00', by: 'mn', what: 'Poprawka konfiguracji raportu dziennego: moc szafy liczona raz dla zasilania A i B; przeliczone raporty od 01.11.' } };
  var IMPACT = [['wysoki', 'cała usługa albo wiele obiektów'], ['średni', 'jedna funkcja, strefa albo obiekt'], ['niski', 'pojedynczy użytkownik, jest obejście']];
  var URGENCY = [['wysoka', 'skutek teraz, praca zastępcza'], ['średnia', 'w ciągu dnia roboczego'], ['niska', 'może poczekać']];
  var MATRIX = [['P1', 'P2', 'P3'], ['P2', 'P3', 'P4'], ['P3', 'P4', 'P4']];
  var intakeMail = { from: 'grabowski', to: 'serwis@solutio.pl', at: '2026-12-03T10:22', subject: 'Opóźnione alarmy temperatury w serwerowni A', company: 'energetyka',
    body: 'Dzień dobry,\n\nod rana alarmy przekroczenia temperatury z czujników w serwerowni A docierają do NextApp z opóźnieniem 15-20 minut. Dziś o 9:40 temperatura w rzędzie A3 przekroczyła próg 27°C, a alarm pojawił się dopiero o 9:58. Serwerownia B działa normalnie.\n\nTo produkcja (NextApp 2.4.3). Operatorzy dyżuru nie mają teraz wiarygodnych alarmów dla strefy A, więc sprawdzamy temperaturę ręcznie co 15 minut.\n\nW załączeniu zrzut z listy alarmów i eksport zdarzeń z dzisiejszego ranka.\n\nPozdrawiam,\nTomasz Grabowski\nKierownik utrzymania IT, Energetyka Centrum S.A.\ntel. +48 22 510 44 10',
    marks: [['w serwerowni A', 'Wpływ: jedna strefa (serwerownia A); serwerownia B działa'], ['z opóźnieniem 15-20 minut', 'Opis: opóźnienie alarmów'], ['produkcja (NextApp 2.4.3)', 'Instalacja: produkcja 2.4.3'], ['Operatorzy dyżuru nie mają teraz wiarygodnych alarmów dla strefy A', 'Pilność: skutek teraz, ręczne obchody co 15 minut']],
    attachments: [['zrzut-alarmy-strefa-A.png', 352000], ['zdarzenia-2026-12-03-rano.csv', 48000]] };
  tickets.forEach(function (t) { if (DELIVERED[t.key]) t.delivered = DELIVERED[t.key]; });
  var priorityMatrix = { impact: IMPACT, urgency: URGENCY, p: MATRIX };
  contracts.forEach(function (c) { c.service.matrix = priorityMatrix; });

  // the November report of Energetyka (closed tickets live only in the report)
  var slaReport = {
    client: 'energetyka', month: 'listopad 2026', tickets: 23, byP: { P1: 2, P2: 7, P3: 11, P4: 3 }, p1p2: 9, p1p2Ok: 8, pct: '88,9%', target: '95%', credit: '5%',
    breaches: [{ key: 'EC-104', text: 'rozwiązanie +6 h; pauza „okno serwisowe” odrzucona, bo opóźnienie było po naszej stronie' }]
  };

  // =============================================================================
  // Security: findings, PSIRT, SBOM
  // =============================================================================
  var findings = [
    { key: 'SEC-2026-014', kind: 'finding', title: 'Obejście autoryzacji w API eksportu raportów', cve: 'CVE-2026-50114', cveNote: 'zarezerwowany', source: 'zgłoszenie SOC Energetyka', sev: 'High', cvss: 8.1, exploited: true, state: 'sprawa PSIRT, poufna', conf: true, component: 'NextApp API raportów', lines: ['2.3', '2.4', '2.5'], psirt: 'SEC-2026-014', due: '2026-12-11' },
    { key: 'F-1042', kind: 'finding', title: 'Odczyt poza buforem w libxml2 2.12.6 (obraz bazowy)', source: 'trivy (obraz kontenera)', sev: 'High', cvss: 7.5, epss: '0,4%', kev: false, component: 'libxml2 2.12.6', lines: ['2.4', '2.5'],
      state: 'propozycja VEX agenta: not_affected - vulnerable_code_not_in_execute_path, czeka na decyzję JM', vex: { status: 'not_affected', justification: 'vulnerable_code_not_in_execute_path', by: 'ag-sec', decision: null, decider: 'jm' }, due: '2026-12-17', blocksGate: '2.5.0' },
    { key: 'F-1039', kind: 'finding', title: 'XSS w jQuery 3.7.0', source: 'osv-scanner', sev: 'Medium', cvss: 6.1, component: 'jquery 3.7.0', lines: ['2.4', '2.5'], state: 'affected, poprawka NA-220', vex: { status: 'affected' }, fix: 'NA-220', due: '2026-12-31' },
    { key: 'F-1036', kind: 'finding', title: 'Newtonsoft.Json 12.0.3 - głębokie zagnieżdżenie', source: 'osv-scanner', sev: 'Medium', cvss: 5.9, component: 'Newtonsoft.Json 12.0.3', lines: ['2.3', '2.4', '2.5'],
      state: 'propozycja VEX not_affected - inline_mitigations_already_exist (limit MaxDepth)', vex: { status: 'not_affected', justification: 'inline_mitigations_already_exist', by: 'ag-sec', decision: null, decider: 'jm' }, due: '2027-01-15' },
    { key: 'F-1044', kind: 'finding', title: 'Token testowy w appsettings.Development.json', source: 'gitleaks (CI, wynik wysłany do TentaFlow)', sev: 'Medium', cvss: 5.3, component: 'repozytorium nextapp', lines: ['2.5'], state: 'token unieważniony, czeka na usunięcie z historii', due: '2026-12-10' },
    { key: 'F-1040', kind: 'finding', title: 'Brak nagłówka Permissions-Policy', source: 'ZAP (DAST)', sev: 'Medium', cvss: 4.3, component: 'serwer aplikacji', lines: ['2.4', '2.5'], state: 'do zrobienia', due: '2027-01-15' },
    { key: 'F-1031', kind: 'finding', title: 'Ujawnienie wersji serwera w nagłówku', source: 'ZAP (DAST)', sev: 'Low', cvss: 3.1, component: 'serwer aplikacji', lines: ['2.3', '2.4', '2.5'], state: 'wyjątek do 29.01.2027', exception: { until: '2027-01-29', approver: 'mk', requester: 'jw' } }
  ];
  // TentaFlow: findings of the same own scanners (no High open, so P02 "TentaFlow: brak otwartych znalezisk High" holds)
  // closed findings stay as evidence (CRA): they are listed in P10 and can be reopened; they never count as open
  // findings entered by hand in this session (P10 "Dodaj znalezisko ręcznie"); looked up like the others
  var addedFindings = [];
  var closedFindings = [
    { key: 'F-1028', kind: 'finding', project: 'nextapp', title: 'Path traversal w bibliotece rozpakowującej ZIP (import załączników)', source: 'osv-scanner', sev: 'Medium', cvss: 6.5, component: 'SharpZipLib 1.3.3', lines: ['2.4', '2.5'],
      state: 'zamknięte: naprawione w 2.4.3', fix: 'NA-198', closed: { reason: 'Naprawione (poprawka w wydaniu)', note: 'SharpZipLib 1.4.2 w 2.4.3 (22.10) i w gałęzi 2.5; skan osv-scanner bez znaleziska.', at: '2026-10-22T14:05', by: 'jm' } }
  ];
  var tfFindings = [
    { key: 'F-2014', kind: 'finding', project: 'tentaflow', title: 'Zależność rustls-webpki: DoS przy parsowaniu dużej listy CRL', source: 'osv-scanner (Cargo.lock)', sev: 'Medium', cvss: 5.3, component: 'rustls-webpki 0.102.8', lines: ['0.4'],
      state: 'affected, aktualizacja w TF-137', vex: { status: 'affected' }, fix: 'TF-137', due: '2026-12-17' },
    { key: 'F-2015', kind: 'finding', project: 'tentaflow', title: 'Blok unsafe bez komentarza SAFETY w buforze ramek QUIC', source: 'opengrep (reguły organizacji)', sev: 'Low', cvss: 2.0, component: 'tentaflow-transport', lines: ['0.4'],
      state: 'do zrobienia', due: '2027-01-29' },
    { key: 'F-2016', kind: 'finding', project: 'tentaflow', title: 'Klucz API w fixtures testów e2e', source: 'gitleaks (push do main)', sev: 'Low', cvss: 0, component: 'tests/e2e/fixtures', lines: ['0.4'],
      state: 'fałszywy alarm: klucz testowy bez uprawnień, wyjątek z uzasadnieniem', exception: { until: '2027-06-30', approver: 'jm', requester: 'jw' } }
  ];
  findings.forEach(function (f) { f.project = 'nextapp'; });
  // closed severe incident (procedure Poważny incydent: 0 in progress); the axis and the marks are the timeline of P12
  var incidents = [
    { key: 'INC-2026-003', kind: 'incident', title: 'Nieautoryzowany dostęp do serwera budowania', proc: 'incydent', step: 'raport-koncowy', allDone: true, conf: true, lead: 'jm',
      products: ['nextapp'], state: 'zamknięty', detected: '2026-10-14T07:55', closed: '2026-11-20T15:00', advisory: 'SOLUTIO-SN-2026-003',
      awareness: { at: '2026-10-14T16:20', by: 'jm', recorded: '2026-10-14T16:35' },
      clocks: {
        early: { label: 'Wczesne ostrzeżenie 24 h', due: '2026-10-15T16:20', cal: '24/7', met: { at: '2026-10-15T09:05', by: 'jm' }, receipt: 'SRP-26-PL-00402' },
        report: { label: 'Zgłoszenie 72 h', due: '2026-10-17T16:20', cal: '24/7', met: { at: '2026-10-16T14:30', by: 'jm' }, receipt: 'SRP-26-PL-00418' },
        final: { label: 'Raport końcowy', due: '2026-11-16T14:30', cal: '24/7', met: { at: '2026-11-12T11:00', by: 'jm' }, receipt: 'SRP-26-PL-00511' }
      },
      axis: { from: '2026-10-14T06:00', brk: '2026-10-17T22:00', to: '2026-11-21T00:00' },
      marks: [
        { at: '2026-10-14T07:55', label: 'Wykrycie 07:55', tone: 'start', row: 0, tip: 'Alert monitoringu: logowanie na ci-runner-02 z nieznanego adresu' },
        { at: '2026-10-14T16:20', label: 'Powzięcie wiedzy 16:20', tone: 'start', row: 1, tip: 'Powzięcie wiedzy 14.10 16:20, zapisała Joanna Mazur' },
        { at: '2026-10-14T18:40', label: 'Ograniczenie: runner odłączony', tone: 'fix', row: 2, tip: 'Runner odłączony, tokeny rejestracji i wdrożeń unieważnione' },
        { at: '2026-10-15T12:10', label: 'Użytkownicy powiadomieni', tone: 'ok', row: 0, tip: 'E-mail do kontaktów bezpieczeństwa 3 klientów (art. 14 ust. 8)' },
        { at: '2026-11-20T15:00', label: 'Zamknięcie 20.11', tone: 'ok', row: 2, tip: 'Lekcje zatwierdzone, sprawa zamknięta', end: true }
      ] }
  ];
  var psirt = [
    { key: 'SEC-2026-014', kind: 'psirt', title: 'Obejście autoryzacji w API eksportu raportów', conf: true, lead: 'jm', proc: 'podatnosc', step: 'zgloszenie-72h', exploited: true, cve: 'CVE-2026-50114', sev: 'High', cvss: 8.1,
      products: ['nextapp'], coordinator: 'CSIRT NASK (CERT Polska)', awareness: '2026-12-02T09:40',
      clocks: {
        early: { label: 'Wczesne ostrzeżenie 24 h', due: '2026-12-03T09:40', cal: '24/7', met: { at: '2026-12-02T16:05', by: 'jm' }, receipt: 'SRP-26-PL-00871', via: 'platforma ENISA' },
        report: { label: 'Zgłoszenie 72 h', due: '2026-12-05T09:40', cal: '24/7', start: '2026-12-02T09:40' },
        final: { label: 'Raport końcowy 14 dni', due: '2026-12-16T18:30', cal: '24/7', start: '2026-12-02T18:30', from: 'środek zaradczy (reguła WAF) udostępniony 02.12 18:30' }
      },
      lines: { '2.5': 'scalone (w 2.5.0)', '2.4': 'w testach (2.4.4)', '2.3': 'w toku (2.3.10)' },
      notify: [{ client: 'energetyka', version: '2.4.3', state: 'wysłane 02.12 19:10' }, { client: 'szpital', version: '2.4.3', state: 'wysłane 02.12 19:12' }, { client: 'wodociagi', version: '2.3.9', state: 'do wysłania' }],
      otherProducts: 'TentaFlow: not_affected - component_not_present', task: 'NA-219' },
    { key: 'SEC-2026-015', kind: 'psirt', title: 'Enumeracja kont w API logowania (zgłoszenie badacza)', conf: true, lead: 'jm', proc: 'podatnosc', step: 'ocena', exploited: false, sev: 'Medium', cvss: 5.3,
      products: ['nextapp'], awareness: null, received: '2026-12-01T14:22', clocks: { ack: { label: 'Potwierdzenie przyjęcia', due: '2026-12-03T14:22', cal: 'pl-8-18', met: { at: '2026-12-02T09:15', by: 'jm' } } } }
  ];
  // SBOM 2.5.0-rc.2: summary (412 components) and a sample of 60 components with licence, version and who pulls them in
  var sbomSample = [
    // name, version, licence, supplier, direct, pulled in by, ecosystem
    ['Microsoft.AspNetCore.App', '10.0.1', 'MIT', 'Microsoft', 1, null, 'nuget'], ['Microsoft.EntityFrameworkCore', '10.0.1', 'MIT', 'Microsoft', 1, null, 'nuget'],
    ['Npgsql.EntityFrameworkCore.PostgreSQL', '10.0.0', 'PostgreSQL', 'Npgsql', 1, null, 'nuget'], ['Newtonsoft.Json', '12.0.3', 'MIT', 'James Newton-King', 1, null, 'nuget'],
    ['Serilog', '4.2.0', 'Apache-2.0', 'Serilog', 1, null, 'nuget'], ['Serilog.Sinks.File', '6.0.0', 'Apache-2.0', 'Serilog', 1, null, 'nuget'],
    ['AutoMapper', '13.0.1', 'MIT', 'Jimmy Bogard', 1, null, 'nuget'], ['FluentValidation', '11.11.0', 'Apache-2.0', 'Jeremy Skinner', 1, null, 'nuget'],
    ['ClosedXML', '0.104.2', 'MIT', 'ClosedXML', 1, null, 'nuget'], ['DocumentFormat.OpenXml', '3.2.0', 'MIT', 'Microsoft', 0, 'ClosedXML', 'nuget'],
    ['OPCFoundation.NetStandard.Opc.Ua.Client', '1.5.374.126', 'LicenseRef-OPC-RCL-1.00', 'OPC Foundation', 1, null, 'nuget'], ['OPCFoundation.NetStandard.Opc.Ua.Core', '1.5.374.126', 'LicenseRef-OPC-RCL-1.00', 'OPC Foundation', 0, 'OPCFoundation.NetStandard.Opc.Ua.Client', 'nuget'],
    ['Swashbuckle.AspNetCore', '7.2.0', 'MIT', 'domaindrivendev', 1, null, 'nuget'], ['Microsoft.OpenApi', '1.6.22', 'MIT', 'Microsoft', 0, 'Swashbuckle.AspNetCore', 'nuget'],
    ['MailKit', '4.8.0', 'MIT', 'Jeffrey Stedfast', 1, null, 'nuget'], ['MimeKit', '4.8.0', 'MIT', 'Jeffrey Stedfast', 0, 'MailKit', 'nuget'],
    ['BouncyCastle.Cryptography', '2.4.0', 'MIT', 'Legion of the Bouncy Castle', 0, 'MimeKit', 'nuget'], ['QuestPDF', '2024.12.0', 'LicenseRef-QuestPDF-Community', 'QuestPDF', 1, null, 'nuget'],
    ['SixLabors.ImageSharp', '3.1.6', 'LicenseRef-Six-Labors-Split', 'Six Labors', 0, 'QuestPDF', 'nuget'], ['StackExchange.Redis', '2.8.16', 'MIT', 'Stack Exchange', 1, null, 'nuget'],
    ['Pipelines.Sockets.Unofficial', '2.2.8', 'MIT', 'Marc Gravell', 0, 'StackExchange.Redis', 'nuget'], ['Polly', '8.5.0', 'BSD-3-Clause', 'App vNext', 1, null, 'nuget'],
    ['Polly.Core', '8.5.0', 'BSD-3-Clause', 'App vNext', 0, 'Polly', 'nuget'], ['System.IdentityModel.Tokens.Jwt', '8.3.0', 'MIT', 'Microsoft', 1, null, 'nuget'],
    ['Microsoft.IdentityModel.Tokens', '8.3.0', 'MIT', 'Microsoft', 0, 'System.IdentityModel.Tokens.Jwt', 'nuget'], ['Microsoft.IdentityModel.Logging', '8.3.0', 'MIT', 'Microsoft', 0, 'Microsoft.IdentityModel.Tokens', 'nuget'],
    ['YamlDotNet', '16.2.1', 'MIT', 'Antoine Aubry', 1, null, 'nuget'], ['NodaTime', '3.2.0', 'Apache-2.0', 'NodaTime', 1, null, 'nuget'],
    ['CsvHelper', '33.0.1', 'Apache-2.0', 'Josh Close', 1, null, 'nuget'], ['Dapper', '2.1.35', 'Apache-2.0', 'Stack Exchange', 1, null, 'nuget'],
    ['Npgsql', '10.0.0', 'PostgreSQL', 'Npgsql', 0, 'Npgsql.EntityFrameworkCore.PostgreSQL', 'nuget'], ['Humanizer.Core', '2.14.1', 'MIT', '.NET Foundation', 0, 'Microsoft.EntityFrameworkCore', 'nuget'],
    ['Google.Protobuf', '3.28.3', 'BSD-3-Clause', 'Google', 0, 'Grpc.Net.Client', 'nuget'], ['Grpc.Net.Client', '2.67.0', 'Apache-2.0', 'gRPC', 1, null, 'nuget'],
    ['Castle.Core', '5.1.1', 'Apache-2.0', 'Castle Project', 0, 'AutoMapper', 'nuget'], ['TopologyRenderer', '1.4.0', 'NOASSERTION', 'dawny podwykonawca (Grafix)', 1, null, 'nuget'],
    ['jquery', '3.7.0', 'MIT', 'OpenJS Foundation', 1, null, 'npm'], ['jquery-ui', '1.13.2', 'MIT', 'OpenJS Foundation', 1, null, 'npm'],
    ['chart.js', '4.4.1', 'MIT', 'Chart.js', 1, null, 'npm'], ['@kurkle/color', '0.3.2', 'MIT', 'Jukka Kurkela', 0, 'chart.js', 'npm'],
    ['bootstrap', '5.3.3', 'MIT', 'Bootstrap', 1, null, 'npm'], ['@popperjs/core', '2.11.8', 'MIT', 'Popper', 0, 'bootstrap', 'npm'],
    ['select2', '4.1.0', 'MIT', 'Select2', 1, null, 'npm'], ['datatables.net', '2.1.8', 'MIT', 'SpryMedia', 1, null, 'npm'],
    ['@microsoft/signalr', '8.0.7', 'MIT', 'Microsoft', 1, null, 'npm'], ['dompurify', '3.1.6', 'Apache-2.0', 'Cure53', 1, null, 'npm'],
    ['moment', '2.29.4', 'MIT', 'Moment.js', 0, 'chartjs-adapter-moment', 'npm'], ['chartjs-adapter-moment', '1.0.1', 'MIT', 'Chart.js', 1, null, 'npm'],
    ['lodash', '4.17.21', 'MIT', 'OpenJS Foundation', 0, 'select2', 'npm'], ['libxml2', '2.12.6', 'MIT', 'GNOME', 0, 'obraz bazowy debian:bookworm-slim', 'deb'],
    ['openssl', '3.0.15', 'Apache-2.0', 'OpenSSL', 0, 'obraz bazowy debian:bookworm-slim', 'deb'], ['zlib1g', '1.3.1', 'Zlib', 'zlib', 0, 'libxml2', 'deb'],
    ['libgcrypt20', '1.10.1', 'LGPL-2.1-or-later', 'GnuPG', 0, 'obraz bazowy debian:bookworm-slim', 'deb'], ['ca-certificates', '20230311', 'MPL-2.0', 'Debian', 0, 'obraz bazowy debian:bookworm-slim', 'deb'],
    ['libicu72', '72.1', 'Unicode-3.0', 'Unicode', 0, 'Microsoft.AspNetCore.App', 'deb'], ['krb5', '1.20.1', 'MIT', 'MIT Kerberos', 0, 'obraz bazowy debian:bookworm-slim', 'deb'],
    ['libcurl4', '7.88.1', 'curl', 'curl', 0, 'obraz bazowy debian:bookworm-slim', 'deb'], ['tzdata', '2025b', 'LicenseRef-Public-Domain', 'IANA', 0, 'NodaTime', 'deb']
  ];
  var VULN_OF = { 'libxml2': 'F-1042', 'jquery': 'F-1039', 'Newtonsoft.Json': 'F-1036' };
  // Licence policy (allowed / to check / forbidden) is separate from the SPDX conformance of BSI TR-03183-2: a LicenseRef- is a
  // valid identifier, yet the licence behind it may still need a legal check.
  var REVIEW_LICENCE = { 'LGPL-2.1-or-later': 'LGPL-2.1', 'NOASSERTION': 'nieznana', 'LicenseRef-QuestPDF-Community': 'QuestPDF Community (próg przychodu firmy)',
    'LicenseRef-Six-Labors-Split': 'Six Labors Split License', 'LicenseRef-OPC-RCL-1.00': 'OPC Foundation RCL (nieczłonkowie: GPL-2.0)' };
  var sbomComponents = sbomSample.map(function (c, i) {
    var name = c[0], hex = ('0000000' + ((i + 7) * 2654435761 >>> 0).toString(16)).slice(-8);
    return { id: 'c-' + i, kind: 'component', name: name, version: c[1], license: c[2], supplier: c[3], direct: !!c[4], by: c[5], eco: c[6],
      purl: 'pkg:' + c[6] + '/' + name.toLowerCase() + '@' + c[1], sha512: hex + 'c0de' + hex.split('').reverse().join('') + '…', vuln: VULN_OF[name] || null, review: REVIEW_LICENCE[c[2]] || null };
  });
  var sbom = {
    release: '2.5.0-rc.2', total: 412, direct: 38, transitive: 374, licences: [['MIT', 61], ['Apache-2.0', 22], ['BSD', 9], ['inne', 8]], review: 0, reviewLicences: [],
    vs: { from: '2.4.3', added: 14, removed: 6, changed: 23 },
    formats: ['CycloneDX 1.6 JSON', 'CycloneDX 1.7 JSON', 'SPDX 3.0.1 JSON'], vexFormats: ['CycloneDX VEX', 'CSAF VEX'],
    tool: 'syft 1.57.2 (usługa sbom-generator, helios, Docker)', signature: 'cosign (zweryfikowany)', provenance: 'SLSA Build L2 (zweryfikowane)', components: sbomComponents
  };
  // =============================================================================
  // SBOM 2.5.0-rc.2: the 58 hand-written components above plus a deterministic generator that closes the summary exactly
  // (412 = 38 direct + 374 transitive; licences MIT 61% / Apache-2.0 22% / BSD 9% / other 8%; 2 to review).
  // Every component has parents (who pulls it in), hash (SHA-512 hex) and noCreator (BSI TR-03183-2 check).
  // =============================================================================
  function completeSbom() {
    function bucket(l) { return l === 'MIT' ? 'MIT' : l === 'Apache-2.0' ? 'Apache-2.0' : /^BSD/.test(l) ? 'BSD' : 'inne'; }
    var QUOTA = {};
    sbom.licences.forEach(function (x) { QUOTA[x[0] === 'BSD' ? 'BSD' : x[0]] = Math.round(sbom.total * x[1] / 100); });
    // rounding of the four shares may miss the total by one; the largest bucket absorbs it
    QUOTA.MIT += sbom.total - (QUOTA.MIT + QUOTA['Apache-2.0'] + QUOTA.BSD + QUOTA.inne);

    // =============================================================================
    // Generator (deterministic): real package names grouped by their real licence family
    // =============================================================================
    var POOL = {
      'MIT': { nuget: ['Microsoft.Extensions.Logging', 'Microsoft.Extensions.Logging.Abstractions', 'Microsoft.Extensions.Logging.Console', 'Microsoft.Extensions.Logging.Debug', 'Microsoft.Extensions.Configuration', 'Microsoft.Extensions.Configuration.Abstractions', 'Microsoft.Extensions.Configuration.Binder', 'Microsoft.Extensions.Configuration.Json', 'Microsoft.Extensions.Configuration.EnvironmentVariables', 'Microsoft.Extensions.Configuration.FileExtensions', 'Microsoft.Extensions.DependencyInjection', 'Microsoft.Extensions.DependencyInjection.Abstractions', 'Microsoft.Extensions.Options', 'Microsoft.Extensions.Options.ConfigurationExtensions', 'Microsoft.Extensions.Primitives', 'Microsoft.Extensions.FileProviders.Abstractions', 'Microsoft.Extensions.FileProviders.Physical', 'Microsoft.Extensions.FileSystemGlobbing', 'Microsoft.Extensions.Hosting', 'Microsoft.Extensions.Hosting.Abstractions', 'Microsoft.Extensions.Http', 'Microsoft.Extensions.Caching.Abstractions', 'Microsoft.Extensions.Caching.Memory', 'Microsoft.Extensions.Diagnostics.HealthChecks', 'Microsoft.Extensions.ObjectPool', 'Microsoft.Extensions.Localization', 'Microsoft.Extensions.WebEncoders', 'Microsoft.EntityFrameworkCore.Relational', 'Microsoft.EntityFrameworkCore.Abstractions', 'Microsoft.EntityFrameworkCore.Analyzers', 'System.Text.Json', 'System.Text.Encodings.Web', 'System.Memory', 'System.Buffers', 'System.Runtime.CompilerServices.Unsafe', 'System.Threading.Channels', 'System.Collections.Immutable', 'System.Diagnostics.DiagnosticSource', 'System.IO.Pipelines', 'System.Security.Cryptography.Pkcs', 'System.Security.Cryptography.Xml', 'System.Formats.Asn1', 'System.Reflection.Metadata', 'System.ComponentModel.Annotations', 'System.Linq.Async', 'System.Reactive', 'System.Net.Http.Json', 'Microsoft.IdentityModel.Abstractions', 'Microsoft.IdentityModel.JsonWebTokens', 'Microsoft.IdentityModel.Protocols', 'Microsoft.IdentityModel.Protocols.OpenIdConnect', 'Microsoft.AspNetCore.Authentication.JwtBearer', 'Microsoft.AspNetCore.DataProtection', 'Microsoft.AspNetCore.DataProtection.Abstractions', 'Microsoft.AspNetCore.Cryptography.Internal', 'Microsoft.AspNetCore.SignalR.Protocols.Json', 'Microsoft.AspNetCore.OpenApi', 'Microsoft.Bcl.AsyncInterfaces', 'Microsoft.Win32.Registry', 'ExcelNumberFormat', 'SharpZipLib', 'RBush', 'HarfBuzzSharp', 'SkiaSharp', 'Swashbuckle.AspNetCore.Swagger', 'Swashbuckle.AspNetCore.SwaggerGen', 'Swashbuckle.AspNetCore.SwaggerUI', 'AutoMapper.Extensions.Microsoft.DependencyInjection', 'Npgsql.Json.NET', 'Pipelines.Sockets.Unofficial.Async'],
        npm: ['@babel/runtime', 'regenerator-runtime', 'core-js', 'ms', 'debug', 'semver', 'lodash.debounce', 'lodash.throttle', 'lodash.merge', 'dayjs', 'hammerjs', 'chartjs-plugin-zoom', 'chartjs-plugin-annotation', '@floating-ui/core', '@floating-ui/dom', '@floating-ui/utils', 'perfect-scrollbar', 'sortablejs', 'flatpickr', 'choices.js', 'papaparse', 'file-saver', 'jszip', 'lie', 'immediate', 'setimmediate', 'process-nextick-args', 'readable-stream', 'safe-buffer', 'string_decoder', 'util-deprecate', 'core-util-is', 'isarray', 'buffer', 'base64-js', 'ieee754', 'events', 'punycode', 'url-parse', 'querystringify', 'requires-port', 'eventsource', 'ws', 'whatwg-fetch', 'abortcontroller-polyfill', 'fetch-cookie', 'node-fetch', 'tough-cookie', 'psl', 'universalify', 'marked', 'i18next', 'i18next-browser-languagedetector', 'js-cookie', 'axios', 'follow-redirects', 'form-data', 'asynckit', 'combined-stream', 'delayed-stream', 'mime-types', 'mime-db', 'proxy-from-env', 'uuid', 'nanoid', 'clsx', 'classnames', 'color-name', 'color-convert', 'color-string', 'simple-swizzle', 'is-arrayish', 'leaflet.markercluster', 'rbush', 'quickselect', 'kdbush', 'gl-matrix', 'jspdf', 'fflate', 'canvg', 'raf', 'rgbcolor', 'stackblur-canvas', 'svg-pathdata', 'html2canvas', 'css-line-break', 'text-segmentation', 'utrie', 'base64-arraybuffer', 'performance-now', 'fast-deep-equal', 'deepmerge', 'object-assign', 'escape-html', 'he', 'entities', 'lru-cache', 'yallist', 'once', 'wrappy', 'eventemitter3', 'mitt', 'tiny-emitter', 'select', 'good-listener', 'delegate', 'clipboard', 'resize-observer-polyfill', 'intersection-observer', 'focus-trap', 'tabbable', 'scroll-into-view-if-needed', 'compute-scroll-into-view', 'jquery-validation', 'jquery-validation-unobtrusive', 'select2-bootstrap-5-theme', 'datatables.net-bs5', 'datatables.net-buttons', 'datatables.net-responsive', 'moment-locale-pl', 'chartjs-plugin-datalabels', 'apexcharts', 'svg.js', 'svg.filter.js', 'svg.pathmorphing.js', 'svg.resize.js', 'svg.select.js', 'svg.easing.js', 'svg.draggable.js'],
        deb: ['libnghttp2-14', 'libbrotli1', 'libpsl5', 'libexpat1', 'libffi8', 'libkrb5-3', 'libgssapi-krb5-2', 'libk5crypto3', 'libkrb5support0', 'libcom-err2'] },
      'Apache-2.0': { nuget: ['Serilog.AspNetCore', 'Serilog.Extensions.Hosting', 'Serilog.Extensions.Logging', 'Serilog.Settings.Configuration', 'Serilog.Sinks.Console', 'Serilog.Sinks.Async', 'Serilog.Formatting.Compact', 'Serilog.Enrichers.Environment', 'Serilog.Exceptions', 'Serilog.Expressions', 'OpenTelemetry', 'OpenTelemetry.Api', 'OpenTelemetry.Api.ProviderBuilderExtensions', 'OpenTelemetry.Exporter.OpenTelemetryProtocol', 'OpenTelemetry.Extensions.Hosting', 'OpenTelemetry.Instrumentation.AspNetCore', 'OpenTelemetry.Instrumentation.Http', 'OpenTelemetry.Instrumentation.Runtime', 'OpenTelemetry.Instrumentation.EntityFrameworkCore', 'Grpc.Core.Api', 'Grpc.Net.Common', 'Grpc.Net.ClientFactory', 'FluentValidation.DependencyInjectionExtensions', 'NodaTime.Serialization.SystemTextJson', 'Quartz', 'Quartz.Extensions.DependencyInjection', 'Quartz.Extensions.Hosting', 'Quartz.Serialization.Json', 'Elastic.Clients.Elasticsearch', 'Elastic.Transport', 'Confluent.Kafka', 'librdkafka.redist', 'Google.Api.CommonProtos', 'Google.Api.Gax', 'Google.Apis.Core', 'Google.Apis.Auth', 'CsvHelper.Configuration.Attributes', 'Dapper.Contrib', 'Castle.Core.AsyncInterceptor', 'Microsoft.Bot.Schema'],
        npm: ['rxjs', 'pdfjs-dist', 'xlsx', '@opentelemetry/api', '@opentelemetry/api-logs', '@opentelemetry/core', '@opentelemetry/resources', '@opentelemetry/semantic-conventions', '@opentelemetry/sdk-trace-base', '@opentelemetry/sdk-trace-web', '@opentelemetry/exporter-trace-otlp-http', '@opentelemetry/otlp-exporter-base', '@opentelemetry/otlp-transformer', '@opentelemetry/instrumentation', '@opentelemetry/instrumentation-fetch', '@opentelemetry/instrumentation-xml-http-request', '@opentelemetry/context-zone', 'zone.js', 'long', 'ecdsa-sig-formatter', 'web-vitals', 'class-variance-authority', 'reflect-metadata', 'source-map-js', '@protobufjs/aspromise', '@protobufjs/base64', '@protobufjs/codegen', '@protobufjs/eventemitter', '@protobufjs/fetch', '@protobufjs/float', '@protobufjs/inquire', '@protobufjs/path', '@protobufjs/pool', '@protobufjs/utf8', 'dompurify-html', 'workbox-core', 'workbox-routing', 'workbox-strategies', 'workbox-precaching', 'workbox-expiration', 'workbox-window'],
        deb: ['libssl3', 'openssl-provider-legacy'] },
      'BSD': { nuget: ['Polly.Extensions', 'Polly.RateLimiting', 'Polly.Extensions.Http', 'Microsoft.Extensions.Http.Polly', 'Google.Protobuf.Tools', 'protobuf-net', 'protobuf-net.Core', 'Npgsql.NetTopologySuite', 'NetTopologySuite', 'NetTopologySuite.IO.PostGis'],
        npm: ['highlight.js', 'leaflet', 'protobufjs', 'source-map', 'esprima', 'qs', 'side-channel', 'diff', 'ua-parser-js', 'd3-geo-projection', 'stringify-object', 'shpjs', 'proj4', 'mgrs', 'wkt-parser', 'geographiclib-geodesic', 'buffer-crc32', 'hash-base', 'sha.js', 'ripemd160'],
        deb: ['libzstd1', 'libpcre2-8-0', 'libssh2-1', 'libedit2'] },
      'inne': { nuget: ['SixLabors.Fonts', 'Npgsql.EntityFrameworkCore.PostgreSQL.NodaTime'],
        npm: ['tslib', 'd3-array', 'd3-scale', 'd3-color', 'd3-interpolate', 'd3-format', 'd3-time', 'd3-time-format', 'd3-shape', 'd3-path', 'internmap', 'earcut', 'lru-cache-legacy', 'inherits', 'rimraf-lite'],
        deb: ['liblzma5', 'libbz2-1.0', 'libsqlite3-0', 'libldap-2.5-0', 'libsasl2-2'] }
    };
    var LIC_OF = { 'Apache-2.0': 'Apache-2.0', MIT: 'MIT' };
    var BSD_LIC = { 'leaflet': 'BSD-2-Clause', 'highlight.js': 'BSD-3-Clause', 'libzstd1': 'BSD-3-Clause', 'libpcre2-8-0': 'BSD-3-Clause', 'libssh2-1': 'BSD-3-Clause' };
    var OTHER_LIC = { tslib: '0BSD', 'liblzma5': '0BSD', 'libbz2-1.0': 'bzip2-1.0.6', 'libsqlite3-0': 'blessing', 'libldap-2.5-0': 'OLDAP-2.8', 'libsasl2-2': 'BSD-4-Clause-UC', 'SixLabors.Fonts': 'LicenseRef-Six-Labors-Split', 'Npgsql.EntityFrameworkCore.PostgreSQL.NodaTime': 'PostgreSQL', inherits: 'ISC', earcut: 'ISC', 'lru-cache-legacy': 'ISC', 'rimraf-lite': 'ISC' };
    function licOf(b, name) { return b === 'BSD' ? BSD_LIC[name] || (name.length % 2 ? 'BSD-3-Clause' : 'BSD-2-Clause') : b === 'inne' ? OTHER_LIC[name] || 'ISC' : LIC_OF[b]; }
    function supplierOf(name, eco) {
      if (/^(Microsoft|System)\./.test(name)) return 'Microsoft';
      if (/^Serilog/.test(name)) return 'Serilog'; if (/^OpenTelemetry|^@opentelemetry/.test(name)) return 'OpenTelemetry Authors'; if (/^@protobufjs|^protobufjs/.test(name)) return 'protobuf.js';
      if (/^Google\./.test(name)) return 'Google'; if (/^d3-/.test(name)) return 'Mike Bostock'; if (/^Quartz/.test(name)) return 'Quartz.NET'; if (/^Grpc/.test(name)) return 'gRPC'; if (/^workbox/.test(name)) return 'Google Chrome';
      if (eco === 'deb') return 'Debian'; if (/^@/.test(name)) return name.split('/')[0].slice(1);
      return name.split(/[.\-]/)[0];
    }
    var r2502 = rng(2502);
    function ver(eco, name) {
      if (/^(Microsoft\.(Extensions|EntityFrameworkCore|AspNetCore)|System\.)/.test(name)) return '10.0.1';
      if (/^Microsoft\.IdentityModel/.test(name)) return '8.3.0';
      if (eco === 'deb') return (1 + Math.floor(r2502() * 3)) + '.' + Math.floor(r2502() * 20) + '.' + Math.floor(r2502() * 9) + '-' + (1 + Math.floor(r2502() * 4));
      return Math.floor(r2502() * 9) + '.' + Math.floor(r2502() * 30) + '.' + Math.floor(r2502() * 20);
    }
    function fakeHash(seed) { var rr = rng(seed), out = ''; for (var i = 0; i < 128; i++) out += '0123456789abcdef'[Math.floor(rr() * 16)]; return out; }
    var sample = sbomComponents.map(function (c, i) { var x = {}; for (var k in c) x[k] = c[k]; x.hash = fakeHash(9000 + i); return x; });
    var have = {}, need = { MIT: QUOTA.MIT, 'Apache-2.0': QUOTA['Apache-2.0'], BSD: QUOTA.BSD, inne: QUOTA.inne };
    sample.forEach(function (c) { have[c.name] = 1; need[bucket(c.license)]--; });
    var directNeed = sbom.direct - sample.filter(function (c) { return c.direct; }).length;
    var parents = { nuget: sample.filter(function (c) { return c.direct && c.eco === 'nuget'; }), npm: sample.filter(function (c) { return c.direct && c.eco === 'npm'; }) };
    var generated = [], gi = 0;
    Object.keys(need).forEach(function (b) {
      var pool = POOL[b], names = [];
      ['nuget', 'npm', 'deb'].forEach(function (eco) { pool[eco].forEach(function (n) { if (!have[n]) names.push([n, eco]); }); });
      var k = 0;
      while (need[b] > 0) {
        var pick = names[k % names.length], round = Math.floor(k / names.length), name = !round ? pick[0] : pick[1] === 'npm' ? (b === 'MIT' ? '@types/' + pick[0].replace(/^@/, '').replace('/', '__') : pick[0] + '-compat') : pick[0] + (pick[1] === 'deb' ? '-data' : '.Abstractions');
        k++;
        if (have[name]) continue;
        have[name] = 1; need[b]--;
        var eco = pick[1], direct = directNeed > 0 && eco !== 'deb' && gi % 37 === 3;
        if (direct) directNeed--;
        var plist = parents[eco] || [], parent = eco === 'deb' ? (gi % 3 ? 'obraz bazowy debian:bookworm-slim' : 'openssl') : plist.length ? plist[gi % plist.length].name : null;
        var v = ver(eco, name), lic = licOf(b, pick[0]);
        generated.push({ id: 'g' + gi, kind: 'component', name: name, version: v, license: lic, supplier: /^@types\//.test(name) ? 'DefinitelyTyped' : supplierOf(name, eco), direct: direct, by: direct ? null : parent, eco: eco,
          purl: 'pkg:' + eco + '/' + name.toLowerCase() + '@' + v, vuln: null, review: null, hash: fakeHash(gi + 1) });
        gi++;
      }
    });
    var all = sample.concat(generated);
    // the two components without a creator address (BSI TR-03183-2 asks for an e-mail or URL)
    var NO_CREATOR = { TopologyRenderer: 1, tzdata: 1 };
    all.forEach(function (c) { c.noCreator = !!NO_CREATOR[c.name]; });
    // components that more than one parent pulls in
    var EXTRA_PARENTS = { 'Microsoft.IdentityModel.Logging': ['Microsoft.IdentityModel.JsonWebTokens'], 'zlib1g': ['libcurl4', 'openssl'], 'System.Text.Json': ['Microsoft.AspNetCore.App'], 'lodash': ['datatables.net'] };
    all.forEach(function (c) { c.parents = (c.by ? [c.by] : []).concat(EXTRA_PARENTS[c.name] || []); });
    return all;
  }
  sbom.components = completeSbom();
  // the generated SixLabors.Fonts carries the same split licence as ImageSharp
  sbom.components.forEach(function (c) { if (!c.review && REVIEW_LICENCE[c.license]) c.review = REVIEW_LICENCE[c.license]; });
  // the summary counts what the component list says: components and licences to check
  sbom.review = sbom.components.filter(function (c) { return c.review; }).length;
  sbom.reviewLicences = sbom.components.filter(function (c) { return c.review; }).map(function (c) { return c.review; }).filter(function (v, i, a) { return a.indexOf(v) === i; });
  sbom.nonSpdx = 0;

  // SBOM of TentaFlow 0.4.0-beta.1 (Rust workspace + the dashboard's npm): its own summary, generated deterministically
  function tentaflowSbom() {
    var CRATES = ['tokio', 'tokio-util', 'futures', 'futures-util', 'serde', 'serde_json', 'serde_cbor', 'ciborium', 'anyhow', 'thiserror', 'tracing', 'tracing-subscriber', 'hyper', 'hyper-util', 'axum', 'tower', 'tower-http',
      'rustls', 'rustls-webpki', 'rustls-pemfile', 'rcgen', 'ring', 'quinn', 'quinn-proto', 'iroh', 'bytes', 'http', 'http-body', 'reqwest', 'url', 'uuid', 'chrono', 'chrono-tz', 'rusqlite', 'libsqlite3-sys', 'fjall',
      'wasmtime', 'cranelift-codegen', 'regex', 'regex-syntax', 'once_cell', 'parking_lot', 'dashmap', 'clap', 'toml', 'base64', 'hex', 'sha2', 'hmac', 'subtle', 'ed25519-dalek', 'rand', 'rand_core', 'getrandom',
      'bollard', 'sysinfo', 'netdev', 'zstd', 'flate2', 'tar', 'zip', 'walkdir', 'tempfile', 'mime', 'mime_guess', 'percent-encoding', 'smallvec', 'indexmap', 'hashbrown', 'itertools', 'memchr', 'aho-corasick', 'syn', 'quote', 'proc-macro2'];
    var NPM = ['lit', 'marked', 'dompurify', 'chart.js', 'codemirror', '@codemirror/state', '@codemirror/view', 'highlight.js', 'mermaid', 'katex'];
    var total = 300, direct = 46, out = [], r = rng(404), i = 0;
    while (out.length < total) {
      var cargo = out.length < total - 24, list = cargo ? CRATES : NPM, base = list[i % list.length], round = Math.floor(i / list.length);
      var name = round ? base + (cargo ? '-impl' + round : '-addon' + round) : base;
      var lic = cargo ? (r() < 0.78 ? 'MIT OR Apache-2.0' : r() < 0.6 ? 'MIT' : r() < 0.7 ? 'Apache-2.0' : 'BSD-3-Clause') : (base === 'dompurify' ? 'MPL-2.0 OR Apache-2.0' : 'MIT');
      var v = Math.floor(r() * 3) + '.' + Math.floor(r() * 40) + '.' + Math.floor(r() * 12);
      out.push({ id: 'tf' + out.length, kind: 'component', project: 'tentaflow', name: name, version: v, license: lic, supplier: cargo ? 'crates.io' : 'npm', direct: out.length < direct, by: out.length < direct ? null : 'tentaflow-core',
        eco: cargo ? 'cargo' : 'npm', purl: 'pkg:' + (cargo ? 'cargo' : 'npm') + '/' + name + '@' + v, vuln: name === 'rustls-webpki' ? 'F-2014' : null, review: null, parents: out.length < direct ? [] : ['tentaflow-core'], noCreator: false });
      i++;
    }
    return { release: '0.4.0-beta.1', project: 'tentaflow', total: total, direct: direct, transitive: total - direct, licences: [['MIT OR Apache-2.0', 72], ['MIT', 17], ['Apache-2.0', 6], ['inne', 5]], review: 0, reviewLicences: [],
      formats: sbom.formats, vexFormats: sbom.vexFormats, tool: 'syft 1.57.2 (usługa sbom-generator, helios, Docker)', signature: 'cosign 3.1.6 (zweryfikowany)', provenance: 'SLSA Build L2 (zweryfikowane)', components: out };
  }
  var tfSbom = tentaflowSbom();

  // Security tools are TentaFlow services installed from the Serwisy catalogue (Docker or native) on a mesh node, like LLM
  // engines (założenia 11.1). Scans and SBOM never come from GitLab or GitHub.
  var meshNodes = [
    { id: 'helios', label: 'helios', os: 'Linux', role: 'serwer główny', gpu: null, online: true },
    { id: 'atlas', label: 'atlas', os: 'Linux', role: 'węzeł z GPU', gpu: 'NVIDIA RTX 4090', online: true },
    { id: 'mac-studio', label: 'mac-studio', os: 'macOS', role: 'stacja Apple Silicon', gpu: 'Apple M3 Ultra', online: true }
  ];
  var securityServices = [
    { id: 'sbom-generator', kind: 'service', label: 'Generator SBOM', icon: 'package', state: 'dziala', node: 'helios', variant: 'docker',
      tools: [['syft', '1.57.2'], ['cosign', '3.1.6']], options: ['cdxgen (wybór, tylko w kontenerze)'], lastUsed: '2026-12-03T09:48', what: 'SBOM CycloneDX i SPDX, podpis cosign' },
    { id: 'vuln-scanner', kind: 'service', label: 'Skaner podatności', icon: 'shield', state: 'dziala', node: 'helios', variant: 'natywnie',
      tools: [['trivy', '0.77.0'], ['grype', '0.122.1'], ['osv-scanner', '2.7.1']], db: '2026-12-03T06:00', dbSchedule: 'codziennie 06:00', lastUsed: '2026-12-03T10:05', what: 'podatności obrazów, zależności i SBOM' },
    { id: 'secret-scanner', kind: 'service', label: 'Skaner sekretów', icon: 'key', state: 'brak', tools: [['gitleaks', '8.30.1']], required: true, what: 'sekrety w każdym push i w pełnej historii' },
    { id: 'sast-scanner', kind: 'service', label: 'Analiza kodu', icon: 'file-code', state: 'brak', tools: [['opengrep', '2.1.0']], alt: 'semgrep CE', required: true, what: 'SAST z regułami organizacji (własne)',
      rules: { default: 'org', sets: [
        { id: 'org', label: 'Reguły organizacji (własne)', licence: 'własne, bez ograniczeń', note: 'domyślne: reguły Solutio w repozytorium security-rules' },
        { id: 'opengrep-rules', label: 'opengrep-rules', licence: 'LGPL-2.1 z Commons Clause (bez prawa sprzedaży)', note: 'do użytku wewnętrznego, nie do odsprzedaży, do potwierdzenia przez dział prawny', external: true },
        { id: 'semgrep-registry', label: 'Rejestr Semgrep', licence: 'Semgrep Rules License v1.0', note: 'do użytku wewnętrznego, nie do odsprzedaży, do potwierdzenia przez dział prawny', external: true }
      ] } },
    { id: 'dast-scanner', kind: 'service', label: 'Skaner aplikacji', icon: 'globe', state: 'brak', tools: [['OWASP ZAP', '2.17.1']], optional: true, what: 'DAST na środowisko testowe wydania' }
  ];
  // Catalogue entries of the services (założenia 11.1): image, source of releases, variants with platforms and download size (MB)
  var SERVICE_CATALOG = {
    'sbom-generator': { image: 'ghcr.io/tentaflow/sbom-generator', src: 'github.com/anchore/syft/releases', docker: { size: 92, platforms: 'linux/amd64, linux/arm64' },
      native: { size: 71, platforms: 'Linux x86_64 i arm64, macOS arm64, Windows x86_64', note: 'syft i cosign; cdxgen tylko w kontenerze (potrzebuje Node i JDK)' }, external: null, externalWhy: 'syft nie ma trybu serwera' },
    'vuln-scanner': { image: 'ghcr.io/tentaflow/vuln-scanner', src: 'github.com/aquasecurity/trivy/releases', docker: { size: 214, platforms: 'linux/amd64, linux/arm64' },
      native: { size: 109, platforms: 'Linux x86_64 i arm64, macOS arm64, Windows x86_64', note: 'trivy, grype, osv-scanner; bazy podatności dochodzą osobno (ok. 1,1 GB)' }, external: { note: 'trivy w trybie serwera: adres i token' }, db: true },
    'secret-scanner': { image: 'ghcr.io/tentaflow/secret-scanner', src: 'github.com/gitleaks/gitleaks/releases', docker: { size: 31, platforms: 'linux/amd64, linux/arm64' },
      native: { size: 11, platforms: 'Linux x86_64 i arm64, macOS arm64, Windows x86_64', note: 'pojedyncza binarka' }, external: null, externalWhy: 'gitleaks nie ma trybu serwera' },
    'sast-scanner': { image: 'ghcr.io/tentaflow/sast-scanner', src: 'github.com/opengrep/opengrep/releases', docker: { size: 168, platforms: 'linux/amd64, linux/arm64' },
      native: { size: 54, platforms: 'Linux x86_64 i arm64, macOS arm64', note: 'paczka Pythona; bez Windows' }, external: null, externalWhy: 'opengrep nie ma trybu serwera' },
    'dast-scanner': { image: 'ghcr.io/tentaflow/dast-scanner', src: 'github.com/zaproxy/zaproxy/releases', docker: { size: 486, platforms: 'linux/amd64, linux/arm64' },
      native: null, nativeWhy: 'ZAP wymaga Javy: tylko kontener albo zewnętrzny', external: { note: 'istniejący ZAP w trybie daemon: adres i klucz API' } }
  };
  securityServices.forEach(function (s) { s.catalog = SERVICE_CATALOG[s.id]; });
  // where the services run: Docker presence, free memory (GB) and cores of each mesh node
  var NODE_INFO = { helios: { docker: true, ram: 41, cpu: 32, note: 'tu działa Generator SBOM i Skaner podatności' }, atlas: { docker: true, ram: 18, cpu: 24, note: 'zajęty przez silniki LLM (GPU)' }, 'mac-studio': { docker: false, ram: 96, cpu: 28, note: 'bez Dockera' } };
  meshNodes.forEach(function (n) { var i = NODE_INFO[n.id]; n.docker = i.docker; n.ram = i.ram; n.cpu = i.cpu; n.note = i.note; });

  // =============================================================================
  // Data elements of NextApp: 186 rows = hand-written examples + a deterministic generator.
  // Stan groups: ready (gotowe, bez-grafu, nieaktualne) | busy (czeka, przetwarzanie) | error (blad) | skipped (pominiete)
  // =============================================================================
  var ITEM_TYPES = {
    pdf: { label: 'PDF', group: 'Plik', icon: 'file-pdf' }, docx: { label: 'DOCX', group: 'Plik', icon: 'file-doc' }, xlsx: { label: 'XLSX', group: 'Plik', icon: 'file-xls' },
    pptx: { label: 'PPTX', group: 'Plik', icon: 'file-ppt' }, image: { label: 'Obraz', group: 'Plik', icon: 'file-img' }, scan: { label: 'Skan', group: 'Plik', icon: 'file-scan' },
    file: { label: 'Plik', group: 'Plik', icon: 'file' }, repo: { label: 'Repozytorium', group: 'Repozytorium', icon: 'repo' }, web: { label: 'Strona WWW', group: 'Strona WWW', icon: 'globe' },
    api: { label: 'Specyfikacja API', group: 'Specyfikacja API', icon: 'api' }, note: { label: 'Notatka', group: 'Notatka', icon: 'note' }, audio: { label: 'Nagranie', group: 'Nagranie', icon: 'audio' },
    archive: { label: 'Archiwum', group: 'Archiwum', icon: 'archive' }
  };
  var STATE_GROUP = { gotowe: 'ready', 'bez-grafu': 'ready', nieaktualne: 'ready', czeka: 'busy', przetwarzanie: 'busy', blad: 'error', pominiete: 'skipped' };
  var STAGES = { odczyt: 'odczyt', fragmenty: 'fragmenty', wektory: 'wektory', graf: 'graf' };
  function item(id, name, type, state, extra) {
    var it = { id: id, kind: 'item', project: 'nextapp', name: name, type: type, state: state, from: '', added: { at: '2026-11-20', by: 'ak' }, changed: null, bytes: 0, chunks: 0, labels: [], conf: false, inChat: true, summary: '', coverage: 100, cited: 0 };
    for (var k in extra) it[k] = extra[k];
    return it;
  }
  var manualItems = [
    item('d-spec', 'Specyfikacja funkcjonalna NextApp 2.5.pdf', 'pdf', 'gotowe', { from: 'przesłany plik', pages: 184, bytes: 12400000, chunks: 612, labels: ['specyfikacja', '2.5'], added: { at: '2026-11-20', by: 'ak' }, coverage: 78, cited: 14,
      summary: 'Specyfikacja opisuje zakres wydania 2.5: nakładkę Góra szafy z kafelkami mocy, nowy import OPC w paczkach, procedury zmiany z zatwierdzaniem dwuetapowym i API raportów w wersji 3. Rozdział 4 definiuje model uprawnień z nową rolą Audytor tylko do odczytu. Rozdział 7 zawiera wymagania wydajnościowe: import 200 tys. wierszy w mniej niż 6 minut i odświeżenie widoku szafy poniżej 2 sekund. Załącznik B zawiera mapowanie pól OPC na model danych NextApp.',
      chapters: ['1. Wprowadzenie', '2. Słownik', '3. Widok szafy i nakładki', '4. Uprawnienia i hasła', '5. Import OPC', '6. Procedury zmiany', '7. Wymagania wydajnościowe', '8. API raportów v3', 'Załącznik A. Ekrany', 'Załącznik B. Mapowanie pól OPC'] }),
    item('d-repo', 'nextapp', 'repo', 'gotowe', { from: 'gitlab.solutio.pl/dcim/nextapp · main @ a3f9c1e', files: 3412, bytes: 0, chunks: 9840, labels: ['kod'], added: { at: '2026-09-02', by: 'jw' },
      changed: { at: '2026-12-03T10:05', text: 'synchronizacja 10:05', schedule: 'co 15 min i po każdym push (webhook)' }, branch: 'main', commit: 'a3f9c1e', coverage: 100, cited: 37,
      summary: 'Repozytorium główne NextApp: backend .NET 10 (API, import OPC, procedury zmiany), frontend widoku szafy i dashboardu EMI oraz definicje pipeline CI. Gałąź main jest zsynchronizowana z commitem a3f9c1e z 10:05. Indeks obejmuje kod źródłowy, migracje bazy i dokumentację w katalogu docs/. Pliki binarne i zależności zewnętrzne są pomijane.' }),
    item('d-openapi', 'openapi.yaml', 'api', 'gotowe', { from: 'nextapp/api/openapi.yaml · main @ a3f9c1e', endpoints: 48, bytes: 412000, chunks: 96, labels: ['api'], added: { at: '2026-10-14', by: 'pz' }, changed: { at: '2026-12-03T10:05', text: 'z repozytorium 10:05', schedule: 'razem z repozytorium' }, cited: 9,
      summary: 'Specyfikacja OpenAPI 3.1 interfejsu NextApp z 48 endpointami w grupach: urządzenia, szafy, pomiary EMI, import OPC, procedury zmiany i raporty. Endpointy raportów (/api/v3/reports) wymagają zakresu reports.read, a eksport zakresu reports.export. Specyfikacja jest generowana z kodu przy każdym buildzie.' }),
    item('d-docs', 'docs.nextapp.solutio.pl', 'web', 'przetwarzanie', { from: 'https://docs.nextapp.solutio.pl', stage: 'wektory', progress: 60, sitePages: 34, bytes: 6800000, chunks: 212, labels: ['dokumentacja'], added: { at: '2026-11-18', by: 'tl' }, changed: { at: '2026-12-03T06:00', text: 'pobrano 06:00', schedule: 'codziennie 06:00' }, coverage: 60,
      summary: 'Publiczna dokumentacja użytkownika NextApp: instrukcje widoku szafy, importu OPC, raportów i administracji. Serwis ma 34 strony; trwa liczenie wektorów po porannym odświeżeniu. Dwie strony zmieniły się od wczoraj (Import OPC i Raporty).' }),
    item('d-arch', 'Przegląd architektury 28.11.m4a', 'audio', 'gotowe', { from: 'nagranie spotkania · transkrypcja lokalna', minutes: 52, bytes: 48200000, chunks: 118, labels: ['architektura', 'spotkanie'], added: { at: '2026-11-28', by: 'ak' }, cited: 6,
      summary: 'Nagranie przeglądu architektury z 28.11 z transkrypcją. Zespół uzgodnił import OPC w paczkach po 50 tys. wierszy z zapisem postępu po każdej paczce. Omówiono rozdzielenie API raportów od API administracyjnego i podpis obrazów cosign w pipeline. PZ przedstawił pomiary: obecny import zatrzymuje się po około 100 tys. wierszy przy limicie pamięci 2 GB.' }),
    item('d-threat', 'Model zagrożeń - API raportów', 'note', 'gotowe', { from: 'Notatki · Joanna Mazur', bytes: 64000, chunks: 34, labels: ['bezpieczeństwo'], conf: true, added: { at: '2026-11-12', by: 'jm' }, changed: { at: '2026-12-02T17:40', text: 'zmieniona 02.12', schedule: 'po każdej zmianie notatki' }, cited: 4,
      summary: 'Model zagrożeń STRIDE dla API raportów, aktualizowany po zgłoszeniu SEC-2026-014. Wskazuje brak sprawdzenia zakresu reports.export przy eksporcie zbiorczym jako główne ryzyko. Opisuje środek zaradczy: regułę WAF blokującą eksport bez nagłówka zakresu. Dostępny tylko dla funkcji z dostępem poufnym.' }),
    item('d-asvs', 'Wymagania bezpieczeństwa ASVS L2.xlsx', 'xlsx', 'gotowe', { from: 'przesłany plik', bytes: 286000, chunks: 140, labels: ['bezpieczeństwo', 'cra'], added: { at: '2026-10-03', by: 'jm' }, cited: 11,
      summary: 'Lista kontrolna OWASP ASVS 4.0.3 poziom 2 dla NextApp 2.5 ze stanem każdego wymagania. Spełnionych jest 236 z 286 wymagań, 31 częściowo. Arkusz jest źródłem dowodów dla Załącznika I CRA i fazy Wymagania w SSDLC.' }),
    item('d-pentest', 'Raport pentestu 2.4 - SecureLab.pdf', 'pdf', 'gotowe', { from: 'przesłany plik', pages: 46, bytes: 3100000, chunks: 152, labels: ['bezpieczeństwo', 'pentest'], conf: true, added: { at: '2026-06-21', by: 'jm' }, cited: 3,
      summary: 'Raport testu penetracyjnego wersji 2.4 wykonanego przez SecureLab w czerwcu 2026 według WSTG. Zawiera 9 znalezisk: 1 High (naprawione w 2.4.1), 3 Medium i 5 Low. Retest z lipca potwierdził naprawę znaleziska High. Raport jest poufny i przetwarzany tylko modelem lokalnym.' }),
    item('d-sla-annex', 'Umowa UM-2025-031 - załącznik SLA.pdf', 'pdf', 'gotowe', { from: 'przesłany plik', pages: 12, bytes: 920000, chunks: 38, labels: ['umowa', 'energetyka'], conf: true, added: { at: '2025-04-02', by: 'ak' }, cited: 8,
      summary: 'Załącznik SLA do umowy z Energetyką Centrum: plan Premium 24/7 z czasami reakcji, obejścia i rozwiązania dla P1-P4. Cel umowny to 95% zgłoszeń P1-P2 w terminie w miesiącu, a kredyt wynosi 5% opłaty za miesiąc poniżej celu, najwyżej 20%. Dozwolone pauzy: czeka na klienta, brak dostępu po stronie klienta i okno serwisowe klienta.' }),
    item('d-cvd', 'Polityka ujawniania podatności (CVD).docx', 'docx', 'gotowe', { from: 'przesłany plik', pages: 6, bytes: 98000, chunks: 18, labels: ['bezpieczeństwo', 'cra'], added: { at: '2026-09-10', by: 'jm' }, cited: 2,
      summary: 'Polityka skoordynowanego ujawniania podatności Solutio: adres security@solutio.pl, plik security.txt, potwierdzenie przyjęcia w 2 dni robocze i embargo do publikacji poprawek. Advisory publikujemy w formacie CSAF po wydaniu poprawki dla wszystkich wspieranych linii.' }),
    item('d-meet-ec', 'Spotkanie z Energetyką 01.12', 'note', 'gotowe', { from: 'Notatki · Anna Kowalska', bytes: 22000, chunks: 9, labels: ['energetyka', 'spotkanie'], added: { at: '2026-12-01', by: 'ak' }, changed: { at: '2026-12-01T16:10', text: 'zmieniona 01.12', schedule: 'po każdej zmianie notatki' }, cited: 2,
      summary: 'Ustalenia z Energetyką: obejście EC-118 (import w paczkach po 50 tys.) przyjęte warunkowo do 08.12. Klient pyta o termin poprawki i możliwość wcześniejszego wydania dla linii 2.4. Termin szkoleń administratorów potwierdzony na 08.12.' }),
    // archive and the 12 files unpacked from it
    item('d-zip', 'dokumentacja-2023.zip', 'archive', 'gotowe', { from: 'rozpakowano 12 plików', bytes: 64000000, chunks: 0, labels: ['archiwum'], added: { at: '2026-11-05', by: 'tl' },
      summary: 'Archiwum dokumentacji z 2023 roku (wersje 2.0 i 2.1). Rozpakowano 12 plików, każdy jest osobnym elementem z odnośnikiem do archiwum.' }),
    // the 9 elements still in progress
    item('d-rec49', 'Sprint review 49.m4a', 'audio', 'przetwarzanie', { from: 'nagranie spotkania · transkrypcja lokalna', stage: 'odczyt', progress: 35, minutes: 41, bytes: 38400000, labels: ['spotkanie'], added: { at: '2026-12-03', by: 'ak' }, coverage: 0,
      summary: 'Nagranie przeglądu sprintu 49; trwa transkrypcja.' }),
    item('d-plan250', 'Plan wydania 2.5.0.docx', 'docx', 'przetwarzanie', { from: 'przesłany plik', stage: 'graf', progress: 82, pages: 14, bytes: 340000, chunks: 44, labels: ['2.5', 'wydanie'], added: { at: '2026-12-03', by: 'kd' },
      summary: 'Plan wydania 2.5.0: bramki, harmonogram rc.2 i kryteria wyjścia rundy testów. Trwa budowa grafu.' }),
    item('d-chlog', 'Changelog 2.5.0 - szkic', 'note', 'przetwarzanie', { from: 'Notatki · Karolina Dąbrowska', stage: 'fragmenty', progress: 40, bytes: 18000, labels: ['2.5', 'wydanie'], added: { at: '2026-12-03', by: 'kd' },
      summary: 'Szkic changelogu 2.5.0 w wariancie użytkownika; trwa dzielenie na fragmenty.' }),
    item('d-shots', 'Zrzuty - Góra szafy.png', 'image', 'czeka', { from: 'przesłany plik', bytes: 2400000, labels: ['oms'], added: { at: '2026-12-03', by: 'tl' }, summary: 'Zrzut nakładki Góra szafy z kafelkami mocy; czeka w kolejce.' }),
    item('d-regmatrix', 'Matryca testów regresji 2.5.xlsx', 'xlsx', 'czeka', { from: 'przesłany plik', bytes: 512000, labels: ['testy', '2.5'], added: { at: '2026-12-03', by: 'ew' }, summary: 'Matryca przypadków regresji dla rundy 2.5.0-rc.2; czeka w kolejce.' }),
    item('d-migr', 'Instrukcja migracji 2.4 do 2.5.pdf', 'pdf', 'czeka', { from: 'przesłany plik', pages: 22, bytes: 1900000, labels: ['2.5', 'dokumentacja'], added: { at: '2026-12-03', by: 'tl' }, summary: 'Instrukcja przejścia z 2.4 na 2.5 dla administratorów; czeka w kolejce.' }),
    item('d-apiv3', 'api-raportow-v3.yaml', 'api', 'czeka', { from: 'nextapp/api/reports-v3.yaml · NA-213 @ 51c0e2a', endpoints: 12, bytes: 88000, labels: ['api'], added: { at: '2026-12-03', by: 'pz' }, summary: 'Specyfikacja API raportów v3 z gałęzi NA-213; czeka w kolejce.' }),
    item('d-repodocs', 'nextapp-docs', 'repo', 'przetwarzanie', { from: 'gitlab.solutio.pl/dcim/nextapp-docs · main @ 9d41a07', stage: 'odczyt', progress: 12, files: 286, bytes: 21000000, labels: ['dokumentacja', 'kod'], added: { at: '2026-12-03', by: 'jw' },
      changed: { at: '2026-12-03T10:22', text: 'synchronizacja w toku', schedule: 'po każdym push (webhook grupy)' }, branch: 'main', commit: '9d41a07', summary: 'Repozytorium dokumentacji NextApp (GitLab); pierwsza synchronizacja w toku.' }),
    // 3 errors with one-sentence reasons and a fix action
    item('d-err-price', 'Cennik usług serwisowych 2026.xlsx', 'xlsx', 'blad', { from: 'przesłany plik', bytes: 154000, labels: ['umowa'], added: { at: '2026-12-02', by: 'ak' },
      error: { text: 'Plik jest zabezpieczony hasłem.', action: 'Podaj hasło', icon: 'key' }, summary: 'Nie odczytano: plik zabezpieczony hasłem.' }),
    item('d-err-wiki', 'wiki.solutio.pl/nextapp', 'web', 'blad', { from: 'https://wiki.solutio.pl/nextapp', bytes: 0, labels: ['dokumentacja'], added: { at: '2026-11-30', by: 'tl' },
      error: { text: 'Strona wymaga logowania (odpowiedź 401).', action: 'Dodaj logowanie', icon: 'lock' }, summary: 'Nie pobrano: strona wymaga logowania.' }),
    item('d-err-scan', 'Protokół odbioru 2.4 - skan.pdf', 'scan', 'blad', { from: 'przesłany plik', pages: 9, bytes: 7800000, labels: ['energetyka'], added: { at: '2026-12-01', by: 'rk' },
      error: { text: 'Rozpoznawanie tekstu przerwane: strona 7 jest uszkodzona.', action: 'Pomiń stronę 7', icon: 'refresh' }, summary: 'Rozpoznano 6 z 9 stron; strona 7 uszkodzona.' }),
    // 2 skipped (formats without text)
    item('d-dwg', 'schemat-szafy.dwg', 'file', 'pominiete', { from: 'przesłany plik', ext: 'DWG', bytes: 5600000, labels: ['oms'], added: { at: '2026-11-21', by: 'tl' }, skipReason: 'rysunek bez tekstu', summary: 'Pominięte: rysunek bez tekstu.' }),
    item('d-fw', 'firmware-pdu-3.2.bin', 'file', 'pominiete', { from: 'przesłany plik', ext: 'BIN', bytes: 18200000, labels: [], added: { at: '2026-11-08', by: 'jw' }, skipReason: 'plik binarny bez tekstu', summary: 'Pominięte: plik binarny bez tekstu.' })
  ];
  var zipChildren = [
    ['Instrukcja administratora 2.1.pdf', 'pdf', 96], ['Instrukcja użytkownika 2.1.pdf', 'pdf', 148], ['Architektura 2.x.docx', 'docx', 38], ['Słownik pojęć DCIM.docx', 'docx', 12],
    ['Procedura aktualizacji 2.0 do 2.1.pdf', 'pdf', 18], ['Macierz uprawnień 2023.xlsx', 'xlsx', 0], ['Diagram wdrożenia.png', 'image', 0], ['Wymagania niefunkcjonalne 2023.docx', 'docx', 24],
    ['Plan testów 2.1.xlsx', 'xlsx', 0], ['Notatki ze szkolenia 2023.docx', 'docx', 16], ['Konfiguracja OPC - przykłady.pdf', 'pdf', 30], ['Raport wydajności 2.1.pdf', 'pdf', 21]
  ].map(function (z, i) {
    var r = rng(900 + i);
    return item('d-zip-' + (i + 1), z[0], z[1], i === 4 ? 'nieaktualne' : 'gotowe', { from: 'z archiwum dokumentacja-2023.zip', archive: 'd-zip', pages: z[2] || undefined, bytes: Math.round((z[2] || 3) * 180000 + r() * 900000),
      chunks: Math.round((z[2] || 4) * 3.1 + 6), labels: ['archiwum', '2.1'], added: { at: '2026-11-05', by: 'auto' }, cited: Math.floor(r() * 3),
      summary: z[0].replace(/\.\w+$/, '') + ' z dokumentacji wersji 2.1 (2023). ' + (i === 4 ? 'Nowsza wersja dokumentu jest w Instrukcji migracji; element czeka na odświeżenie.' : 'Przydatne jako tło historyczne przy pytaniach o starsze instalacje.') });
  });

  // Generator: the remaining ready elements of NextApp, deterministic (seed 49)
  var GEN_KINDS = [
    { type: 'docx', names: ['Analiza zmian - {m}', 'Projekt techniczny - {m}', 'Opis konfiguracji - {m}', 'Wymagania - {m} 2.5', 'Procedura serwisowa - {m}'], pages: [6, 40], sum: ['Dokument opisuje {m} w wersji 2.5: zakres zmian, ograniczenia i zależności od innych modułów.', 'Opis rozwiązania dla modułu {m}, uzgodniony na przeglądzie architektury.'] },
    { type: 'pdf', names: ['Raport testów 2.4.3 - {m}', 'Raport testów 2.5.0-rc.1 - {m}', 'Instrukcja - {m}', 'Protokół przeglądu - {m}'], pages: [8, 90], sum: ['Raport z wynikami przypadków testowych modułu {m}; wszystkie błędy krytyczne zamknięte.', 'Instrukcja krok po kroku dla modułu {m}, wersja dla administratorów.'] },
    { type: 'xlsx', names: ['Lista kontrolna - {m}', 'Mapowanie pól - {m}', 'Przypadki testowe - {m}'], pages: null, sum: ['Arkusz z listą kontrolną modułu {m} i stanem każdego punktu.', 'Mapowanie pól między systemem źródłowym a modułem {m}.'] },
    { type: 'pptx', names: ['Prezentacja dla klienta - {m}', 'Demo sprintu - {m}'], pages: [10, 36], sum: ['Prezentacja pokazująca nowe możliwości modułu {m} dla klientów.'] },
    { type: 'image', names: ['Zrzut ekranu - {m} {n}', 'Diagram - {m} {n}'], pages: null, sum: ['Zrzut ekranu modułu {m} użyty w dokumentacji.'] },
    { type: 'note', names: ['Notatka - decyzje {m}', 'Notatka - pytania klientów o {m}', 'Notatka - daily {n}'], pages: null, sum: ['Notatka zespołu z ustaleniami dotyczącymi modułu {m}.'] },
    { type: 'audio', names: ['Nagranie - szkolenie {m}.mp4'], pages: null, sum: ['Nagranie szkolenia z modułu {m} z transkrypcją lokalną.'] }
  ];
  var MOD_SHORT = ['Uprawnienia i hasła', 'Widok szafy', 'Import OPC', 'Procedury zmiany', 'Integracja SDP', 'Dashboard EMI', 'API raportów'];
  var EXT = { docx: '.docx', pdf: '.pdf', xlsx: '.xlsx', pptx: '.pptx', image: '.png', note: '', audio: '' };
  var ADDERS = ['ak', 'mn', 'pz', 'ew', 'tl', 'kd', 'jw', 'ps'];
  function genItems(count) {
    var r = rng(49), out = [], seen = {}, guard = 0;
    while (out.length < count && guard++ < 5000) {
      var kind = GEN_KINDS[Math.floor(r() * GEN_KINDS.length)];
      if (kind.type === 'audio' && out.filter(function (x) { return x.type === 'audio'; }).length >= 3) continue;
      var m = pick(r, MOD_SHORT), n = 1 + Math.floor(r() * 9);
      var name = pick(r, kind.names).replace('{m}', m).replace('{n}', String(n)) + EXT[kind.type];
      if (seen[name]) continue;
      seen[name] = 1;
      var day = 1 + Math.floor(r() * 170), d = new Date(Date.UTC(2026, 5, 1) + day * 86400000);
      var at = d.toISOString().slice(0, 10);
      var pages = kind.pages ? kind.pages[0] + Math.floor(r() * (kind.pages[1] - kind.pages[0])) : undefined;
      var bytes = kind.type === 'audio' ? 140e6 + Math.floor(r() * 160e6) : kind.type === 'pptx' ? 4e6 + Math.floor(r() * 14e6) : kind.type === 'image' ? 4e5 + Math.floor(r() * 2.2e6) : kind.type === 'note' ? 4000 + Math.floor(r() * 30000) : (pages || 4) * (60000 + Math.floor(r() * 90000));
      var idx = out.length, state = idx % 23 === 5 ? 'bez-grafu' : idx === 37 ? 'nieaktualne' : 'gotowe';
      var labels = [m.toLowerCase().split(' ')[0]];
      if (/2\.5/.test(name)) labels.push('2.5');
      if (kind.type === 'pdf' && /Raport testów/.test(name)) labels.push('testy');
      out.push(item('g-' + (idx + 1), name, kind.type, state, {
        from: kind.type === 'note' ? 'Notatki · ' + { ak: 'Anna Kowalska', mn: 'Marek Nowak', pz: 'Piotr Zieliński', ew: 'Ewa Wiśniewska', tl: 'Tomasz Lewandowski', kd: 'Karolina Dąbrowska', jw: 'Jan Wójcik', ps: 'Paweł Szymański' }[ADDERS[idx % 8]] : 'przesłany plik',
        pages: pages, minutes: kind.type === 'audio' ? 30 + Math.floor(r() * 60) : undefined, bytes: bytes,
        chunks: Math.max(3, Math.round((pages || 3) * (2.6 + r() * 1.4))), labels: labels, conf: r() < 0.05, added: { at: at, by: ADDERS[idx % 8] },
        changed: state === 'nieaktualne' ? { at: '2026-12-02T09:00', text: 'źródło zmienione 02.12', schedule: 'czeka na odświeżenie' } : null,
        cited: Math.floor(r() * r() * 9), coverage: 100, summary: pick(r, kind.sum).replace(/\{m\}/g, m), generated: true
      }));
    }
    return out;
  }
  var DATA_TOTAL = 186, DATA_BYTES = 1.42e9;
  var nextappItems = manualItems.slice(0, 11).concat([manualItems[11]], zipChildren, manualItems.slice(12));
  nextappItems = nextappItems.concat(genItems(DATA_TOTAL - nextappItems.length));
  // The main repository takes the remainder, so the whole set adds up to 1,4 GB
  (function () {
    var rest = nextappItems.reduce(function (s, it) { return it.id === 'd-repo' ? s : s + it.bytes; }, 0);
    nextappItems.filter(function (it) { return it.id === 'd-repo'; })[0].bytes = Math.max(120e6, DATA_BYTES - rest);
  })();
  // Order: newest first, as the table opens
  nextappItems.sort(function (a, b) { return a.added.at < b.added.at ? 1 : a.added.at > b.added.at ? -1 : 0; });

  // Przetargi 2026 (knowledge base): 64 ready elements
  function genTenderItems() {
    var tenders = ['Gdańsk - DCIM dla szpitala', 'Kraków - monitoring serwerowni', 'Poznań - system zarządzania infrastrukturą', 'Lublin - centrum danych uczelni', 'Wrocław - modernizacja serwerowni', 'Katowice - DCIM dla operatora', 'Rzeszów - pomiary energii', 'Łódź - ewidencja szaf'];
    var docs = [['OPZ', 'pdf', 'Opis przedmiotu zamówienia: wymagania funkcjonalne, liczba szaf i punktów pomiarowych, termin wdrożenia.'], ['SWZ', 'pdf', 'Specyfikacja warunków zamówienia: kryteria oceny ofert (cena 60%, funkcjonalność 40%), wadium i terminy.'],
      ['Formularz ofertowy', 'docx', 'Formularz ofertowy z cenami jednostkowymi licencji i wdrożenia.'], ['Pytania i odpowiedzi', 'pdf', 'Odpowiedzi zamawiającego na pytania wykonawców, w tym o integrację z systemem zgłoszeń.'],
      ['Kalkulacja kosztów', 'xlsx', 'Kalkulacja kosztów wdrożenia, licencji i utrzymania na 3 lata.'], ['Notatka z analizy', 'note', 'Notatka z analizy wymagań i ryzyk przetargu.'], ['Wzór umowy', 'docx', 'Wzór umowy z karami umownymi i SLA.'], ['Oferta archiwalna', 'pdf', 'Oferta złożona w poprzedniej edycji przetargu, wraz z wynikiem oceny.']];
    var out = [], r = rng(2026);
    tenders.forEach(function (t, ti) {
      docs.forEach(function (d, di) {
        var idx = out.length, pages = d[1] === 'pdf' ? 6 + Math.floor(r() * 60) : d[1] === 'docx' ? 3 + Math.floor(r() * 20) : undefined;
        out.push(item('t-' + (idx + 1), d[0] + ' - ' + t + (d[1] === 'note' ? '' : '.' + d[1]), d[1], idx % 19 === 7 ? 'bez-grafu' : 'gotowe', {
          project: 'przetargi', from: d[1] === 'note' ? 'Notatki · Magdalena Kamińska' : 'przesłany plik', pages: pages, bytes: (pages || 2) * (50000 + Math.floor(r() * 80000)),
          chunks: Math.max(3, Math.round((pages || 3) * 2.8)), labels: ['przetarg', t.split(' - ')[0].toLowerCase()], conf: d[0] === 'Kalkulacja kosztów',
          added: { at: '2026-' + pad(2 + ti) + '-' + pad(3 + di * 2), by: ['mk', 'ak', 'tl'][di % 3] }, cited: Math.floor(r() * 6), summary: d[2] + ' Przetarg: ' + t + '.'
        }));
      });
    });
    return out;
  }
  var tenderItems = genTenderItems();
  tenderItems.sort(function (a, b) { return a.added.at < b.added.at ? 1 : a.added.at > b.added.at ? -1 : 0; });
  // Other projects: a small deterministic set made on first use
  var otherItems = {};
  // handovers from Sprzedaż (functions further down); WD took its deal before S02 existed
  var handovers = { wd: { project: 'wd', deal: 'en-wdrozenie', offer: null, version: null, at: '2026-09-02T09:20', from: 'kw', pm: 'ak', revenue: 380000, days: 0, solution: [], lines: [], reqs: [], docs: [], people: ['person:grabowski', 'person:pawlak'], terms: [['Go-live', '12.01.2027']], note: '',
    stages: [{ id: 'e1', name: 'Odbiór środowiska testowego', date: '2026-11-18', pct: 30 }, { id: 'e2', name: 'Szkolenia administratorów', date: '2026-12-18', pct: 20 }, { id: 'e3', name: 'Go-live', date: '2027-01-15', pct: 50 }], insight: { team: 'brak', people: { ak: 'budzet', kw: 'pelny' } } } };
  // documents that came with the deal are the same files, not copies
  function handedItems(pid) {
    var h = handovers[pid]; if (!h) return [];
    return h.docs.map(function (d, i) { var ext = (d.name.match(/\.(\w+)$/) || [])[1] || 'note', kind = ext === 'pdf' || ext === 'docx' || ext === 'xlsx' ? ext : 'note';
      return item(pid + '-h' + (i + 1), d.name, kind, 'gotowe', { project: pid, from: 'szansa', bytes: 240000 + i * 91000, chunks: 12 + i * 7, labels: ['ze sprzedaży'], added: { at: (d.at || h.at).slice(0, 10), by: h.from }, cited: 0, summary: 'Dokument z szansy, przekazany do projektu.' }); });
  }
  function genProjectItems(pid) {
    var p = projectById[pid];
    // a project created in this session (P35) starts with no data: its Dane screen shows the empty state, not sample files
    if (!p || p.isNew) return handedItems(pid);
    var r = rng(pid.length * 131 + pid.charCodeAt(0)), names = p.template === 'produkt'
      ? [['tentaflow', 'repo'], ['tentaflow-docs', 'repo'], ['Architektura przepływów 0.4.docx', 'docx'], ['Plan wydania 0.4.0-beta.2.docx', 'docx'], ['Notatka - mesh i parowanie węzłów', 'note'], ['Specyfikacja API OpenAI-compatible.yaml', 'api'], ['Raport testów 0.4.0-beta.1.pdf', 'pdf'], ['Przegląd agentów - nagranie.m4a', 'audio']]
      : p.template === 'ml'
      ? [['Zbiór pomiarów zasilania 2025.csv', 'file'], ['Opis cech modelu.docx', 'docx'], ['Wyniki treningu v2.pdf', 'pdf'], ['Notatka - progi alarmów', 'note'], ['Etykiety anomalii.xlsx', 'xlsx'], ['Raport walidacji v2.pdf', 'pdf']]
      : [['Umowa ' + (p.contract || '') + '.pdf', 'pdf'], ['Protokół odbioru.pdf', 'pdf'], ['Konfiguracja instalacji.docx', 'docx'], ['Lista kontaktów.xlsx', 'xlsx'], ['Notatka - spotkanie statusowe', 'note'], ['Logi serwera aplikacji.zip', 'archive'], ['Harmonogram.xlsx', 'xlsx'], ['Instrukcja stanowiskowa.pdf', 'pdf'], ['Zrzut - widok szafy.png', 'image'], ['Notatka - eskalacje', 'note']];
    return names.map(function (n, i) {
      return item(pid + '-' + (i + 1), n[0], n[1], 'gotowe', { project: pid, from: n[1] === 'note' ? 'Notatki' : 'przesłany plik', bytes: 80000 + Math.floor(r() * 4e6), chunks: 6 + Math.floor(r() * 80), labels: [p.key ? p.key.toLowerCase() : 'ml'],
        added: { at: '2026-11-' + pad(2 + i * 2), by: p.pm }, cited: Math.floor(r() * 4), summary: n[0].replace(/\.\w+$/, '') + ' w projekcie ' + p.name + '.' });
    }).concat(handedItems(pid));
  }

  // =============================================================================
  // Roadmap, deployment, commitments, risks, CRA, tests, environments, git integrations, inbox
  // =============================================================================
  var roadmap = {
    themes: [{ id: 'energia', label: 'Pomiary i energia' }, { id: 'integracje', label: 'Integracje' }, { id: 'bezp', label: 'Bezpieczeństwo i zgodność' }, { id: 'wydajnosc', label: 'Wydajność' }],
    items: [
      { id: 'rm-kafelki', theme: 'energia', horizon: 'teraz', release: '2.5', title: 'Kafelki mocy na nakładce Góra szafy', task: 'NA-228', progress: 0.8 },
      { id: 'rm-opc', theme: 'wydajnosc', horizon: 'teraz', release: '2.5', title: 'Wydajność importu OPC', task: 'NA-210', progress: 0.7 },
      { id: 'rm-cra', theme: 'bezp', horizon: 'teraz', release: '2.5', title: 'Zgodność CRA', task: 'NA-211', progress: 0.6 },
      { id: 'rm-pdf', theme: 'integracje', horizon: 'nastepnie', release: '2.6', title: 'Eksport raportu SLA do PDF', task: 'NA-235', commitment: 'c-pdf', progress: 0 },
      { id: 'rm-sso', theme: 'bezp', horizon: 'nastepnie', release: '2.6', title: 'SSO Entra ID', commitment: 'c-sso', progress: 0 },
      { id: 'rm-sdp', theme: 'integracje', horizon: 'nastepnie', release: '2.6', title: 'Integracja SDP v2', task: 'NA-214', progress: 0.05 },
      { id: 'rm-ml', theme: 'energia', horizon: 'pozniej', release: null, title: 'Prognozy zużycia energii (ML)', progress: 0 },
      { id: 'rm-mobile', theme: 'integracje', horizon: 'pozniej', release: null, title: 'Aplikacja mobilna', progress: 0 }
    ],
    horizons: [{ id: 'teraz', label: 'Teraz', sub: '2.5, Q4 2026' }, { id: 'nastepnie', label: 'Następnie', sub: '2.6, Q1 2027' }, { id: 'pozniej', label: 'Później', sub: '' }]
  };
  // TentaFlow roadmap (line 0.4, beta channel): platform themes, no commitments to clients
  var roadmapTf = {
    themes: [{ id: 'platforma', label: 'Platforma i aplikacje' }, { id: 'bezp', label: 'Bezpieczeństwo i zgodność' }, { id: 'ai', label: 'Agenci i przepływy' }],
    horizons: [{ id: 'teraz', label: 'Teraz', sub: '0.4, Q4 2026' }, { id: 'nastepnie', label: 'Następnie', sub: '0.5, Q1 2027' }, { id: 'pozniej', label: 'Później', sub: '' }],
    items: [
      { id: 'tf-kontakty', theme: 'platforma', horizon: 'teraz', release: '0.4', title: 'Kontakty w core (firmy i osoby dla Projektów)', progress: 0.55, from: '2026-11-02', to: '2026-12-17', tasks: ['TF-139', 'TF-140'] },
      { id: 'tf-psirt', theme: 'bezp', horizon: 'teraz', release: '0.4', title: 'PSIRT i CRA w Projektach (zegary art. 14)', progress: 0.4, from: '2026-11-16', to: '2026-12-17', tasks: ['TF-137', 'TF-145'] },
      { id: 'tf-notatki', theme: 'ai', horizon: 'nastepnie', release: '0.5', title: 'Notatki 2.0 (graf notatek, wyszukiwanie hybrydowe)', progress: 0.1, from: '2027-01-04', to: '2027-03-12', tasks: ['TF-142'] }
    ]
  };
  // the roadmap of the R&D project "Prognozy zużycia energii": research stages, no versions, no commitments to clients
  var roadmapRd = {
    themes: [{ id: 'dane', label: 'Dane pomiarowe' }, { id: 'modele', label: 'Modele prognozy' }],
    horizons: [{ id: 'teraz', label: 'Teraz', sub: 'Q4 2026' }, { id: 'nastepnie', label: 'Następnie', sub: 'Q1 2027' }, { id: 'pozniej', label: 'Później', sub: '' }],
    items: [
      { id: 'rd-dane', theme: 'dane', horizon: 'teraz', release: null, title: 'Zbiór pomiarów zużycia z trzech serwerowni (12 miesięcy)', progress: 0.6, from: '2026-11-02', to: '2026-12-18', tasks: [] },
      { id: 'rd-modele', theme: 'modele', horizon: 'teraz', release: null, title: 'Porównanie modeli: ARIMA, gradient boosting, LSTM', progress: 0.3, from: '2026-11-16', to: '2026-12-18', tasks: [] },
      { id: 'rd-pilot', theme: 'modele', horizon: 'nastepnie', release: null, title: 'Pilotaż prognozy w pulpicie EMI (z zespołem NextApp)', progress: 0, from: '2027-01-11', to: '2027-03-26', tasks: [] }
    ]
  };
  var commitments = [
    { id: 'c-pdf', kind: 'commitment', client: 'energetyka', title: 'Eksport raportu SLA do PDF', task: 'NA-235', due: '2027-03-31', state: 'zaplanowane w 2.6', risk: 'ok' },
    { id: 'c-sso', kind: 'commitment', client: 'szpital', title: 'SSO Entra ID', due: '2027-02-26', state: 'zaplanowane w 2.6', risk: 'warn', note: 'start prac dopiero w sprincie 52' },
    { id: 'c-72h', kind: 'commitment', client: 'szpital', title: 'Poprawka podatności krytycznej w 72 h', due: null, state: 'zobowiązanie umowne', risk: 'ok' }
  ];
  var deployment = {
    project: 'wd', streams: ['Infrastruktura', 'Migracja danych', 'Integracje', 'Szkolenia', 'Odbiory'],
    milestones: [
      { id: 'ms-test', kind: 'milestone', title: 'Odbiór środowiska testowego', date: '2026-11-17', state: 'dotrzymany' },
      { id: 'ms-train', kind: 'milestone', title: 'Szkolenia administratorów', date: '2026-12-08', state: 'zaplanowany' },
      { id: 'ms-golive', kind: 'milestone', title: 'Go-live', date: '2027-01-12', state: 'zaplanowany', requires: 'NextApp 2.5.0 (15.12)' }
    ],
    delay: { stream: 'Migracja danych', days: 3, cause: 'klient: brak dostępu do bazy źródłowej' }
  };
  var risks = [
    { id: 'r-ec118', kind: 'risk', level: 'high', title: 'Poprawka EC-118 w 2.4.4 (10.12) po terminie rozwiązania 08.12', ref: 'ticket:EC-118', owner: 'ak' },
    { id: 'r-gate', kind: 'risk', level: 'high', title: 'Bramka bezpieczeństwa 2.5.0 czeka na decyzję w sprawie F-1042', ref: 'finding:F-1042', owner: 'jm' },
    { id: 'r-migr', kind: 'risk', level: 'medium', title: 'Migracja danych WD opóźniona o 3 dni rob. (klient: brak dostępu do bazy źródłowej)', ref: 'project:wd', owner: 'ak' },
    { id: 'r-23', kind: 'risk', level: 'medium', title: 'Linia 2.3 kończy wsparcie za 28 dni, Wodociągi zostają na 2.3.9', ref: 'release:2.3.10', owner: 'kd' }
  ];
  var annex = [
    ['I(2)(a)', 'Brak znanych podatności wykorzystywalnych w chwili wydania', 'ok'], ['I(2)(b)', 'Bezpieczna konfiguracja domyślna', 'ok'], ['I(2)(c)', 'Automatyczne aktualizacje bezpieczeństwa domyślnie włączone z możliwością rezygnacji', 'brak'],
    ['I(2)(d)', 'Ochrona przed nieuprawnionym dostępem', 'czesciowo'], ['I(2)(e)', 'Poufność przechowywanych i przesyłanych danych', 'ok'], ['I(2)(f)', 'Integralność danych i poleceń', 'ok'],
    ['I(2)(g)', 'Minimalizacja danych', 'ok'], ['I(2)(h)', 'Dostępność funkcji podstawowych', 'ok'], ['I(2)(i)', 'Ograniczenie wpływu na inne urządzenia i sieci', 'ok'],
    ['I(2)(j)', 'Ograniczenie powierzchni ataku', 'czesciowo'], ['I(2)(k)', 'Ograniczenie skutków incydentu', 'ok'], ['I(2)(l)', 'Rejestrowanie i monitorowanie zdarzeń bezpieczeństwa', 'czesciowo'],
    ['I(2)(m)', 'Bezpieczne trwałe usunięcie danych użytkownika', 'brak'], ['II(1)', 'Identyfikacja komponentów i SBOM', 'ok'], ['II(2)', 'Usuwanie podatności bez zwłoki', 'ok'],
    ['II(3)', 'Regularne testy i przeglądy bezpieczeństwa', 'czesciowo'], ['II(4)', 'Publikacja informacji o naprawionych podatnościach', 'ok'], ['II(5)', 'Polityka skoordynowanego ujawniania', 'ok'],
    ['II(6)', 'Wymiana informacji o podatnościach', 'ok'], ['II(7)', 'Bezpieczna dystrybucja aktualizacji', 'ok'], ['II(8)', 'Aktualizacje bezpieczeństwa bez opóźnień i bezpłatnie', 'ok']
  ].map(function (a) { return { id: a[0], text: a[1], state: a[2], task: a[0] === 'I(2)(c)' ? 'NA-234' : a[0] === 'I(2)(m)' ? 'NA-236' : null }; });
  var cra = {
    category: 'produkt domyślny', procedure: 'moduł A (kontrola wewnętrzna)', reviewed: '2026-11-14', support: '5 lat od wydania linii', contact: 'security@solutio.pl', securityTxt: 'https://nextapp.solutio.pl/.well-known/security.txt',
    csirt: 'CSIRT NASK (CERT Polska)', annex: annex, docs: { total: 9, ready: 6 },
    ssdlc: [{ id: 'wymagania', label: 'Wymagania', state: 'ok' }, { id: 'projekt', label: 'Projekt', state: 'ok' }, { id: 'implementacja', label: 'Implementacja', state: 'ok' },
      { id: 'weryfikacja', label: 'Weryfikacja', state: 'w-toku', note: 'pentest 2.5: 07-11.12, SecureLab' }, { id: 'wydanie', label: 'Wydanie', state: 'czeka' }, { id: 'utrzymanie', label: 'Utrzymanie', state: 'trwa' }],
    samm: { value: '1,8', target: '2,2', year: 2026 }
  };
  var envs = [
    { id: 'test-2.5.0-rc2', kind: 'env', title: 'test-2.5.0-rc2', url: 'https://test-250-rc2.nextapp.solutio.pl', version: '2.5.0-rc.2', ttl: '2026-12-22', ttlNote: 'po wydaniu 2.5.0', owner: 'kd', node: 'atlas', accounts: [['admin', 'test.admin'], ['operator', 'test.operator'], ['audytor', 'test.audytor'], ['operator klienta', 'test.operator-klienta']], accountNote: 'konta ról NextApp na środowisku testowym; operator klienta to rola wewnątrz NextApp, nie konto klienta w TentaFlow' },
    { id: 'review-na-228', kind: 'env', title: 'review-na-228', url: 'https://na-228.review.nextapp.solutio.pl', version: 'NA-228 @ e41b9c2', accounts: [['admin', 'review.admin']] },
    { id: 'test-wd-dcim', kind: 'env', title: 'test-wd-dcim', url: 'https://dcim-test.energetyka-centrum.pl', version: '2.5.0-rc.2 (u klienta)', project: 'wd', ttl: '2027-01-15', accounts: [['admin', 'wd.admin'], ['operator', 'wd.operator']], accountNote: 'środowisko testowe wdrożenia DCIM u Energetyki (UAT)' },
    { id: 'tf-beta', kind: 'env', title: 'tf-beta', url: 'https://beta.tentaflow.solutio.pl', version: '0.4.0-beta.2-rc', project: 'tentaflow', ttl: '2026-12-31', accounts: [['admin', 'tf.admin'], ['uzytkownik', 'tf.user']], accountNote: 'instalacja testowa kanału beta' },
    { id: 'test-2.4.4', kind: 'env', title: 'test-2.4.4', url: 'https://test-244.nextapp.solutio.pl', version: '2.4.4-rc.1 (przygotowanie)', accounts: [['admin', 'test.admin']] }
  ];
  var testRounds = [
    { id: 'tr-04b2', kind: 'round', product: 'tentaflow', title: 'Runda 0.4.0-beta.2', release: '0.4.0-beta.2', env: 'tf-beta', lead: 'kd', total: 48, passed: 30, failed: 1, blocked: 0, retest: 1, todo: 16, exit: 'brak otwartych błędów krytycznych, testy e2e zielone' },
    { id: 'tr-250rc2', kind: 'round', title: 'Runda 2.5.0-rc.2', release: '2.5.0', env: 'test-2.5.0-rc2', lead: 'ew', total: 214, passed: 138, failed: 6, blocked: 3, retest: 4, todo: 63, exit: 'wszystkie P1 zdane, brak otwartych błędów krytycznych' },
    { id: 'tr-244', kind: 'round', title: 'Runda 2.4.4', release: '2.4.4', env: 'test-2.4.4', lead: 'kd', total: 86, passed: 0, failed: 0, blocked: 0, retest: 0, todo: 86, exit: 'regresja importu OPC i raportów', planned: '2026-12-07' }
  ];
  var verifyQueue = [
    { id: 'v-1', task: 'NA-233', source: 'Agent eksplorator', occurrences: 3, at: '2026-12-03T07:12' },
    { id: 'v-2', title: 'Brak etykiety pola „Strefa” w filtrze urządzeń', source: 'Agent testujący', occurrences: 1, at: '2026-12-03T06:40', similar: 'NA-229' },
    { id: 'v-3', title: 'Przekroczony czas odpowiedzi /api/v3/reports (p95 2,4 s)', source: 'test wydajności nocny', occurrences: 4, at: '2026-12-03T03:05' }
  ];
  var git = {
    // SBOM and vulnerability data never come from the provider: our own security services produce them (see securityServices)
    gitlab: { host: 'gitlab.solutio.pl', plan: 'Premium', linked: 9, accounts: 11, has: ['webhooki projektu i grupy', 'approval rules', 'commit status'] },
    github: { app: 'TentaFlow Solutio', org: 'tentaflow', repos: ['tentaflow', 'tentaflow-docs'], linked: 3, accounts: 5 },
    lastDelivery: '2026-12-03T10:29', failed: [{ at: '2026-12-03T09:12', redelivered: true }]
  };
  function ticketByKey0(k) { return tickets.filter(function (t) { return t.key === k; })[0]; }
  var inbox = [
    { id: 'n1', unread: true, at: '2026-12-03T10:11', icon: 'gauge', text: 'EC-121 (P1): reakcja dotrzymana przez Roberta Krawczyka, obejście do 13:58', ref: 'ticket:EC-121' },
    { id: 'n2', unread: true, at: '2026-12-03T09:31', icon: 'alert', text: 'EC-118: rozwiązanie zużyło ' + Math.round(clock(ticketByKey0('EC-118').clocks.resolve).used * 100) + '% czasu, a poprawka trafi do 2.4.4 (10.12), po terminie ' + fmtDate(ticketByKey0('EC-118').clocks.resolve.due), ref: 'ticket:EC-118' },
    { id: 'n3', unread: true, at: ticketByKey0('WM-40').clocks.resolve.due, icon: 'x-circle', text: 'WM-40: przekroczony termin rozwiązania, e-mail eskalacyjny do Wodociągów wysłany', ref: 'ticket:WM-40' },
    { id: 'n4', unread: false, at: '2026-12-02T16:05', icon: 'shield', text: 'SEC-2026-014: wczesne ostrzeżenie wysłane do ENISA (SRP-26-PL-00871)', ref: 'psirt:SEC-2026-014' },
    { id: 'n5', unread: false, at: '2026-12-02T14:00', icon: 'pause', text: 'EC-119: pauza - czeka na klienta (logi z serwera aplikacji)', ref: 'ticket:EC-119' },
    { id: 'n6', unread: false, at: '2026-12-01T15:20', icon: 'check-circle', text: 'EC-118: obejście dostarczone (import w paczkach po 50 tys.)', ref: 'ticket:EC-118' }
  ];

  // =============================================================================
  // "Moja praca" by function (założenia, section 14): "Na dziś" (at most 5) and the queues under it
  // =============================================================================
  var work = {
    pm: { who: 'ak', label: 'PM', today: [
      { ref: 'ticket:EC-118', why: 'Rozwiązanie zagrożone: poprawka w 2.4.4 (10.12) po terminie 08.12', clock: 'resolve' },
      { ref: 'ticket:EC-121', why: 'P1 w terminie, Diagnoza u Piotra Zielińskiego', clock: 'workaround' },
      { ref: 'ticket:WM-40', why: 'Przekroczone: uzgodnij termin z Wodociągami', clock: 'resolve' },
      { ref: 'release:2.5.0', why: 'Bramka bezpieczeństwa czeka: F-1042 bez decyzji', due: '2026-12-15' },
      { ref: 'milestone:ms-train', why: 'Szkolenia administratorów Energetyki', due: '2026-12-08' }
    ], queues: [
      { id: 'sla', title: 'Zgłoszenia wymagające uwagi', icon: 'gauge', refs: tickets.filter(function (t) { return t.risk !== 'ok'; }).map(function (t) { return 'ticket:' + t.key; }), more: { label: 'Pulpit SLA', href: 'p15-sla.html' } },
      { id: 'risks', title: 'Ryzyka', icon: 'alert', refs: ['risk:r-ec118', 'risk:r-gate', 'risk:r-migr', 'risk:r-23'], more: { label: 'Rejestr ryzyk', href: 'p38-rytm.html?scene=ryzyka' } },
      { id: 'releases', title: 'Wydania i bramki', icon: 'rocket', refs: ['release:2.5.0', 'release:2.4.4', 'release:2.3.10'], more: { label: 'Wydania', href: 'p08-wydania.html' } },
      { id: 'roadmap', title: 'Roadmapa kontra realizacja', icon: 'roadmap', refs: ['roadmap:rm-kafelki', 'roadmap:rm-opc', 'roadmap:rm-cra'], more: { label: 'Roadmapa', href: 'p07-roadmapa.html' } },
      { id: 'commit', title: 'Zobowiązania wobec klientów', icon: 'flag', refs: ['commitment:c-pdf', 'commitment:c-sso', 'commitment:c-72h'] },
      { id: 'team', title: 'Obciążenie zespołu', icon: 'users', load: ['mn', 'pz', 'ps', 'ew', 'tl', 'kd', 'jw', 'jm', 'rk'], more: { label: 'Zasoby', href: 'p40-zasoby.html' } }
    ] },
    dev: { who: 'mn', label: 'Developer', today: [
      { ref: 'mr:mr-481', why: 'Review na Tobie: backport NA-231 do 2.4, pipeline zielony', due: '2026-12-04' },
      { ref: 'task:NA-220', why: 'Zamyka F-1039 (XSS w jQuery 3.7.0)', due: '2026-12-04' },
      { ref: 'mr:mr-479', why: 'Pipeline czerwony: e2e-tablica', due: '2026-12-04' },
      { ref: 'mr:mr-482', why: 'Review MR agenta programisty (NA-224)', due: '2026-12-08' },
      { ref: 'task:NA-228', why: 'Testy: 2 z 3 werdyktów, jeden do poprawy', due: '2026-12-04' }
    ], queues: [
      { id: 'mine', title: 'Moje zadania według kroku', icon: 'board', group: true, refs: ['task:NA-232', 'task:NA-228', 'task:NA-220'], more: { label: 'Tablica', href: 'p05-zadania.html' } },
      { id: 'review', title: 'Review na mnie', icon: 'git-pr', refs: ['mr:mr-481', 'mr:mr-482'] },
      { id: 'red', title: 'Moje MR z czerwonymi checkami', icon: 'x-circle', refs: ['mr:mr-479'] },
      { id: 'back', title: 'Błędy wracające z testów', icon: 'bug', refs: ['task:NA-228'], note: 'Runda 2: kafelek pokazuje kW zamiast kVA przy zasilaniu trójfazowym' },
      { id: 'envs', title: 'Środowiska podglądu', icon: 'server', refs: ['env:review-na-228', 'env:test-2.5.0-rc2'] }
    ] },
    tester: { who: 'ew', label: 'Tester', today: [
      { ref: 'task:NA-222', why: 'Retest po poprawce w 2.4.4', due: '2026-12-04' },
      { ref: 'task:NA-228', why: 'Trzeci werdykt po poprawce kafelków', due: '2026-12-04' },
      { ref: 'verify:v-1', why: 'Do weryfikacji: 3 wystąpienia od agenta eksploratora', due: '2026-12-04' },
      { ref: 'round:tr-250rc2', why: 'Runda 2.5.0-rc.2: 63 przypadki do wykonania', due: '2026-12-11' },
      { ref: 'round:tr-244', why: 'Przygotuj rundę 2.4.4 (start 07.12)', due: '2026-12-07' }
    ], queues: [
      { id: 'queue', title: 'Testy i retesty · runda 2.5.0-rc.2', icon: 'flask', refs: ['task:NA-222', 'task:NA-228', 'task:NA-224', 'task:NA-231'] },
      { id: 'rounds', title: 'Rundy wydań w toku', icon: 'rocket', refs: ['round:tr-250rc2', 'round:tr-244'], more: { label: 'Testy', href: 'p09-testy.html' } },
      { id: 'envs', title: 'Środowiska z kontami', icon: 'server', refs: ['env:test-2.5.0-rc2', 'env:test-2.4.4', 'env:review-na-228'] },
      { id: 'verify', title: 'Do weryfikacji od automatów', icon: 'bot', refs: ['verify:v-1', 'verify:v-2', 'verify:v-3'], more: { label: 'Kolejka weryfikacji', href: 'p09-testy.html?scene=weryfikacja' } }
    ] },
    security: { who: 'jm', label: 'Security / PSO', today: [
      { ref: 'psirt:SEC-2026-014', why: 'Zgłoszenie 72 h do ENISA', clock: 'report' },
      { ref: 'finding:F-1042', why: 'Decyzja VEX blokuje bramkę 2.5.0', due: '2026-12-04' },
      { ref: 'finding:F-1044', why: 'Usunięcie tokenu z historii repozytorium', due: '2026-12-10' },
      { ref: 'finding:F-1036', why: 'Propozycja VEX agenta do decyzji', due: '2026-12-09' },
      { ref: 'psirt:SEC-2026-015', why: 'Ocena zgłoszenia badacza', due: '2026-12-08' }
    ], queues: [
      { id: 'psirt', title: 'Sprawy PSIRT z zegarem CRA', icon: 'shield-alert', refs: ['psirt:SEC-2026-014', 'psirt:SEC-2026-015'], more: { label: 'PSIRT', href: 'p12-psirt.html?scene=lista' } },
      { id: 'vex', title: 'Propozycje VEX', icon: 'bot', refs: ['finding:F-1042', 'finding:F-1036'] },
      { id: 'triage', title: 'Znaleziska do triage', icon: 'shield', refs: ['finding:F-1044', 'finding:F-1040', 'finding:F-1039'], more: { label: 'Znaleziska', href: 'p10-podatnosci.html' } },
      { id: 'exceptions', title: 'Wyjątki wygasające', icon: 'hourglass', refs: ['finding:F-1031'] },
      { id: 'duties', title: 'Obowiązki', icon: 'calendar', refs: ['duty:final-014', 'duty:pentest', 'duty:samm'] }
    ] },
    release: { who: 'kd', label: 'Release Manager', today: [
      { ref: 'release:2.4.4', why: 'Changelog 2.4.4 do zatwierdzenia', due: '2026-12-10' },
      { ref: 'release:2.5.0', why: 'Bramka bezpieczeństwa czeka (F-1042)', due: '2026-12-15' },
      { ref: 'task:NA-231', why: 'Backport do 2.3: do zrobienia', due: '2026-12-04' },
      { ref: 'release:2.3.10', why: 'Wydanie bezpieczeństwa SEC-2026-014 dla linii 2.3', due: '2026-12-11' },
      { ref: 'install:i-wm-prod', why: 'Wodociągi: aktualizacja 2.3.9 → 2.3.10', due: '2026-12-14' }
    ], queues: [
      { id: 'releases', title: 'Wydania z bramkami', icon: 'rocket', refs: ['release:2.5.0', 'release:2.4.4', 'release:2.3.10'], more: { label: 'Wydania', href: 'p08-wydania.html' } },
      { id: 'backports', title: 'Backporty', icon: 'git-branch', backports: ['NA-231', 'NA-219'] },
      { id: 'changelogs', title: 'Changelogi do zatwierdzenia', icon: 'file-text', refs: ['release:2.4.4', 'release:2.5.0'] },
      { id: 'installs', title: 'Instalacje do aktualizacji', icon: 'server', refs: ['install:i-ec-prod', 'install:i-sw-prod', 'install:i-wm-prod'] }
    ] },
    koordynator: { who: 'rk', label: 'Koordynator zgłoszeń', today: [
      { ref: 'ticket:SW-18', why: 'Nowe: kwalifikacja i priorytet', clock: 'reaction' },
      { ref: 'ticket:WM-43', why: 'Nowe: kwalifikacja i priorytet', clock: 'reaction' },
      { ref: 'ticket:EC-121', why: 'P1: pilnuj obejścia', clock: 'workaround' },
      { ref: 'ticket:WM-40', why: 'Przekroczone: eskalacja do klienta wysłana', clock: 'resolve' },
      { ref: 'ticket:EC-119', why: 'Pauza od 02.12: przypomnij o logach', clock: 'resolve' }
    ], queues: [
      { id: 'new', title: 'Nowe do kwalifikacji', icon: 'inbox', refs: ['ticket:SW-18', 'ticket:WM-43'] },
      { id: 'reaction', title: 'Zegary reakcji', icon: 'timer', refs: ['ticket:EC-121', 'ticket:SW-18', 'ticket:WM-43', 'ticket:EC-120'], clock: 'reaction' },
      { id: 'pauses', title: 'Pauzy czekające na klienta', icon: 'pause', refs: ['ticket:EC-119'], more: { label: 'Pulpit SLA', href: 'p15-sla.html' } }
    ] }
  };
  var duties = [
    { id: 'final-014', kind: 'duty', title: 'Raport końcowy SEC-2026-014 do ENISA', due: '2026-12-16T18:30', ref: 'psirt:SEC-2026-014' },
    { id: 'pentest', kind: 'duty', title: 'Pentest 2.5 (SecureLab): konta czasowe i zakres', due: '2026-12-07', ref: null },
    { id: 'samm', kind: 'duty', title: 'Samoocena SAMM 2026: 1,8 przy celu 2,2', due: '2026-12-31', ref: null }
  ];

  // =============================================================================
  // Sprzedaż (its own application and central database; a project only links to a deal): deals, offer versions with the
  // calculation, activities (core service), the baseline budget and costs of WD (Rozliczenia). ONE source for wave 3 (P30-P34).
  // =============================================================================
  var deals = [
    { id: 'sz-bms', kind: 'deal', title: 'Szpital - moduł BMS 2027', company: 'company:szpital', project: null, stage: 'oferta', value: 509000, probability: 60, close: '2027-01-31', owner: 'kw',
      team: [['kw', 'Handlowiec'], ['ak', 'PM'], ['pz', 'Developer (presales)']], people: [['person:wieczorek', 'decydent'], ['person:sikora', 'influencer']], offers: ['sb-v1', 'sb-v2'],
      next: { what: 'Telefon: kiedy zarząd wybierze ofertę', due: '2026-12-07', type: 'call', ref: null } },
    { id: 'en-odnowienie', kind: 'deal', title: 'Energetyka - odnowienie UM-2025-031', company: 'company:energetyka', project: null, stage: 'kwalifikacja', value: 220000, valueNote: '220 000 zł/rok', probability: 40, close: '2027-03-31', owner: 'kw',
      team: [['kw', 'Handlowiec'], ['ak', 'PM']], people: [['person:pawlak', 'decydent'], ['person:zalewski', 'zakupy']], offers: [], signal: 'sygnał 90 dni przed końcem części wdrożeniowej',
      next: { what: 'Spotkanie: zakres odnowienia z A. Pawlak', due: '2026-12-10', ref: 'activity:a-en-meet' } },
    { id: 'wo-migracja', kind: 'deal', title: 'Wodociągi - migracja 2.3 → 2.4', company: 'company:wodociagi', project: null, stage: 'oferta', value: 64000, probability: 70, close: '2026-12-31', owner: 'kw',
      team: [['kw', 'Handlowiec'], ['ak', 'PM']], people: [['person:malinowski', 'decydent']], offers: ['wo-v1'], signal: 'koniec wsparcia linii 2.3 (31.12.2026)',
      next: { what: 'Telefon: termin migracji z K. Malinowskim', due: '2026-12-04', ref: 'activity:a-wo-call' } },
    // deals without a project: a project appears after the win, or never
    { id: 'pol-tentaflow', kind: 'deal', title: 'Politechnika - TentaFlow on-premise', company: 'company:politechnika', project: null, stage: 'commit', value: 185000, probability: 85, close: '2026-12-18', owner: 'kw',
      team: [['kw', 'Handlowiec'], ['pz', 'Developer (presales)']], people: [], offers: ['pol-v1'], next: { what: 'Podpisanie umowy: wersja po uwagach prawnika', due: '2026-12-11' } },
    { id: 'port-dcim', kind: 'deal', title: 'Port Gdańsk - DCIM dla dwóch serwerowni', company: 'company:port', project: null, stage: 'kwalifikacja', value: 340000, probability: 30, close: '2027-04-30', owner: 'kw',
      team: [['kw', 'Handlowiec'], ['ak', 'PM']], people: [], offers: [], next: { what: 'Warsztat wymagań z działem IT portu', due: '2026-12-02' } },
    { id: 'ciep-bms', kind: 'deal', title: 'Ciepłownia Toruń - monitoring BMS', company: 'company:cieplownia', project: null, stage: 'kwalifikacja', value: 150000, probability: 30, close: '2027-06-30', owner: 'nw',
      team: [['nw', 'Handlowiec']], people: [], offers: [], next: null },
    { id: 'pol-pilot', kind: 'deal', title: 'Politechnika - pilot TentaFlow', company: 'company:politechnika', project: null, stage: 'wygrana', value: 42000, probability: 100, close: '2026-10-15', owner: 'kw',
      team: [['kw', 'Handlowiec']], people: [], offers: ['pol-pilot-v1'], next: null },
    { id: 'ciep-audyt', kind: 'deal', title: 'Ciepłownia Toruń - audyt serwerowni', company: 'company:cieplownia', project: null, stage: 'przegrana', value: 38000, probability: 0, close: '2026-11-05', owner: 'kw',
      team: [['kw', 'Handlowiec']], people: [], offers: [], next: null, lostAt: 'oferta', lostWhy: 'cena: konkurent o 20% taniej' },
    { id: 'huta-dcim', kind: 'deal', title: 'Huta Podkarpacie - DCIM hali pieców', company: 'company:huta', project: null, stage: 'lead', value: 210000, probability: 10, close: '2027-07-31', owner: 'nw', since: '2026-11-26', source: 'targi',
      team: [['nw', 'Handlowiec']], people: [], offers: [], next: { what: 'Telefon: umówić wizję lokalną', due: '2026-12-08' } },
    { id: 'mpt-zajezdnia', kind: 'deal', title: 'MPT Nadmorze - monitoring zajezdni', company: 'company:mpt', project: null, stage: 'lead', value: 95000, probability: 15, close: '2027-05-31', owner: 'fa', since: '2026-11-30', source: 'zapytanie',
      team: [['fa', 'Handlowiec']], people: [], offers: [], next: { what: 'E-mail: materiały o referencjach', due: '2026-12-04' } },
    { id: 'bank-soc', kind: 'deal', title: 'BS Mazowsze - TentaFlow dla SOC', company: 'company:bank', project: null, stage: 'lead', value: 260000, probability: 10, close: '2027-08-31', owner: 'fa', since: '2026-10-02', source: 'polecenie',
      team: [['fa', 'Handlowiec']], people: [], offers: [], next: null },
    { id: 'logis-flota', kind: 'deal', title: 'Logis Trans - integracja telemetrii floty', company: 'company:logis', project: null, stage: 'kwalifikacja', value: 130000, probability: 30, close: '2027-03-15', owner: 'nw', since: '2026-11-10', source: 'zapytanie',
      team: [['nw', 'Handlowiec']], people: [], offers: [], next: { what: 'Demo dla działu logistyki', due: '2026-12-09' } },
    { id: 'urzad-bms', kind: 'deal', title: 'UM Nadmorze - BMS budynków urzędu', company: 'company:urzad', project: null, stage: 'kwalifikacja', value: 175000, probability: 25, close: '2027-04-30', owner: 'fa', since: '2026-09-18', source: 'przetarg',
      team: [['fa', 'Handlowiec']], people: [], offers: [], next: { what: 'Pytania do SWZ', due: '2026-12-01' } },
    { id: 'farm-gmp', kind: 'deal', title: 'Farmacja Północ - monitoring GMP', company: 'company:farm', project: null, stage: 'kwalifikacja', value: 420000, probability: 35, close: '2027-05-31', owner: 'ol', since: '2026-11-18', source: 'polecenie',
      team: [['ol', 'Handlowiec']], people: [], offers: [], next: { what: 'Warsztat wymagań jakości', due: '2026-12-15' } },
    { id: 'mlecz-chlodnie', kind: 'deal', title: 'SM Kaszuby - monitoring chłodni', company: 'company:mleczarnia', project: null, stage: 'oferta', value: 88000, probability: 55, close: '2027-01-20', owner: 'nw', since: '2026-11-21', source: 'targi',
      team: [['nw', 'Handlowiec']], people: [], offers: ['ml-v1'], next: { what: 'Omówienie oferty z zarządem spółdzielni', due: '2026-12-05' } },
    { id: 'koleje-dcim', kind: 'deal', title: 'Koleje Pomorze - DCIM serwerowni', company: 'company:koleje', project: null, stage: 'oferta', value: 310000, probability: 50, close: '2027-02-28', owner: 'gs', since: '2026-10-28', source: 'przetarg',
      team: [['gs', 'Handlowiec']], people: [], offers: ['kol-v1'], next: { what: 'Złożenie oferty w postępowaniu', due: '2026-12-12' } },
    { id: 'huta-utrzymanie', kind: 'deal', title: 'Huta Podkarpacie - utrzymanie 24/7', company: 'company:huta', project: null, stage: 'oferta', value: 72000, probability: 60, close: '2027-01-15', owner: 'ol', since: '2026-11-27', source: 'polecenie',
      team: [['ol', 'Handlowiec']], people: [['person:bielak', 'decydent']], offers: ['hut-v1', 'hut-v2'], next: { what: 'Negocjacje planu SLA', due: '2026-12-10' } },
    { id: 'farm-pilot', kind: 'deal', title: 'Farmacja Północ - pilot linii 3', company: 'company:farm', project: null, stage: 'commit', value: 58000, probability: 90, close: '2026-12-15', owner: 'ol', since: '2026-11-29', source: 'polecenie',
      team: [['ol', 'Handlowiec']], people: [], offers: ['far-v1'], next: { what: 'Podpisanie zamówienia', due: '2026-12-08' } },
    { id: 'logis-bms', kind: 'deal', title: 'Logis Trans - BMS magazynu', company: 'company:logis', project: null, stage: 'commit', value: 144000, probability: 80, close: '2026-12-22', owner: 'gs', since: '2026-11-24', source: 'zapytanie',
      team: [['gs', 'Handlowiec']], people: [], offers: ['log-v1'], next: { what: 'Uzgodnienie harmonogramu wdrożenia', due: '2026-12-11' } },
    { id: 'koleje-audyt', kind: 'deal', title: 'Koleje Pomorze - audyt infrastruktury', company: 'company:koleje', project: null, stage: 'wygrana', value: 36000, probability: 100, close: '2026-11-12', owner: 'gs', since: '2026-11-12', source: 'przetarg',
      team: [['gs', 'Handlowiec']], people: [], offers: [], next: null },
    { id: 'mlecz-pilot', kind: 'deal', title: 'SM Kaszuby - pilot monitoringu', company: 'company:mleczarnia', project: null, stage: 'wygrana', value: 24000, probability: 100, close: '2026-09-30', owner: 'nw', since: '2026-09-30', source: 'targi',
      team: [['nw', 'Handlowiec']], people: [], offers: [], next: null },
    { id: 'en-aneks2', kind: 'deal', title: 'Energetyka - wdrożenie DCIM (Aneks 2)', company: 'company:energetyka', project: null, stage: 'wygrana', value: 380000, probability: 100, close: '2026-09-01', owner: 'kw', since: '2026-09-01', source: 'odnowienie',
      team: [['kw', 'Handlowiec']], people: [], offers: [], next: null, project: 'wd' },
    { id: 'bank-dcim', kind: 'deal', title: 'BS Mazowsze - DCIM centrali', company: 'company:bank', project: null, stage: 'przegrana', value: 190000, probability: 0, close: '2026-10-20', owner: 'fa', since: '2026-10-20', source: 'zapytanie',
      team: [['fa', 'Handlowiec']], people: [], offers: [], next: null, lostAt: 'oferta', lostWhy: 'cena: konkurent o 15% taniej' },
    { id: 'mpt-bms', kind: 'deal', title: 'MPT Nadmorze - BMS biurowca', company: 'company:mpt', project: null, stage: 'przegrana', value: 110000, probability: 0, close: '2026-11-18', owner: 'nw', since: '2026-11-18', source: 'targi',
      team: [['nw', 'Handlowiec']], people: [], offers: [], next: null, lostAt: 'kwalifikacja', lostWhy: 'brak budżetu po stronie klienta' },
    { id: 'urzad-audyt', kind: 'deal', title: 'UM Nadmorze - audyt serwerowni', company: 'company:urzad', project: null, stage: 'przegrana', value: 45000, probability: 0, close: '2026-08-30', owner: 'fa', since: '2026-08-30', source: 'przetarg',
      team: [['fa', 'Handlowiec']], people: [], offers: [], next: null, lostAt: 'oferta', lostWhy: 'przetarg unieważniony' }
  ];
  // when the deal entered its stage and where it came from (the first deals of the story get it here)
  var dealMeta = { 'sz-bms': ['2026-11-26', 'polecenie'], 'en-odnowienie': ['2026-11-19', 'odnowienie'], 'wo-migracja': ['2026-11-25', 'odnowienie'], 'pol-tentaflow': ['2026-11-20', 'polecenie'], 'port-dcim': ['2026-10-14', 'przetarg'],
    'ciep-bms': ['2026-11-28', 'zapytanie'], 'pol-pilot': ['2026-10-15', 'polecenie'], 'ciep-audyt': ['2026-11-05', 'zapytanie'] };
  deals.forEach(function (d) { var m = dealMeta[d.id]; if (m) { d.since = m[0]; d.source = m[1]; } });
  deals.forEach(function (d) { d.weighted = Math.round(d.value * d.probability / 100); });
  // offer versions of the BMS deal: lines [what, qty, unit, unit cost, unit price]; margin = (revenue - cost) / revenue
  function sumOffer(o) {
    o.cost = o.lines.reduce(function (a, l) { return a + l.qty * l.cost; }, 0);
    o.revenue = o.lines.reduce(function (a, l) { return a + l.qty * l.price; }, 0);
    o.margin = o.revenue ? Math.round((o.revenue - o.cost) / o.revenue * 1000) / 10 : 0;
    return o;
  }
  function offer(id, deal, v, date, state, lines, extra) {
    var o = sumOffer({ id: id, kind: 'offer', deal: deal, version: v, date: date, state: state, lines: lines.map(function (l) { return { what: l[0], qty: l[1], unit: l[2], cost: l[3], price: l[4] }; }) });
    for (var k in extra) o[k] = extra[k];
    return o;
  }
  // price list of Sprzedaż: ready lines of an offer [category, what, unit, unit cost, unit price]; a line taken from it can still be changed in the offer
  var priceList = [
    ['Licencje', 'Licencja modułu BMS NextApp (bezterminowa)', 'szt.', 0, 190000], ['Licencje', 'Licencja DCIM (bezterminowa)', 'szt.', 0, 120000], ['Licencje', 'Licencja TentaFlow on-premise', 'szt.', 0, 90000],
    ['Licencje', 'Licencja monitoringu (do 20 punktów)', 'szt.', 0, 36000], ['Licencje', 'Dodatkowy pakiet 10 punktów pomiarowych', 'szt.', 0, 9000],
    ['Wdrożenie', 'Wdrożenie i konfiguracja', 'kpl.', 34000, 60000], ['Wdrożenie', 'Integracja Modbus i BACnet (budynek)', 'szt.', 13500, 21500], ['Wdrożenie', 'Integracja z BMS i SNMP', 'kpl.', 21000, 36000],
    ['Wdrożenie', 'Migracja danych', 'kpl.', 9000, 18000], ['Wdrożenie', 'Testy regresji i odbiór', 'dzień', 1300, 2000], ['Wdrożenie', 'Dokumentacja powykonawcza', 'kpl.', 1500, 4000],
    ['Ludzie', 'Kierownik projektu', 'dzień', 1400, 2500], ['Ludzie', 'Programista', 'dzień', 1300, 2200], ['Ludzie', 'Analityk', 'dzień', 1200, 2100], ['Ludzie', 'Dyżur na miejscu', 'dzień', 1200, 2000],
    ['Szkolenia', 'Szkolenie administratorów', 'dzień', 2600, 5000], ['Szkolenia', 'Szkolenie operatorów', 'dzień', 2600, 5000],
    ['Utrzymanie', 'Utrzymanie w planie Standard 8x5 (rok)', 'rok', 30000, 52000], ['Utrzymanie', 'Utrzymanie w planie 24/7 (rok)', 'rok', 38000, 66000], ['Utrzymanie', 'Wsparcie powdrożeniowe (30 dni)', 'kpl.', 1500, 4000],
    ['Sprzęt', 'Czujnik temperatury i wilgotności', 'szt.', 1200, 2000], ['Sprzęt', 'Bramka komunikacyjna', 'szt.', 1400, 2400], ['Sprzęt', 'Szafa sterownicza', 'szt.', 6200, 9800]
  ].map(function (p, i) { return { id: 'c' + (i + 1), cat: p[0], what: p[1], unit: p[2], cost: p[3], price: p[4] }; });
  var offers = [
    offer('sb-v1', 'sz-bms', 'v1', '2026-11-26', 'zastąpiona', [
      ['Licencja modułu BMS NextApp (bezterminowa)', 1, 'szt.', 0, 180000], ['Wdrożenie: integracja Modbus i BACnet (8 budynków)', 1, 'kpl.', 98000, 160000],
      ['Szkolenia administratorów i operatorów', 4, 'dzień', 2600, 5000], ['Utrzymanie BMS w planie Standard 8x5 (rok 1)', 1, 'rok', 30000, 48000], ['Kierownik projektu', 30, 'dzień', 1400, 2400]], { author: 'kw', file: { name: 'Oferta v1 - moduł BMS 2027.pdf', bytes: 1840000 } }),
    offer('sb-v2', 'sz-bms', 'v2', '2026-12-02', 'czeka na zgodę', [
      ['Licencja modułu BMS NextApp (bezterminowa)', 1, 'szt.', 0, 190000], ['Wdrożenie: integracja Modbus i BACnet (8 budynków)', 1, 'kpl.', 108000, 172000],
      ['Szkolenia administratorów i operatorów', 6, 'dzień', 2600, 5000], ['Utrzymanie BMS w planie Standard 8x5 (rok 1)', 1, 'rok', 30000, 52000], ['Kierownik projektu', 26, 'dzień', 1400, 2500]],
      { author: 'kw', file: { name: 'Oferta v2 - moduł BMS 2027.pdf', bytes: 1910000 }, approval: { proc: 'Zgoda na wysłanie oferty', approver: 'mk', state: 'czeka', since: '2026-12-02T15:10' }, changes: 'zakres szkoleń 4 → 6 dni, stawka PM 2 400 → 2 500 zł, wyższa wycena integracji' }),
    offer('wo-v1', 'wo-migracja', 'v1', '2026-11-26', 'wysłana', [
      ['Migracja linii 2.3 do 2.4', 1, 'kpl.', 21000, 38000], ['Testy regresji i odbiór', 6, 'dzień', 1300, 2000], ['Szkolenie administratorów', 2, 'dzień', 2600, 5000], ['Wsparcie powdrożeniowe (30 dni)', 1, 'kpl.', 1500, 4000]], { author: 'kw' }),
    offer('ml-v1', 'mlecz-chlodnie', 'v1', '2026-11-22', 'wysłana', [
      ['Licencja monitoringu chłodni', 1, 'szt.', 0, 36000], ['Czujniki i bramki (12 komór)', 12, 'szt.', 1400, 2000], ['Wdrożenie i kalibracja', 1, 'kpl.', 11000, 20000], ['Utrzymanie (rok 1)', 1, 'rok', 4000, 8000]], { author: 'nw' }),
    offer('kol-v1', 'koleje-dcim', 'v1', '2026-11-20', 'robocza', [
      ['Licencja DCIM (bezterminowa)', 1, 'szt.', 0, 120000], ['Wdrożenie w dwóch serwerowniach', 1, 'kpl.', 82000, 130000], ['Integracja z BMS i SNMP', 1, 'kpl.', 21000, 36000], ['Szkolenia operatorów', 4, 'dzień', 2600, 5000], ['Dokumentacja powykonawcza', 1, 'kpl.', 1500, 4000]], { author: 'gs' }),
    offer('hut-v1', 'huta-utrzymanie', 'v1', '2026-11-28', 'zastąpiona', [
      ['Utrzymanie w planie 24/7 (rok 1)', 1, 'rok', 38000, 66000], ['Dyżur na miejscu', 4, 'dzień', 1200, 2000]], { author: 'ol' }),
    offer('hut-v2', 'huta-utrzymanie', 'v2', '2026-12-02', 'wysłana', [
      ['Utrzymanie w planie 24/7 (rok 1)', 1, 'rok', 38000, 64000], ['Dyżur na miejscu', 4, 'dzień', 1200, 2000]], { author: 'ol', changes: 'rabat 2 000 zł na utrzymanie po negocjacjach planu SLA' }),
    offer('pol-pilot-v1', 'pol-pilot', 'v1', '2026-09-28', 'przyjęta', [
      ['Pilot TentaFlow on-premise (3 miesiące)', 1, 'kpl.', 9000, 30000], ['Wdrożenie pilotażowe i szkolenie', 1, 'kpl.', 5000, 12000]],
      { author: 'kw', approval: { proc: 'Zgoda na wysłanie oferty', approver: 'ib', state: 'zgoda', since: '2026-09-29T09:15' } }),
    offer('pol-v1', 'pol-tentaflow', 'v1', '2026-11-21', 'przyjęta', [
      ['Licencja TentaFlow on-premise', 1, 'szt.', 0, 90000], ['Wdrożenie i konfiguracja', 1, 'kpl.', 34000, 60000], ['Szkolenia', 3, 'dzień', 2600, 5000], ['Wsparcie (rok 1)', 1, 'rok', 9000, 20000]],
      { author: 'kw', approval: { proc: 'Zgoda na wysłanie oferty', approver: 'ib', state: 'zgoda', since: '2026-11-21T10:05' } }),
    offer('far-v1', 'farm-pilot', 'v1', '2026-11-30', 'przyjęta', [
      ['Pilot monitoringu linii 3', 1, 'kpl.', 24000, 46000], ['Czujniki GMP', 6, 'szt.', 1200, 2000]],
      { author: 'ol', approval: { proc: 'Zgoda na wysłanie oferty', approver: 'ib', state: 'zgoda', since: '2026-11-30T12:40' } }),
    offer('log-v1', 'logis-bms', 'v1', '2026-11-25', 'przyjęta', [
      ['Licencja BMS magazynu', 1, 'szt.', 0, 60000], ['Wdrożenie', 1, 'kpl.', 36000, 64000], ['Szkolenia', 2, 'dzień', 2600, 5000], ['Utrzymanie (rok 1)', 1, 'rok', 5000, 10000]],
      { author: 'gs', approval: { proc: 'Zgoda na wysłanie oferty', approver: 'dh', state: 'zgoda', since: '2026-11-25T09:30' } })
  ];
  // a deal with an offer is worth its latest offer (BMS deal: offer v2 = 509 000 zł); the weighted value follows
  deals.forEach(function (d) { if (d.offers.length) { var last = offers.filter(function (o) { return o.id === d.offers[d.offers.length - 1]; })[0]; d.offerValue = last.revenue; d.value = last.revenue; d.weighted = Math.round(d.value * d.probability / 100); } });
  // activities (core service Aktywności): e-mails (also tickets taken in by e-mail), meetings, calls, notes, planned steps
  var activities = [
    { id: 'a-en-118', kind: 'activity', type: 'email', project: 'ec', company: 'company:energetyka', at: '2026-12-01T08:50', who: 'person:grabowski', dir: 'in', title: 'Import danych z OPC nie kończy się przy dużych arkuszach', ref: 'ticket:EC-118', state: 'wykonana' },
    { id: 'a-en-pawlak', kind: 'activity', type: 'email', project: 'ec', company: 'company:energetyka', at: '2026-12-03T09:48', who: 'person:pawlak', dir: 'in', title: 'Prośba o termin poprawki importu OPC dla linii 2.4', ref: 'ticket:EC-118', state: 'wykonana' },
    { id: 'a-en-status', kind: 'activity', type: 'meeting', project: 'wd', company: 'company:energetyka', at: '2026-12-01T13:00', who: 'person:grabowski', by: 'ak', title: 'Spotkanie statusowe wdrożenia: migracja próbna i dostęp do bazy źródłowej', state: 'wykonana', note: 'klient potwierdził brak dostępu do bazy do 04.12' },
    { id: 'a-en-call', kind: 'activity', type: 'call', deal: 'en-odnowienie', company: 'company:energetyka', at: '2026-11-27T11:20', who: 'person:pawlak', by: 'kw', title: 'Telefon: plany na 2027 i odnowienie umowy', state: 'wykonana', note: 'zainteresowanie rozszerzeniem o drugą serwerownię' },
    { id: 'a-en-meet', kind: 'activity', type: 'meeting', deal: 'en-odnowienie', company: 'company:energetyka', at: '2026-12-10T10:00', who: 'person:pawlak', by: 'kw', title: 'Spotkanie: zakres odnowienia UM-2025-031', state: 'zaplanowana', ref: 'deal:en-odnowienie' },
    { id: 'a-en-train', kind: 'activity', type: 'meeting', project: 'wd', company: 'company:energetyka', at: '2026-12-08T09:00', who: 'person:grabowski', by: 'tl', title: 'Szkolenie administratorów (dzień 1)', state: 'zaplanowana', ref: 'milestone:ms-train' },
    { id: 'a-sb-visit', kind: 'activity', type: 'meeting', deal: 'sz-bms', company: 'company:szpital', at: '2026-11-20T10:00', who: 'person:sikora', by: 'pz', title: 'Wizja lokalna: 8 budynków, sterowniki Modbus i BACnet', state: 'wykonana', note: 'dwa budynki wymagają bramek BACnet/IP' },
    { id: 'a-sb-v1', kind: 'activity', type: 'email', deal: 'sz-bms', company: 'company:szpital', at: '2026-11-13T08:40', who: 'person:wieczorek', by: 'kw', dir: 'in', title: 'Zapytanie ofertowe: moduł BMS 2027', ref: 'deal:sz-bms', state: 'wykonana' },
    { id: 'a-sb-call', kind: 'activity', type: 'call', deal: 'sz-bms', company: 'company:szpital', at: '2026-11-26T14:00', who: 'person:wieczorek', by: 'kw', title: 'Telefon: klient prosi o więcej dni szkoleń', state: 'wykonana' },
    { id: 'a-sb-next', kind: 'activity', type: 'call', deal: 'sz-bms', company: 'company:szpital', at: '2026-12-07T12:00', by: 'kw', who: 'person:wieczorek', title: 'Telefon: kiedy zarząd wybierze ofertę', ref: 'deal:sz-bms', state: 'zaplanowana' },
    { id: 'a-wo-call', kind: 'activity', type: 'call', deal: 'wo-migracja', company: 'company:wodociagi', at: '2026-12-04T10:00', who: 'person:malinowski', by: 'kw', title: 'Telefon: termin migracji 2.3 → 2.4', ref: 'deal:wo-migracja', state: 'zaplanowana' }
  ];
  // a ticket taken in by e-mail or phone is an incoming activity of its project (the coordinator registered it from that message)
  tickets.forEach(function (t) {
    if (t.channel !== 'email' && t.channel !== 'telefon') return;
    if (activities.some(function (a) { return a.ref === 'ticket:' + t.key && a.at === t.reported; })) return;
    activities.push({ id: 'zgl-' + t.key, kind: 'activity', type: t.channel === 'email' ? 'email' : 'call', project: t.project, company: t.company, at: t.reported, who: t.reporter, by: t.coordinator, dir: 'in',
      title: t.title, ref: 'ticket:' + t.key, state: 'wykonana', intake: true });
  });
  activities.push({ id: 'a-ec-note', kind: 'activity', type: 'note', project: 'ec', company: 'company:energetyka', at: '2026-12-02T14:05', who: 'person:grabowski', by: 'ps',
    title: 'Notatka z rozmowy: logi z serwera aplikacji do EC-119', ref: 'ticket:EC-119', state: 'wykonana', note: 'klient przyśle logi po rotacji, najpóźniej w poniedziałek' });
  // Finanse of WD (Rozliczenia): baseline budget = the frozen offer of Aneks 2, costs and invoices booked on the project
  var budgets = {
    wd: { project: 'wd', baseline: { from: 'Aneks 2 do UM-2025-031 (oferta zamrożona 01.09.2026)', revenue: 380000, cost: 236000 },
      costs: [['Czas pracy zespołu (stawka wewnętrzna)', 'czas', 118400], ['Licencje i infrastruktura testowa', 'koszt', 14200], ['Podwykonawca: okablowanie BACnet', 'faktura FZ/2026/11/031', 22800], ['Delegacje', 'koszt', 3100]],
      invoices: [['FV/2026/11/019', '2026-11-18', 'Odbiór środowiska testowego (kamień 1)', 114000, 'zapłacona'], ['', '2026-12-18', 'Szkolenia administratorów (kamień 2)', 76000, 'zaplanowana'], ['', '2027-01-15', 'Go-live (kamień 3)', 190000, 'zaplanowana']],
      progress: 0.62 }
  };
  // time booked on WD: [person, function, hours, internal rate zł/h]; it sums to the "czas" cost line (118 400 zł)
  budgets.wd.rates = { PM: 180, Developer: 160, DevOps: 160, Designer: 140 };
  budgets.wd.time = [['ak', 'PM', 100], ['pz', 'Developer', 220], ['jw', 'DevOps', 160], ['ps', 'Developer', 105], ['mn', 'Developer', 90], ['tl', 'Designer', 60]].map(function (t) { return { who: t[0], fn: t[1], hours: t[2], rate: budgets.wd.rates[t[1]] }; });
  budgets.wd.spent = budgets.wd.costs.reduce(function (a, c) { return a + c[2]; }, 0);

  // =============================================================================
  // Platform inbox (Skrzynka, P27): the other applications' notifications next to the Projekty ones (inbox above)
  // =============================================================================
  var vulnSvc = securityServices.filter(function (x) { return x.id === 'vuln-scanner'; })[0];
  var missingSvc = securityServices.filter(function (x) { return !x.optional && x.state !== 'dziala'; });
  var platformInbox = [
    { id: 'p-cra72', app: 'projekty', at: '2026-12-03T09:40', kind: 'deadline', esc: 'cra', action: true, icon: 'shield-alert', ref: 'psirt:SEC-2026-014', text: 'SEC-2026-014: zgłoszenie 72 h do ENISA, termin ' + fmtDt(psirt[0].clocks.report.due) },
    { id: 'p-sw18', app: 'projekty', at: ticketByKey0('SW-18').reported, kind: 'event', action: true, icon: 'inbox', ref: 'ticket:SW-18', text: 'SW-18: nowe zgłoszenie (' + ({ email: 'e-mail', telefon: 'telefon', monitoring: 'monitoring' }[ticketByKey0('SW-18').channel]) + ') czeka na kwalifikację' },
    { id: 'p-mention231', app: 'projekty', at: '2026-12-03T09:12', kind: 'mention', actor: 'mn', icon: 'at', ref: 'task:NA-231', text: 'Marek Nowak wspomniał Cię w NA-231: „@Anna, czy backport do 2.4 zdąży przed 08.12?”' },
    { id: 'p-cl244', app: 'projekty', at: '2026-12-03T08:40', kind: 'event', action: true, actor: 'kd', icon: 'file-text', ref: 'release:2.4.4', text: 'Karolina Dąbrowska prosi o uwagi do changelogu 2.4.4 przed zatwierdzeniem' },
    { id: 'p-gate', app: 'projekty', at: '2026-12-02T11:20', kind: 'event', action: true, actor: 'ag-sec', icon: 'alert', ref: 'finding:F-1042', text: 'Bramka bezpieczeństwa 2.5.0 czeka: F-1042 (High) bez decyzji VEX' },
    { id: 'p-pr88', app: 'projekty', at: '2026-12-02T13:25', kind: 'mention', actor: 'mn', icon: 'git-pr', ref: 'mr:pr-88', text: 'Marek Nowak dodał Cię do PR #88: węzeł przepływu z limitem tokenów' },
    { id: 'p-migr', app: 'projekty', at: '2026-12-01T16:30', kind: 'event', action: true, icon: 'alert', ref: 'risk:r-migr', obj: 'Harmonogram · ' + deployment.delay.stream, text: deployment.delay.stream + ' opóźniona o ' + deployment.delay.days + ' dni rob.: ' + deployment.delay.cause.replace(/^klient:\s*/, 'klient, ') },
    { id: 'p-train', app: 'projekty', at: '2026-12-01T09:00', kind: 'event', icon: 'milestone', ref: 'milestone:ms-train', text: 'Kamień milowy za tydzień: Szkolenia administratorów Energetyki (' + fmtDate(deployment.milestones[1].date) + ')' },
    { id: 'k-pawlak', app: 'kontakty', at: '2026-12-03T09:48', kind: 'event', action: true, icon: 'mail', ref: 'person:pawlak', obj: 'Energetyka Centrum · Agnieszka Pawlak', text: 'Agnieszka Pawlak odpisała: prosi o termin poprawki importu OPC dla linii 2.4' },
    { id: 's-bms', app: 'sprzedaz', at: '2026-12-02T15:10', kind: 'event', action: true, icon: 'trending-up', ref: 'offer:sb-v2', obj: 'Szansa · Szpital - moduł BMS 2027', text: 'Oferta v2 „Szpital - moduł BMS 2027” czeka na zgodę (Magdalena Kamińska)' },
    { id: 's-gdansk', app: 'sprzedaz', at: '2026-12-02T10:05', kind: 'event', icon: 'trending-up', obj: 'Szansa · DCIM dla szpitala w Gdańsku', text: 'Szansa „DCIM dla szpitala w Gdańsku” przeszła do etapu Oferta; termin złożenia 18.12' },
    { id: 'o-threat', app: 'notatki', at: '2026-12-02T17:40', kind: 'mention', actor: 'jm', icon: 'at', obj: 'Model zagrożeń - API raportów', conf: true, href: '../notatki-20261202/n02-edytor.html', text: 'Joanna Mazur wspomniała Cię w notatce: „@Anna, reguła WAF obejmuje eksport zbiorczy”' },
    { id: 'v-db', app: 'serwisy', at: vulnSvc.db, kind: 'event', icon: 'shield', obj: vulnSvc.label + ' · ' + vulnSvc.node, href: 'p20-uslugi-bezpieczenstwa.html', text: 'Bazy podatności zaktualizowane (' + vulnSvc.tools.map(function (t) { return t[0]; }).join(', ') + '); ponowny skan wydań w toku' },
    { id: 'v-missing', app: 'serwisy', at: '2026-12-01T09:00', kind: 'event', action: true, icon: 'package', obj: 'Bezpieczeństwo · ' + missingSvc.map(function (x) { return x.label; }).join(', '), href: 'p20-uslugi-bezpieczenstwa.html', text: 'Moduł Bezpieczeństwo potrzebuje ' + missingSvc.length + ' ' + plural(missingSvc.length, 'usługi', 'usług', 'usług') + ', których nie ma na węzłach mesh' },
    { id: 'y-webhook', app: 'system', at: git.failed[0].at, kind: 'event', icon: 'plug', obj: 'Integracje git · ' + git.gitlab.host, href: 'p17-integracje.html', text: 'Nieudane doręczenie webhooka GitLab o ' + git.failed[0].at.slice(11) + ', doręczone ponownie' },
    { id: 'y-login', app: 'system', at: '2026-12-03T07:58', kind: 'event', icon: 'key', obj: 'Twoje konto', text: 'Nowe logowanie: Chrome na macOS, Warszawa. Jeśli to nie Ty, zmień hasło' },
    // archived
    { id: 'a-226', app: 'projekty', at: '2026-11-28T10:00', kind: 'mention', actor: 'tl', icon: 'at', ref: 'task:NA-226', archived: true, text: 'Tomasz Lewandowski wspomniał Cię w NA-226: „projekt UI gotowy do przeglądu w poniedziałek”' },
    { id: 'a-inc', app: 'projekty', at: '2026-11-20T15:00', kind: 'deadline', esc: 'cra', icon: 'check-circle', ref: 'incident:INC-2026-003', archived: true, text: 'INC-2026-003: raport końcowy przyjęty, incydent zamknięty' },
    { id: 'a-sikora', app: 'kontakty', at: '2026-11-25T12:30', kind: 'event', icon: 'user', ref: 'person:sikora', obj: 'Szpital Kopernik · Beata Sikora', archived: true, text: 'Beata Sikora zaktualizowała numer telefonu w karcie kontaktu' }
  ];
  // kind of the Projekty notifications of inbox: [kind, escalation channel, needs action]
  var inboxKind = { n1: ['deadline', null, false], n2: ['deadline', 'sla', true], n3: ['deadline', 'sla', true], n4: ['deadline', 'cra', false], n5: ['deadline', null, false], n6: ['deadline', null, false] };

  // =============================================================================
  // Retention and trash (P28): project trash of elements, tasks and documents; organisation trash of projects
  // =============================================================================
  var retention = { trash: 30, orgTrash: 30, craYears: 10 };
  var trash = {
    nextapp: [
      { id: 'x-spec24', kind: 'item', type: 'pdf', name: 'Specyfikacja funkcjonalna NextApp 2.4.pdf', from: 'przesłany plik', pages: 168, bytes: 11200000, chunks: 540, facts: 1610, cited: 9, tasks: ['NA-210'], by: 'ak', at: '2026-12-01T16:20', why: 'zastąpiona wersją 2.5' },
      { id: 'x-doc-migr', kind: 'doc', type: 'doc', name: 'Instrukcja migracji 2.3 do 2.4 - szkic', from: 'Dokumentacja · 2 wersje', versions: 2, by: 'tl', at: '2026-11-28T11:05', why: 'zastąpiona instrukcją 2.4 do 2.5' },
      { id: 'x-sprint47', kind: 'item', type: 'note', name: 'Notatka - plan sprintu 47', from: 'Notatki · Marek Nowak', bytes: 18000, chunks: 12, facts: 31, cited: 0, by: 'mn', at: '2026-11-27T09:10', why: 'duplikat planu w Zadaniach' },
      { id: 'x-na209', kind: 'task', type: 'feature', key: 'NA-209', name: 'Eksport listy szaf do CSV', from: 'duplikat NA-205 · bez historii git i powiązań klienta', by: 'ak', at: '2026-11-25T13:40', why: 'duplikat NA-205' },
      { id: 'x-shot', kind: 'item', type: 'image', name: 'Zrzut - Góra szafy (stary).png', from: 'przesłany plik', bytes: 1900000, chunks: 2, facts: 0, cited: 0, by: 'tl', at: '2026-11-20T14:00', why: 'nieaktualny projekt UI' },
      { id: 'x-na203', kind: 'task', type: 'feature', key: 'NA-203', name: 'Prototyp widoku mapy serwerowni', from: 'porzucony · bez historii git i powiązań klienta', by: 'tl', at: '2026-11-18T10:15', why: 'porzucony prototyp' },
      { id: 'x-openapi2', kind: 'item', type: 'api', name: 'openapi-v2.yaml', from: 'nextapp/api/openapi-v2.yaml', bytes: 380000, chunks: 88, facts: 240, cited: 2, tasks: [], by: 'pz', at: '2026-11-12T15:30', why: 'API v2 wycofane z dokumentacji' },
      { id: 'x-cennik25', kind: 'item', type: 'xlsx', name: 'Cennik usług serwisowych 2025.xlsx', from: 'przesłany plik', bytes: 141000, chunks: 22, facts: 64, cited: 1, by: 'ak', at: '2026-11-06T10:00', why: 'zastąpiony cennikiem 2026' }
    ],
    przetargi: [
      { id: 'x-gdansk1', kind: 'item', type: 'docx', name: 'Oferta - Gdańsk (wersja robocza 1).docx', from: 'przesłany plik', pages: 18, bytes: 420000, chunks: 46, facts: 130, cited: 0, by: 'mk', at: '2026-11-29T17:20', why: 'zastąpiona wersją 2' }
    ]
  };
  var orgTrash = [
    { id: 'xp-szkolenia', kind: 'project', type: 'dokumenty', template: 'dokumenty', name: 'Szkolenia wewnętrzne 2025', from: 'Dokumenty i chat · 38 elementów danych', items: 38, bytes: 410000000, by: 'mk', at: '2026-11-19T12:00', why: 'materiały przeniesione do Notatek' },
    { id: 'xp-iot', kind: 'project', type: 'pusty', template: 'pusty', name: 'Pilotaż czujników IoT', from: 'Pusty · 5 elementów danych', items: 5, bytes: 12000000, by: 'ak', at: '2026-11-10T09:30', why: 'pilotaż zakończony bez kontynuacji' }
  ];
  // conversations of Chat and documents of a project (what deleting a project takes with it)
  var projectCounts = { nextapp: { chats: 24, docs: 9 }, tentaflow: { chats: 6, docs: 3 }, przetargi: { chats: 11, docs: 3 }, ec: { chats: 4, docs: 1 }, wd: { chats: 3, docs: 2 } };
  // links of data elements to tasks (what a deletion window names)
  var linkedTasks = { 'd-spec': ['NA-231', 'NA-228'] };

  // =============================================================================
  // Agent tests in the GUI (P23): plans and runs of the explorer agent against the test environment of the candidate
  // =============================================================================
  var agentTests = {
    avoid: ['Nie usuwaj danych (szaf, urządzeń, użytkowników)', 'Nie wysyłaj e-maili ani powiadomień', 'Nie zmieniaj haseł kont testowych', 'Pomiń Integrację SDP (system zewnętrzny klienta)'],
    // mods: null = every module of the product except modsExcept
    plans: [
      { id: 'pl-ust', name: 'Ustawienia i uprawnienia (2.5)', agent: 'ag-explore', owner: 'ew', created: '2026-11-26', trigger: 'codziennie 06:30', mods: ['Uprawnienia i hasła', 'Procedury zmiany'], accounts: ['admin', 'operator', 'audytor', 'operator klienta'],
        goal: 'Sprawdź, czy każda rola widzi i zmienia tylko to, co powinna, a zapisy ustawień są odporne na podwójne kliknięcie, odświeżenie i powrót przeglądarką.', avoid: [0, 1, 2], min: 45, steps: 150 },
      { id: 'pl-szafa', name: 'Widok szafy: filtry i nakładki', agent: 'ag-test', owner: 'ew', created: '2026-11-30', trigger: 'codziennie 06:00', mods: ['OMS / Widok szafy'], accounts: ['admin', 'operator'],
        goal: 'Przejdź wszystkie filtry listy szaf i nakładki widoku szafy. Szukaj pól bez etykiet, niespójnych jednostek i filtrów, które nic nie zmieniają.', avoid: [0, 1], min: 30, steps: 120 },
      { id: 'pl-opc', name: 'Import OPC i raporty (operator)', agent: 'ag-explore', owner: 'ew', created: '2026-12-01', trigger: 'na żądanie', mods: ['Import OPC', 'API raportów'], accounts: ['operator', 'admin'],
        goal: 'Zaimportuj duży arkusz jak operator serwerowni, obejrzyj postęp i raport błędów, a potem pobierz raporty. Zwróć uwagę na przyciski, które nie reagują, i brak komunikatów.', avoid: [0, 1, 3], min: 45, steps: 150 },
      { id: 'pl-emi', name: 'Dashboard EMI (audytor)', agent: 'ag-explore', owner: 'kd', created: '2026-11-18', trigger: 'w poniedziałki 07:00', mods: ['Dashboard EMI'], accounts: ['audytor'],
        goal: 'Jako audytor tylko do odczytu obejrzyj pulpit, wykresy i alarmy. Sprawdź, czy nie da się niczego zmienić ani wyeksportować poza dozwolonym zakresem.', avoid: [0, 1], min: 20, steps: 80 },
      { id: 'pl-smoke', name: 'Eksploracja kandydata wydania', agent: 'ag-explore', owner: 'kd', created: '2026-11-10', trigger: 'przy nowym kandydacie', mods: null, modsExcept: ['Integracja SDP'], accounts: ['admin', 'operator', 'audytor', 'operator klienta'],
        goal: 'Po instalacji nowego kandydata przejdź każdy moduł każdą rolą i zgłoś to, co wygląda na regresję względem poprzedniego kandydata.', avoid: [0, 1, 2, 3], min: 60, steps: 250 },
      { id: 'pl-wd-uat', project: 'wd', env: 'test-wd-dcim', name: 'UAT wdrożenia DCIM: import danych i pulpit EMI', agent: 'ag-explore', owner: 'ak', created: '2026-12-02', trigger: 'na żądanie', mods: ['Import OPC', 'Dashboard EMI'], accounts: ['admin', 'operator'],
        goal: 'Na środowisku testowym Energetyki zaimportuj próbkę danych migracji i sprawdź pulpit EMI serwerowni B: brakujące punkty pomiarowe, jednostki, alarmy. To przygotowanie do testów akceptacyjnych (UAT).', avoid: [0, 1, 3], min: 45, steps: 150 },
      { id: 'pl-tf-wizard', project: 'tentaflow', env: 'tf-beta', name: 'Kreator usług i panel projektu (0.4.0-beta.2)', agent: 'ag-explore', owner: 'jw', created: '2026-11-28', trigger: 'przy nowym kandydacie', mods: ['Serwisy', 'Projekty'], accounts: ['admin', 'uzytkownik'],
        goal: 'Zainstaluj usługę z katalogu kreatorem, przełącz projekt w panelu i otwórz moduły. Szukaj przycisków bez efektu i błędów konsoli.', avoid: [0, 1], min: 30, steps: 100 }
    ],
    // screens of TentaFlow for the coverage of its plans (NextApp screens are kept by P23)
    screens: { 'Serwisy': [['tf-cat', 'Katalog usług', '/services'], ['tf-wiz', 'Kreator usługi', '/services/new'], ['tf-node', 'Nody mesh', '/mesh']], 'Projekty': [['tf-proj', 'Lista projektów', '/projects'], ['tf-panel', 'Panel projektu', '/projects/nextapp'], ['tf-tasks', 'Zadania', '/projects/nextapp/tasks']] },
    // cover: screens visited (explicit for the live run); coverMods + skip: every screen of those modules but the skipped ones
    runs: [
      { id: 'r-42', n: 42, plan: 'pl-opc', state: 'live', start: '2026-12-03T10:12', by: 'ew', stepsDone: 23, cover: ['opc-new', 'opc-map', 'opc-prog', 'opc-err'], found: 0 },
      { id: 'r-41', n: 41, plan: 'pl-ust', state: 'done', start: '2026-12-03T06:30', end: '2026-12-03T07:12', by: 'auto', stepsDone: 96, coverMods: ['Uprawnienia i hasła', 'Procedury zmiany'], skip: ['pzm-cal'], found: 2, accounts: 4 },
      { id: 'r-40', n: 40, plan: 'pl-szafa', state: 'done', start: '2026-12-03T06:00', end: '2026-12-03T06:40', by: 'auto', stepsDone: 118, coverMods: ['OMS / Widok szafy'], skip: ['oms-print'], found: 1, accounts: 2 },
      { id: 'r-39', n: 39, plan: 'pl-ust', state: 'done', start: '2026-12-02T06:30', end: '2026-12-02T07:09', by: 'auto', stepsDone: 91, coverMods: ['Uprawnienia i hasła', 'Procedury zmiany'], skip: ['pzm-cal', 'upr-groups'], found: 1, accounts: 4 },
      { id: 'r-38', n: 38, plan: 'pl-emi', state: 'done', start: '2026-11-30T07:00', end: '2026-11-30T07:16', by: 'auto', stepsDone: 54, coverMods: ['Dashboard EMI'], skip: [], found: 0, accounts: 1 },
      { id: 'r-37', n: 37, plan: 'pl-smoke', state: 'stopped', start: '2026-11-30T12:40', end: '2026-11-30T13:40', by: 'kd', stepsDone: 212, coverMods: ['Uprawnienia i hasła', 'OMS / Widok szafy', 'Import OPC', 'Procedury zmiany', 'Dashboard EMI'], skip: ['opc-sched', 'pzm-cal', 'oms-print'], found: 3, accounts: 4, note: 'zatrzymany: limit czasu 60 min' },
      { id: 'r-44', n: 44, plan: 'pl-wd-uat', state: 'done', start: '2026-12-02T14:00', end: '2026-12-02T14:41', by: 'ak', stepsDone: 104, coverMods: ['Import OPC', 'Dashboard EMI'], skip: ['opc-sched'], found: 1, accounts: 2 },
      { id: 'r-45', n: 45, plan: 'pl-tf-wizard', state: 'done', start: '2026-12-03T07:30', end: '2026-12-03T07:52', by: 'auto', stepsDone: 77, coverMods: ['Serwisy', 'Projekty'], skip: [], found: 0, accounts: 2 },
      { id: 'r-36', n: 36, plan: 'pl-opc', state: 'error', start: '2026-12-01T15:05', end: '2026-12-01T15:07', by: 'ew', stepsDone: 3, cover: ['opc-new'], found: 0, accounts: 1, note: 'logowanie test.operator nieudane: konto zablokowane po zmianie polityki haseł' }
    ]
  };
  // the billing terms of each contract (commercial part): pool of hours, rate over the pool, multipliers, rules (P24 Rozliczenie)
  var BILLING_TERMS = {
    'UM-2025-031': { pool: 40 * 60, rate: 210, night: 1.5, lines: ['Pula 40 h miesięcznie na obsługę zgłoszeń P1-P4 w abonamencie „Premium 24/7”.', 'Ponad pulę 210 zł netto za godzinę, rozliczenie co 15 min.', 'Praca przy P1 poza pn-pt 8-18: czas ×1,5.', 'Poprawki błędów produktu (zadania NA-*) i realizacja w wydaniu nie obciążają klienta.', 'Prace zlecone poza SLA rozliczane według zlecenia.'] },
    'UM-2024-012': { pool: 16 * 60, rate: 190, night: 1, lines: ['Pula 16 h miesięcznie w planie „Standard 8x5”.', 'Ponad pulę 190 zł netto za godzinę.', 'Poprawki błędów produktu nie obciążają klienta.'] },
    'UM-2026-007': { pool: 16 * 60, rate: 190, night: 1, lines: ['Pula 16 h miesięcznie w planie „Standard 8x5”.', 'Ponad pulę 190 zł netto za godzinę.', 'Poprawka podatności krytycznej w 72 h bez dodatkowej opłaty.', 'Poprawki błędów produktu nie obciążają klienta.'] }
  };
  contracts.forEach(function (c) { c.billing = BILLING_TERMS[c.id]; c.commercial.billing = c.billing; });

  // =============================================================================
  // Module Dokumentacja (P21): types, templates and the documents of the projects with versions and sources
  // =============================================================================
  var TYPES = { instr: ['Instrukcja', 'book'], tech: ['Opis techniczny', 'layers'], cra: ['Zgodność CRA', 'badge-check'], policy: ['Polityka', 'shield-check'], release: ['Notatka wydania', 'rocket'], offer: ['Oferta', 'briefcase'] };
  var TEMPLATES = [
    { id: 'instr-user', label: 'Instrukcja użytkownika', type: 'instr', outline: ['Do kogo jest ta instrukcja', 'Jak to działa', 'Krok po kroku', 'Komunikaty i błędy', 'Obejście dla dużych plików', 'Pomoc i zgłoszenia'] },
    { id: 'instr-admin', label: 'Instrukcja administratora', type: 'instr', outline: ['Wprowadzenie', 'Wymagania systemowe', 'Instalacja i aktualizacja', 'Konfiguracja modułów', 'Uprawnienia', 'Kopie zapasowe'] },
    { id: 'release', label: 'Notatka wydania', type: 'release', outline: ['Najważniejsze zmiany', 'Poprawione błędy', 'Bezpieczeństwo', 'Aktualizacja', 'Znane ograniczenia'] },
    { id: 'cra-2', label: 'Informacje dla użytkownika (Załącznik II CRA)', type: 'cra', outline: ['Producent i punkt kontaktowy', 'Zamierzone przeznaczenie', 'Znane okoliczności ryzyka', 'Okres wsparcia', 'Aktualizacje bezpieczeństwa', 'Bezpieczne wycofanie z użytku'], approver: 'kd' },
    { id: 'cra-7', label: 'Dokumentacja techniczna (Załącznik VII CRA)', type: 'cra', outline: ['Opis produktu', 'Projekt i wytwarzanie', 'Ocena ryzyka', 'Obsługa podatności', 'Normy i specyfikacje', 'Wyniki testów'], approver: 'kd' },
    { id: 'tech', label: 'Opis techniczny', type: 'tech', outline: ['Kontekst', 'Komponenty', 'Interfejsy', 'Wdrożenie', 'Ograniczenia'] },
    { id: 'policy', label: 'Polityka', type: 'policy', outline: ['Cel i zakres', 'Zasady', 'Role i odpowiedzialność', 'Terminy', 'Przegląd polityki'] },
    { id: 'offer', label: 'Oferta (odpowiedź na OPZ)', type: 'offer', outline: ['Zrozumienie potrzeb', 'Proponowane rozwiązanie', 'Zgodność z OPZ', 'Harmonogram', 'Utrzymanie i SLA'] }
  ];
  function tpl(id) { return TEMPLATES.filter(function (t) { return t.id === id; })[0]; }
  function v(n, at, by, note, extra) { var o = { v: n, at: at, by: by, note: note }; for (var k in extra) o[k] = extra[k]; return o; }
  function mk(o) {
    o.versions = o.versions || [v(1, o.changed, o.author, 'pierwsza wersja')];
    o.v = o.versions[o.versions.length - 1].v;
    return o;
  }
  // a paragraph is a list of parts: string | {fn: [itemId, fragment]} | {q: text, why} (to check) | {pend: itemId} | {ref, label}
  var ADMIN = [
    { h: 'Wprowadzenie', ps: [['Instrukcja opisuje instalację, aktualizację i administrowanie NextApp 2.5 w instalacji u klienta. Dotyczy wydania 2.5.0 i zastępuje instrukcję dla wersji 2.1', { fn: ['d-zip-1', 0] }, '.']] },
    { h: 'Wymagania systemowe', ps: [[{ q: 'Serwer aplikacji: Linux x86_64 z .NET 10, 8 rdzeni i 16 GB RAM dla instalacji do 2 000 urządzeń.', why: 'Agent nie znalazł tych wartości w danych projektu. Najbliższe źródło: wymagania wydajnościowe w rozdziale 7 specyfikacji.' }, ' Baza danych: PostgreSQL 16 lub nowszy.']] },
    { h: 'Aktualizacja z 2.4', ps: [['Aktualizację wykonuje się z wersji 2.4.3 lub nowszej. Przed aktualizacją wykonaj kopię bazy danych i katalogu konfiguracji.'], ['Kroki migracji uzupełni ', { pend: 'd-migr' }, ' po przetworzeniu w Danych.']] },
    { h: 'Import OPC', ps: [
      ['Import przyjmuje arkusze XLSX i CSV z eksportu serwerów OPC UA i dzieli je na paczki po 50 000 wierszy; postęp zapisuje się po każdej paczce', { fn: ['d-spec', 0] }, '.'],
      ['Arkusz do 200 000 wierszy importuje się w mniej niż 6 minut. Gdy zabraknie pamięci, zadanie kończy się komunikatem z numerem ostatniej zapisanej paczki', { fn: ['d-spec', 1] }, '.'],
      ['Podział na paczki uzgodniono na przeglądzie architektury 28.11, po pomiarach, w których poprzedni import zatrzymywał się po około 100 tys. wierszy', { fn: ['d-arch', 3] }, '. Ta sama poprawka trafia do 2.4.4 (', { ref: 'task:NA-231', label: 'NA-231' }, ').']] },
    { h: 'Uprawnienia i rola Audytor', ps: [['Rola Audytor ma dostęp tylko do odczytu do wszystkich modułów poza ustawieniami systemowymi', { fn: ['d-spec', 3] }, '. Odczyt raportów wymaga zakresu reports.read, a eksport zakresu reports.export', { fn: ['d-openapi', 1] }, '.']] },
    { h: 'API raportów v3', ps: [['Endpointy /api/v3/reports zwracają raport w JSON, CSV lub PDF; eksport zbiorczy sprawdza zakres dla każdego raportu osobno', { fn: ['d-spec', 6] }, '.']] },
    { h: 'Podatności i aktualizacje bezpieczeństwa', ps: [
      ['Podatności zgłaszaj na adres security@solutio.pl; przyjęcie zgłoszenia potwierdzamy w 2 dni robocze', { fn: ['d-cvd', 0] }, '. Advisory publikujemy w formacie CSAF po wydaniu poprawki dla wszystkich wspieranych linii', { fn: ['d-cvd', 1] }, '.'],
      [{ q: 'Automatyczne aktualizacje bezpieczeństwa są domyślnie włączone; administrator może z nich zrezygnować w Ustawieniach systemowych.', why: 'Sprzeczne z danymi: funkcja jest w zadaniu NA-234 (Sprint 50), więc w 2.5.0-rc.2 jej jeszcze nie ma.', ref: 'task:NA-234' }]] }
  ];
  var ADMIN_FIX = [
    [{ fn: ['d-spec', 5] }, 'Wymagania sprzętowe zależą od liczby urządzeń i użytkowników; wartości referencyjne (widok szafy z 42 urządzeniami poniżej 2 s przy 50 użytkownikach) podaje specyfikacja.'],
    [{ ref: 'task:NA-234', label: 'NA-234' }, 'Automatyczne aktualizacje bezpieczeństwa pojawią się po realizacji zadania; do tego czasu administrator instaluje wydania łatkowe ręcznie.']
  ];
  var DOCUMENTS = {
    nextapp: [
      mk({ id: 'doc-admin', title: 'Instrukcja administratora NextApp 2.5', type: 'instr', state: 'przeglad', author: 'tl', agent: true, reviewer: 'pz', reviewed: '2026-12-03T09:10', approver: 'ak', release: '2.5.0',
        sources: ['d-zip-1', 'd-spec', 'd-arch', 'd-openapi', 'd-cvd', 'd-migr'], changed: '2026-12-02T16:40', comments: 3, content: ADMIN, versions: [
          v(1, '2026-11-18T09:12', 'tl', 'szkic agenta z 5 elementów danych', { agent: true }), v(2, '2026-11-25T14:05', 'tl', 'rozdział Import OPC po przeglądzie architektury'),
          v(3, '2026-12-02T16:40', 'tl', 'wysłano do zatwierdzenia; Piotr Zieliński zatwierdził merytorycznie 03.12 09:10', { state: 'do zatwierdzenia' })] }),
      mk({ id: 'doc-user-oms', title: 'Instrukcja użytkownika - Widok szafy i kafelki mocy', type: 'instr', state: 'przeglad', author: 'tl', approver: 'ak', release: '2.5.0', sources: ['d-spec', 'd-shots'], changed: '2026-12-03T08:50',
        outline: ['Widok szafy', 'Nakładka Góra szafy', 'Kafelki mocy', 'Odświeżanie danych'], versions: [v(1, '2026-11-26T12:00', 'tl', 'pierwsza wersja'), v(2, '2026-12-03T08:50', 'tl', 'wysłano do zatwierdzenia', { state: 'do zatwierdzenia' })] }),
      mk({ id: 'doc-api', title: 'Opis API raportów v3', type: 'tech', state: 'szkic', author: 'pz', agent: true, approver: 'ak', release: '2.5.0', sources: ['d-openapi', 'd-apiv3', 'd-spec'], changed: '2026-12-03T09:20',
        outline: ['Zakres API', 'Uwierzytelnianie i zakresy', 'Eksport raportów', 'Limity i błędy'], versions: [v(1, '2026-12-03T09:20', 'pz', 'szkic agenta ze specyfikacji OpenAPI', { agent: true })] }),
      mk({ id: 'doc-tech', title: 'Dokumentacja techniczna NextApp 2.5 (Załącznik VII CRA)', type: 'cra', state: 'szkic', author: 'jm', agent: true, approver: 'kd', release: '2.5.0', cra: 'Załącznik VII', conf: true, sections: true, evidence: '2.4.3',
        sources: ['d-arch', 'd-asvs', 'd-threat', 'd-pentest', 'd-spec'], changed: '2026-12-02T18:10', outline: ['Opis produktu', 'Projekt i wytwarzanie', 'Ocena ryzyka', 'Obsługa podatności', 'Wyniki testów'],
        versions: [v(1, '2026-06-30T10:00', 'jm', 'dla linii 2.4'), v(2, '2026-10-20T15:00', 'jm', 'zatwierdzona dla 2.4.3', { state: 'zatwierdzona', approvedBy: 'kd' }), v(3, '2026-11-20T09:30', 'jm', 'szkic agenta dla 2.5', { agent: true }), v(4, '2026-12-02T18:10', 'jm', 'sekcja Ocena ryzyka po SEC-2026-014')] }),
      mk({ id: 'doc-annex2', title: 'Informacje dla użytkownika (Załącznik II CRA)', type: 'cra', state: 'szkic', author: 'jm', agent: true, approver: 'kd', release: '2.5.0', cra: 'Załącznik II', evidence: '2.4.3', sources: ['d-cvd', 'd-spec', 'd-asvs'], changed: '2026-12-01T13:00',
        outline: tpl('cra-2').outline, versions: [v(1, '2026-10-18T11:00', 'jm', 'zatwierdzona dla 2.4.3', { state: 'zatwierdzona', approvedBy: 'kd' }), v(2, '2026-12-01T13:00', 'jm', 'szkic agenta dla 2.5: okres wsparcia do 31.12.2030', { agent: true })] }),
      mk({ id: 'doc-arch', title: 'Opis architektury NextApp 2.5', type: 'tech', state: 'ok', author: 'pz', approver: 'ak', release: '2.5.0', cra: 'Załącznik VII, pkt 2(a)', sources: ['d-arch', 'd-repo', 'd-spec', 'd-openapi'], changed: '2026-11-29T11:20',
        outline: ['Kontekst systemu', 'Komponenty', 'Import OPC', 'API raportów i uprawnienia', 'Wdrożenie'], versions: [v(1, '2026-09-08T10:00', 'pz', 'dla 2.4'), v(2, '2026-10-01T10:00', 'pz', 'komponenty importu'), v(3, '2026-10-30T10:00', 'pz', 'API raportów v3', { agent: true }), v(4, '2026-11-28T17:00', 'pz', 'po przeglądzie architektury 28.11'), v(5, '2026-11-29T11:20', 'pz', 'zatwierdzona', { state: 'zatwierdzona', approvedBy: 'ak' })] }),
      mk({ id: 'doc-risk', title: 'Ocena ryzyka cyberbezpieczeństwa 2.5', type: 'cra', state: 'ok', author: 'jm', approver: 'kd', release: '2.5.0', cra: 'Załącznik VII, pkt 3', conf: true, evidence: '2.4.3', sources: ['d-threat', 'd-asvs', 'd-pentest'], changed: '2026-11-21T16:00',
        outline: ['Zakres i metoda', 'Zagrożenia STRIDE', 'Środki zaradcze', 'Ryzyko szczątkowe'], versions: [v(1, '2026-06-25T10:00', 'jm', 'dla 2.4', { state: 'zatwierdzona', approvedBy: 'kd' }), v(2, '2026-11-12T10:00', 'jm', 'model zagrożeń API raportów'), v(3, '2026-11-21T16:00', 'jm', 'zatwierdzona', { state: 'zatwierdzona', approvedBy: 'kd' })] }),
      mk({ id: 'doc-cvd', title: 'Polityka CVD (skoordynowane ujawnianie podatności)', type: 'policy', state: 'ok', author: 'jm', approver: 'mk', cra: 'Załącznik I, część II pkt 5', evidence: '2.4.3', sources: ['d-cvd'], changed: '2026-09-12T10:00',
        outline: ['Cel i zakres', 'Jak zgłosić podatność', 'Terminy', 'Publikacja advisory'], versions: [v(1, '2026-03-02T10:00', 'jm', 'pierwsza wersja', { state: 'zatwierdzona', approvedBy: 'mk' }), v(2, '2026-09-12T10:00', 'jm', 'CSAF i security.txt', { state: 'zatwierdzona', approvedBy: 'mk' })] }),
      mk({ id: 'doc-ir', title: 'Plan reagowania na incydenty', type: 'policy', state: 'ok', author: 'jm', approver: 'mk', sources: ['d-cvd'], changed: '2026-10-05T09:00', outline: ['Zakres', 'Zgłoszenie do ENISA', 'Komunikacja z klientami'],
        versions: [v(1, '2026-05-10T10:00', 'jm', 'pierwsza wersja'), v(2, '2026-10-05T09:00', 'jm', 'terminy 24 h i 72 h CRA', { state: 'zatwierdzona', approvedBy: 'mk' })] }),
      mk({ id: 'doc-dup', title: 'Opis zmian 2.5 - kopia robocza', type: 'release', state: 'szkic', author: 'tl', approver: 'kd', release: '2.5.0', sources: ['d-spec', 'd-meet-ec', 'd-plan250'], changed: '2026-11-27T15:30', comments: 1,
        outline: ['Najważniejsze zmiany', 'Poprawione błędy'], versions: [v(1, '2026-11-26T10:00', 'tl', 'kopia notatki wydania'), v(2, '2026-11-27T15:30', 'tl', 'dopisane kafelki mocy')], note: 'kopia; changelog 2.5.0 powstaje w Wydaniach' })
    ],
    tentaflow: [
      mk({ id: 'tf-install', title: 'Instrukcja instalacji self-hosted 0.4', type: 'instr', state: 'ok', author: 'jw', approver: 'ak', release: '0.4.0-beta.1', sources: ['tentaflow-2', 'tentaflow-3'], changed: '2026-11-26T12:00', outline: ['Wymagania', 'Instalacja', 'Pierwsze uruchomienie', 'Aktualizacja'],
        versions: [v(1, '2026-10-12T10:00', 'jw', 'pierwsza wersja'), v(2, '2026-11-20T10:00', 'jw', 'edycje full i slim'), v(3, '2026-11-26T12:00', 'jw', 'zatwierdzona', { state: 'zatwierdzona', approvedBy: 'ak' })] }),
      mk({ id: 'tf-arch', title: 'Architektura przepływów i mesh 0.4', type: 'tech', state: 'przeglad', author: 'pz', agent: true, approver: 'ak', sources: ['tentaflow-3', 'tentaflow-5', 'tentaflow-1'], changed: '2026-12-02T10:00', outline: ['Przepływy', 'Węzły mesh', 'Parowanie'],
        versions: [v(1, '2026-11-25T10:00', 'pz', 'szkic agenta', { agent: true }), v(2, '2026-12-02T10:00', 'pz', 'wysłano do zatwierdzenia', { state: 'do zatwierdzenia' })] }),
      mk({ id: 'tf-annex2', title: 'Informacje dla użytkownika (Załącznik II CRA) - TentaFlow', type: 'cra', state: 'szkic', author: 'jm', agent: true, approver: 'kd', cra: 'Załącznik II', sources: ['tentaflow-2', 'tentaflow-6'], changed: '2026-12-01T09:00', outline: tpl('cra-2').outline,
        versions: [v(1, '2026-12-01T09:00', 'jm', 'szkic agenta; kategoria produktu w ocenie', { agent: true })] })
    ],
    przetargi: [
      mk({ id: 'pr-gdansk', title: 'Oferta - Gdańsk DCIM dla szpitala: opis techniczny', type: 'offer', state: 'szkic', author: 'mk', agent: true, approver: 'ak', sources: ['t-1', 't-2', 't-4', 't-8'], changed: '2026-12-02T15:00', outline: tpl('offer').outline,
        versions: [v(1, '2026-11-30T10:00', 'mk', 'szkic agenta z OPZ i SWZ', { agent: true }), v(2, '2026-12-02T15:00', 'mk', 'odpowiedzi na pytania zamawiającego')] }),
      mk({ id: 'pr-krakow', title: 'Zgodność z OPZ - Kraków monitoring serwerowni', type: 'offer', state: 'przeglad', author: 'mk', approver: 'ak', sources: ['t-9', 't-10'], changed: '2026-11-28T11:00', outline: ['Wymagania funkcjonalne', 'Wymagania techniczne', 'Wyjątki'],
        versions: [v(1, '2026-11-28T11:00', 'mk', 'wysłano do zatwierdzenia', { state: 'do zatwierdzenia' })] }),
      mk({ id: 'pr-wzor', title: 'Wzór oferty DCIM 2026', type: 'offer', state: 'ok', author: 'mk', approver: 'ak', sources: ['t-8', 't-16'], changed: '2026-04-14T10:00', outline: tpl('offer').outline,
        versions: [v(1, '2026-02-10T10:00', 'mk', 'pierwsza wersja'), v(2, '2026-03-01T10:00', 'mk', 'SLA i utrzymanie'), v(3, '2026-03-20T10:00', 'ak', 'ceny 2026'), v(4, '2026-04-14T10:00', 'mk', 'zatwierdzona', { state: 'zatwierdzona', approvedBy: 'ak' })] })
    ]
  };
  var documents = [];
  Object.keys(DOCUMENTS).forEach(function (pid) { DOCUMENTS[pid].forEach(function (x) { x.kind = 'doc'; x.project = pid; documents.push(x); }); });

  // =============================================================================
  // Repositories attached to projects (P22, P17): provider, branch → support line mapping, last commit, CI, scans of our own
  // services, CI runs; the requests (MR/PR) are D.mrs with the repository they belong to.
  // =============================================================================
  var na = projects.filter(function (p) { return p.id === 'nextapp'; })[0], tf = projects.filter(function (p) { return p.id === 'tentaflow'; })[0];
  function personNameOf(id) { return (people.filter(function (p) { return p.id === id; })[0] || { name: id }).name; }
  var repoScanFindings = findings.filter(function (f) { return /trivy|osv|gitleaks/.test(f.source); });
  var REPOS_BY_PROJECT = {
    nextapp: [
      { id: 'r-nextapp', provider: 'gitlab', path: 'dcim/nextapp', url: na.repo.url, branch: na.repo.branch, item: 'd-repo', since: '2026-09-02', by: 'jw', key: na.key,
        commit: { sha: na.repo.commit, msg: 'NA-218: kafelek PUE w Dashboard EMI (!475)', by: 'ps', at: '2026-12-03T10:04' },
        ci: { state: 'ok', text: 'main zielony', at: '2026-12-03T10:19' },
        map: [['release/2.5', '2.5'], ['release/2.4', '2.4'], ['release/2.3', '2.3'], ['main', 'dev']],
        scans: [
          { svc: 'sbom-generator', at: '2026-12-03T09:48', what: 'SBOM 2.5.0-rc.2', result: sbom.total + ' komponentów', href: 'p11-sbom.html' },
          { svc: 'vuln-scanner', at: '2026-12-03T10:05', what: 'obraz i zależności main @ ' + na.repo.commit, result: findingsText(repoScanFindings.filter(function (f) { return f.source.indexOf('gitleaks') < 0; })), href: 'p10-podatnosci.html?scene=skany' },
          { svc: 'secret-scanner', at: '2026-12-03T10:29', what: 'push NA-231-opc-import-batch-2.4 (tryb CI)', result: findingsText(repoScanFindings.filter(function (f) { return f.source.indexOf('gitleaks') >= 0; })), href: 'p10-podatnosci.html', ci: true },
          { svc: 'sast-scanner', at: null, what: 'analiza kodu', result: 'usługa nie jest zainstalowana', href: 'p20-uslugi-bezpieczenstwa.html' }
        ] },
      { id: 'r-docs', provider: 'gitlab', path: 'dcim/nextapp-docs', url: git.gitlab.host + '/dcim/nextapp-docs', branch: 'main', item: 'd-repodocs', since: '2026-12-03', by: 'jw', key: na.key,
        commit: { sha: '9d41a07', msg: 'Instrukcja administratora 2.5: rozdział Import OPC', by: 'tl', at: '2026-12-03T10:21' },
        ci: { state: 'ok', text: 'build-docs zielony', at: '2026-12-03T10:23' },
        map: [['main', '2.5'], ['docs/2.4', '2.4'], ['docs/2.3', '2.3']],
        scans: [{ svc: 'secret-scanner', at: '2026-12-03T10:22', what: 'push main (tryb CI)', result: 'bez znalezisk', href: 'p10-podatnosci.html', ci: true },
          { svc: 'vuln-scanner', at: '2026-12-03T06:00', what: 'zależności generatora dokumentacji', result: 'bez znalezisk', href: 'p10-podatnosci.html?scene=skany' }] }
    ],
    tentaflow: [
      { id: 'r-tf', provider: 'github', path: git.github.org + '/' + git.github.repos[0], url: tf.repo.url, branch: tf.repo.branch, item: 'tentaflow-1', since: '2026-10-01', by: 'jw', key: tf.key,
        commit: { sha: tf.repo.commit, msg: 'TF-140: limit równoległych przebiegów przepływu (#87)', by: 'pz', at: '2026-12-03T09:58' },
        ci: { state: 'run', text: 'PR #90 w toku', at: '2026-12-03T10:26' },
        map: [['main', '0.4']],
        scans: [{ svc: 'sbom-generator', at: '2026-11-26T11:40', what: 'SBOM 0.4.0-beta.1', result: 'podpisany cosign', href: 'p11-sbom.html?projekt=tentaflow' },
          { svc: 'vuln-scanner', at: '2026-12-03T06:10', what: 'obrazy 0.4.0-beta.1', result: findingsText(tfFindings.filter(function (f) { return /osv|trivy|grype/.test(f.source); })) + '; VEX not_affected dla SEC-2026-014', href: 'p10-podatnosci.html?projekt=tentaflow' }] },
      { id: 'r-tfdocs', provider: 'github', path: git.github.org + '/' + git.github.repos[1], url: 'github.com/' + git.github.org + '/' + git.github.repos[1], branch: 'main', item: 'tentaflow-2', since: '2026-10-01', by: 'jw', key: tf.key,
        commit: { sha: 'c19e07a', msg: 'Instrukcja instalacji: edycje full i slim', by: 'jw', at: '2026-12-03T09:40' },
        ci: { state: 'ok', text: 'docs zielony', at: '2026-12-03T09:44' },
        map: [['main', '0.4']], scans: [{ svc: 'secret-scanner', at: '2026-12-03T09:40', what: 'push main (tryb CI)', result: 'bez znalezisk', href: 'p10-podatnosci.html?projekt=tentaflow', ci: true }] }
    ]
  };
  function findingsText(list) {
    if (!list.length) return 'bez znalezisk';
    var high = list.filter(function (f) { return f.sev === 'High'; }).length;
    return list.length + ' ' + plural(list.length, 'otwarte znalezisko', 'otwarte znaleziska', 'otwartych znalezisk') + (high ? ' · High ' + high : '') + ': ' + list.map(function (f) { return f.key; }).join(', ');
  }
  // the integrations offer these repositories (P17); the second element is the project they are attached to
  git.available = {
    gitlab: [['dcim/nextapp', 'nextapp'], ['dcim/nextapp-docs', 'nextapp'], ['dcim/nextapp-installer', null, ['main', 'release/2.5', 'release/2.4', 'release/2.3']], ['dcim/nextapp-mobile-poc', null, ['main']], ['dcim/opc-simulator', null, ['main', 'develop']]],
    github: git.github.repos.map(function (r) { return [git.github.org + '/' + r, 'tentaflow']; })
  };
  function runsOf(r) {
    if (r.id === 'r-nextapp') return [
      { id: '#18421', ref: 'NA-231-opc-import-batch-2.4', req: 'mr-481', state: 'ok', at: '2026-12-03T10:24', dur: '12 min' },
      { id: '#18419', ref: 'main @ ' + r.commit.sha, state: 'ok', at: '2026-12-03T10:19', dur: '14 min' },
      { id: '#18418', ref: 'NA-224-sla-pause', req: 'mr-482', state: 'ok', at: '2026-12-03T09:31', dur: '9 min' },
      { id: '#18409', ref: 'NA-228-rack-power-tiles', req: 'mr-479', state: 'bad', at: '2026-12-03T09:12', dur: '21 min', fail: 'e2e-tablica', note: 'webhook doręczony ponownie 09:14' },
      { id: '#18402', ref: 'NA-227-cosign', req: 'mr-478', state: 'ok', at: '2026-12-03T08:55', dur: '11 min' },
      { id: '#18390', ref: 'release/2.5 (2.5.0-rc.2)', state: 'ok', at: '2026-12-02T17:20', dur: '26 min', note: 'kandydat zbudował ' + personNameOf(releaseByVersion('2.5.0').author) }];
    if (r.id === 'r-docs') return [{ id: '#1204', ref: 'docs/admin-2.5-opc', req: 'mr-docs-37', state: 'ok', at: '2026-12-03T10:21', dur: '3 min' }, { id: '#1203', ref: 'main @ ' + r.commit.sha, state: 'ok', at: '2026-12-03T10:23', dur: '4 min' }];
    if (r.id === 'r-tf') return [
      { id: 'ci.yml #2291', ref: 'TF-145-syft-pin', req: 'pr-90', state: 'run', at: '2026-12-03T10:26', dur: 'trwa 4 min' },
      { id: 'ci.yml #2290', ref: 'TF-147-repair-pairing', req: 'pr-91', state: 'ok', at: '2026-12-03T09:50', dur: '18 min' },
      { id: 'ci.yml #2288', ref: 'TF-142-token-limit', req: 'pr-88', state: 'ok', at: '2026-12-03T10:12', dur: '17 min' },
      { id: 'ci.yml #2287', ref: 'main @ ' + r.commit.sha, state: 'ok', at: '2026-12-03T09:58', dur: '19 min' }];
    return [{ id: 'docs.yml #412', ref: 'main @ ' + r.commit.sha, state: 'ok', at: '2026-12-03T09:44', dur: '2 min' }];
  }

  var repos = [];
  Object.keys(REPOS_BY_PROJECT).forEach(function (pid) { REPOS_BY_PROJECT[pid].forEach(function (r) { r.kind = 'repo'; r.project = pid; r.runs = runsOf(r); repos.push(r); }); });
  // the requests that only the repository screens list (docs MR, more TentaFlow PRs) join the shared ones
  var REPO_REQUESTS = [
    { id: 'mr-docs-37', provider: 'gitlab', num: '!37', repo: 'r-docs', title: 'Instrukcja administratora 2.5: rozdział Import OPC', doc: 'doc-admin', author: 'tl', review: 'pz', reviewState: 'czeka', source: 'docs/admin-2.5-opc', target: 'main', pipeline: 'ok', checks: [['build-docs', 'ok'], ['linki', 'ok']], state: 'otwarte', commits: 2, changed: '2026-12-03T10:21' },
    { id: 'pr-90', provider: 'github', num: 'PR #90', repo: 'r-tf', title: 'TF-145: przypięcie syft 1.57.2 w Generatorze SBOM', ext: 'TF-145', author: 'jw', review: 'jm', reviewState: 'czeka', source: 'TF-145-syft-pin', target: 'main', pipeline: 'run', checks: [['CI', 'run'], ['testy e2e', 'run']], state: 'otwarte', commits: 1, changed: '2026-12-03T10:26' },
    { id: 'pr-91', provider: 'github', num: 'PR #91', repo: 'r-tf', title: 'TF-147: ponowne parowanie węzła po zmianie klucza', ext: 'TF-147', author: 'pz', review: 'mn', reviewState: 'zatwierdzone', source: 'TF-147-repair-pairing', target: 'main', pipeline: 'ok', checks: [['CI', 'ok'], ['testy e2e', 'ok']], state: 'otwarte', commits: 4, changed: '2026-12-03T09:50' },
    { id: 'pr-86', provider: 'github', num: 'PR #86', repo: 'r-tf', title: 'TF-139: edycja slim bez lokalnych silników', ext: 'TF-139', author: 'jw', review: 'pz', reviewState: 'zatwierdzone', source: 'TF-139-slim', target: 'main', pipeline: 'ok', checks: [['CI', 'ok']], state: 'scalone', commits: 7, changed: '2026-12-01T16:00' }
  ];
  var MR_CHANGED = { 'mr-481': '2026-12-03T10:24', 'mr-482': '2026-12-03T09:31', 'mr-479': '2026-12-03T09:12', 'mr-478': '2026-12-03T08:55', 'mr-476': '2026-12-02T15:40', 'mr-477': '2026-12-02T11:00', 'pr-88': '2026-12-03T10:12' };
  mrs.forEach(function (m) { m.repo = m.provider === 'github' ? 'r-tf' : 'r-nextapp'; m.changed = MR_CHANGED[m.id] || '2026-12-01T12:00'; if (!m.task) { var k2 = /^(TF-\d+)/.exec(m.title); if (k2) m.ext = k2[1]; } });
  REPO_REQUESTS.forEach(function (m) { m.kind = 'mr'; if (m.ext && !m.task) m.task = m.ext; mrs.push(m); });

  // =============================================================================
  // Role catalogue of the organisation (Struktura organizacyjna → Katalog ról; one catalogue for P04, P02, P30, P31): functions
  // of project members are roles of this catalogue, grants per area as 'area:R|W|A'; functions with access to finances see margin
  // =============================================================================
  var roles = [
    { id: 'PM', desc: 'Planowanie projektu i odbiory', builtin: true, grants: 'zadania:A tablica:A roadmapa:A wydania:W testy:W repo:R dane:W dokumentacja:W chat:W bezp:R klient:W sprzedaz:R finanse:R ustawienia:A' },
    { id: 'Developer', desc: 'Implementacja i review kodu', builtin: true, grants: 'zadania:W tablica:W roadmapa:R wydania:R testy:W repo:W dane:W dokumentacja:W chat:W bezp:R' },
    { id: 'Tester', desc: 'Runda testów, weryfikacja, testy agentowe', builtin: true, grants: 'zadania:W tablica:W roadmapa:R wydania:R testy:A repo:R dane:R dokumentacja:R chat:W bezp:R' },
    { id: 'Security / PSO', desc: 'Znaleziska, VEX, sprawy PSIRT', builtin: true, grants: 'zadania:W tablica:R wydania:R testy:R repo:R dane:R dokumentacja:R chat:W bezp:A' },
    { id: 'Release Manager', desc: 'Linie wsparcia, wydania i ich zatwierdzanie', builtin: true, grants: 'zadania:W tablica:W roadmapa:W wydania:A testy:W repo:R dane:R dokumentacja:W chat:W bezp:R klient:R' },
    { id: 'DevOps', desc: 'Środowiska, CI i integracje git', builtin: true, grants: 'zadania:W tablica:W wydania:W testy:W repo:A dane:R chat:W bezp:R' },
    { id: 'Designer', desc: 'Projekt interfejsu', builtin: true, grants: 'zadania:W tablica:W roadmapa:R dane:W dokumentacja:W chat:W' },
    { id: 'Koordynator zgłoszeń', desc: 'Zgłoszenia klientów i ich zegary SLA', builtin: true, grants: 'zadania:W tablica:R wydania:R dane:R chat:W klient:A' },
    { id: 'Handlowiec', desc: 'Szanse, oferty, aktywności z klientem', builtin: true, grants: 'roadmapa:R dane:R dokumentacja:R chat:W klient:R sprzedaz:A finanse:R' },
    { id: 'Obserwator', desc: 'Postęp i opublikowane wyniki', builtin: true, grants: 'zadania:R tablica:R roadmapa:R wydania:R dane:R dokumentacja:R chat:W' },
    { id: 'Audytor CRA', desc: 'Przegląd dowodów zgodności przed audytem (funkcja własna NextApp)', builtin: false, grants: 'zadania:R wydania:R testy:R dane:R dokumentacja:R bezp:R ustawienia:R' }
  ];
  var financeFunctions = ['PM', 'Handlowiec', 'Kierownik sprzedaży', 'Dyrektor handlowy', 'Dyrektor Działu Realizacji'];
  // task types: the procedure each type starts and the types a project type offers (P05 board and new-task window)
  var taskTypes = { proc: { feature: 'rozwoj-funkcji', tech: 'rozwoj-funkcji', task: 'rozwoj-funkcji', bug: 'obsluga-bledu', security: 'podatnosc', client: 'zgloszenie-sla', epic: null },
    byProjectType: { produkt: ['feature', 'bug', 'tech', 'security', 'epic'], realizacja: ['task', 'bug'], utrzymanie: ['client'], klient: ['task'], dokumenty: ['task'], rnd: ['task', 'feature', 'bug'], ml: ['task'], pusty: ['task'] } };
  // members of the projects: [person, 'Function,Function' (null = the person's own functions), {owner, admin, conf, until, note}]
  var members = {
    nextapp: [['ak', 'PM', { owner: true, admin: true, conf: true }], ['mn'], ['pz'], ['ew'], ['tl'], ['kd', null, { admin: true, conf: true }], ['jw'], ['jm', null, { conf: true }], ['ps', null, { conf: true }],
      ['mk', 'Audytor CRA', { until: '2027-01-31', conf: true, note: 'przegląd dowodów przed audytem CRA' }], ['kw', 'Obserwator', { until: '2026-11-30', note: 'konsultacje oferty dla Szpitala' }]],
    tentaflow: [['ak', 'PM', { owner: true, admin: true }], ['mn'], ['pz'], ['jw'], ['kd', null, { admin: true }], ['jm', null, { conf: true }], ['ps'], ['tl'], ['ew']],
    en: [['ak', 'PM', { owner: true, admin: true }], ['kw', 'Handlowiec'], ['rk']], wd: [['ak', 'PM', { owner: true, admin: true }], ['pz'], ['jw'], ['tl'], ['mn'], ['ps']],
    ec: [['ak', 'PM,Koordynator zgłoszeń', { owner: true, admin: true }], ['rk'], ['pz', null, { until: '2026-12-31', note: 'poprawka importu OPC dla Energetyki' }], ['ps'], ['mn']],
    wo: [['ak', 'PM', { owner: true, admin: true }], ['kw', 'Handlowiec'], ['rk']], wm: [['ak', 'PM,Koordynator zgłoszeń', { owner: true, admin: true }], ['rk'], ['pz'], ['mn'], ['ps']],
    sz: [['ak', 'PM', { owner: true, admin: true }], ['kw', 'Handlowiec'], ['rk']], sw: [['ak', 'PM,Koordynator zgłoszeń', { owner: true, admin: true }], ['rk'], ['ps']],
    rd: [['pz', 'PM', { owner: true, admin: true }], ['mn'], ['tl'], ['ak', 'Obserwator']],
    przetargi: [['mk', 'PM', { owner: true, admin: true }], ['ak', 'Obserwator'], ['kw']],
    'ml-anomalie': [['pz', 'PM', { owner: true, admin: true }], ['ak', 'Obserwator'], ['ps'], ['jw'], ['ew']],
    'wo-migr': [['ak', 'PM', { owner: true, admin: true }], ['pz'], ['jw']], 'przetargi-2025': [['mk', 'PM', { owner: true, admin: true }], ['ak', 'Obserwator']],
    'sz-wdr': [['ak', 'PM', { owner: true, admin: true }], ['pz'], ['jw'], ['tl']]
  };
  // projects that are not active (P02 filters "Zarchiwizowane" and "Zakończone"); they are not in the switcher or the panel
  var inactiveProjects = [
    { id: 'wo-migr', name: 'Migracja 2.2 → 2.3', template: 'realizacja', key: 'WMI', parent: 'wo', client: 'wodociagi', contract: 'UM-2024-012', pm: 'ak', status: 'archived',
      archived: { at: '2025-05-20', by: 'ak', why: 'migracja odebrana; zgłoszenia przeszły do Utrzymania' }, about: 'Migracja instalacji Wodociągów z 2.2 na 2.3 z przeniesieniem danych pomiarowych.' },
    { id: 'przetargi-2025', name: 'Przetargi 2025', template: 'dokumenty', key: null, pm: 'mk', status: 'archived',
      archived: { at: '2026-01-15', by: 'mk', why: 'rok zamknięty; materiały bieżące są w Przetargach 2026' }, about: 'Dokumentacja przetargowa z 2025 roku.' },
    { id: 'sz-wdr', name: 'Wdrożenie NextApp 2.4', template: 'realizacja', key: 'SZW', parent: 'sz', client: 'szpital', contract: 'UM-2026-007', pm: 'ak', lifecycle: 'ended',
      ended: { at: '2026-02-27', by: 'ak', why: 'odbiór końcowy 27.02; utrzymanie prowadzi podprojekt Utrzymanie NextApp' }, about: 'Wdrożenie NextApp 2.4 w Szpitalu Wojewódzkim.' }
  ];
  projects.forEach(function (p) { p.status = p.status || 'active'; p.lifecycle = p.lifecycle || 'active'; });
  // functions of the people in a project (layer 2 of the access model), from the members: [{ person, fn, expires }]
  projects.concat(inactiveProjects).forEach(function (p) {
    p.access = p.access || [];
    p.functions = [];
    (members[p.id] || []).forEach(function (m) {
      var per = people.filter(function (x) { return x.id === m[0]; })[0], fns = m[1] ? m[1].split(',') : (per ? per.functions : []);
      fns.forEach(function (fn) { p.functions.push({ person: m[0], fn: fn, expires: m[2] && m[2].until ? m[2].until : null }); });
    });
  });
  // effective access of a project: the sum of the sharing (units, groups, persons with a level), the functions (PM manages, an
  // observer or an auditor reads, the others collaborate) and what a subproject inherits from its parent minus what it narrows
  var LEVEL_RANK = { read: 1, collab: 2, manage: 3 };
  function unitMembers(id, withChildren) {
    var u = orgUnits.filter(function (x) { return x.id === id; })[0];
    if (!u) return [];
    var out = u.members.concat(u.head ? [u.head] : []);
    if (withChildren) orgUnits.filter(function (x) { return x.parent === id; }).forEach(function (c) { out = out.concat(unitMembers(c.id, true)); });
    return out.filter(function (x, i) { return out.indexOf(x) === i; });
  }
  // Access of a project or of a draft (the wizard P35 and P04 use the same rules). draft: { owner, access[], functions[],
  // parent (id), narrow[] }. A narrowing { kind: unit|group|person, ref, level } caps what the subproject inherits through that
  // source to the level ('read' or 'collab'); without a level it cuts the source. A narrowed unit also cuts the functions and the
  // personal sharing its people have in the parent; they stay through another unit or group of the parent or an own source here.
  // A person narrowing with only: 'function' (or 'person') hits only the functions (or only the personal sharing) of that person.
  // Returns [{ person, level, sources: [{ kind: owner|unit|group|person|function|inherited, ref, level, withChildren?, via?,
  // narrowed? }] }]; via of an inherited source lists the parent's sources that still give access: [{ kind, ref }].
  function accessOf(d) {
    var today = NOW.slice(0, 10), map = {};
    if (!d) return [];
    function add(person, level, src) {
      var e = map[person] || (map[person] = { person: person, level: level, sources: [] });
      if (LEVEL_RANK[level] > LEVEL_RANK[e.level]) e.level = level;
      var had = e.sources.filter(function (x) { return x.kind === src.kind && x.ref === src.ref; })[0];
      src.level = level;
      if (!had) e.sources.push(src);
      else if (LEVEL_RANK[level] > LEVEL_RANK[had.level]) had.level = level;
    }
    function live(x) { return !x.expires || x.expires >= today; }
    if (d.owner) add(d.owner, 'manage', { kind: 'owner', ref: d.owner });
    (d.access || []).filter(live).forEach(function (a) {
      var who = a.kind === 'unit' ? unitMembers(a.ref, a.withChildren) : a.kind === 'group' ? ((groups.filter(function (g) { return g.id === a.ref; })[0] || {}).members || []) : [a.ref];
      who.forEach(function (w) { add(w, a.level, a.kind === 'unit' ? { kind: 'unit', ref: a.ref, withChildren: !!a.withChildren } : { kind: a.kind, ref: a.ref }); });
    });
    (d.functions || []).filter(live).forEach(function (f) { add(f.person, f.fn === 'PM' ? 'manage' : f.fn === 'Obserwator' || f.fn === 'Audytor CRA' ? 'read' : 'collab', { kind: 'function', ref: f.fn }); });
    var par = d.parent ? projectById[d.parent] : null;
    if (par) {
      var narrow = d.narrow || [], NONE = 0;
      // the strictest narrowing that hits this source of the person: null (none hits), 'none', 'read' or 'collab'
      var capOf = function (person, src) {
        var best = null;
        narrow.forEach(function (n) {
          var hit = n.kind === 'person' ? n.ref === person && (!n.only || n.only === src.kind) : (n.kind === src.kind && n.ref === src.ref) ||
            (n.kind === 'unit' && ['function', 'person', 'inherited', 'owner'].indexOf(src.kind) >= 0 && unitMembers(n.ref, false).indexOf(person) >= 0);
          if (!hit) return;
          var c = n.level || 'none';
          if (best === null || (c === 'none' ? NONE : LEVEL_RANK[c]) < (best === 'none' ? NONE : LEVEL_RANK[best])) best = c;
        });
        return best;
      };
      accessOf(par).forEach(function (e) {
        var lv = null, cut = false, via = [];
        e.sources.forEach(function (s) {
          var c = capOf(e.person, s), l = s.level || e.level;
          if (c === 'none') { cut = true; return; }
          if (c && LEVEL_RANK[c] < LEVEL_RANK[l]) { l = c; cut = true; }
          if (!lv || LEVEL_RANK[l] > LEVEL_RANK[lv]) lv = l;
          if (!via.some(function (v) { return v.kind === s.kind && v.ref === s.ref; })) via.push({ kind: s.kind, ref: s.ref });
        });
        if (lv) add(e.person, lv, { kind: 'inherited', ref: par.id, via: via, narrowed: cut });
      });
    }
    return Object.keys(map).map(function (k) { return map[k]; }).sort(function (a, b) { return LEVEL_RANK[b.level] - LEVEL_RANK[a.level] || (a.person < b.person ? -1 : 1); });
  }
  function effectiveAccess(pid) { return accessOf(projectById[pid] || null); }
  inactiveProjects.forEach(function (p) { p.kind = 'project'; p.type = p.template; if (p.client) { p.clientId = p.client; p.client = p.company = 'company:' + p.client; } else { p.client = null; p.clientId = null; p.contract = p.contract || null; } p.access = p.access || []; p.modules = (p.modules || types[p.template].modules).slice(); p.children = []; p.fullName = p.name; });

  // =============================================================================
  // Data and search of a project (RAG): flows, model aliases, the embedding alias and the TentaGraf switches. One source for
  // P04 "Dane i wyszukiwanie", P03 (processing, graph) and P18 (Chat): settings per project from rag.of(id)
  // =============================================================================
  var RAG_FLOWS = {
    ingest: [{ id: 'core:rag-ingest', name: 'Ingest RAG', factory: true, edited: null }, { id: 'flow:ingest-ocr', name: 'Ingest z OCR skanów (Solutio)', factory: false, by: 'jw' }],
    search: [{ id: 'core:rag-agentic', name: 'Wyszukiwanie agentowe', factory: true, edited: { at: '2026-11-28', by: 'jw', what: 'reranker: keep_top 8 zamiast 12 (fabrycznie)' } }, { id: 'flow:search-legal', name: 'Wyszukiwanie w przepisach (artykuły i paragrafy)', factory: false, by: 'mk' }]
  };
  var RAG_MODELS = [['', 'Domyślny projektów: alias rag-llm → gemma-3-27b'], ['rag-llm', '↪ rag-llm → gemma-3-27b (lokalny)'], ['projekt-poufny', '↪ projekt-poufny → qwen3-30b-a3b (lokalny)'], ['gpt-oss-120b', 'gpt-oss-120b (lokalny)'], ['qwen3-coder', 'qwen3-coder (lokalny)']];
  var RAG_REASONING = [['', 'Domyślny modelu'], ['none', 'none'], ['low', 'low'], ['medium', 'medium'], ['high', 'high']];
  var ragSettings = {};
  var rag = { embeddings: 'rag-embeddings', flows: RAG_FLOWS, models: RAG_MODELS, reasoning: RAG_REASONING,
    of: function (pid) { return ragSettings[pid] || (ragSettings[pid] = { ingest: 'core:rag-ingest', search: 'core:rag-agentic', model: pid === 'nextapp' ? 'projekt-poufny' : '', reasoning: 'low', graph: pid !== 'przetargi', graphSearch: true }); } };

  // =============================================================================
  // Chat (P18) of the projects other than NextApp (its conversations are drawn by P18 from its own data elements) and the agents
  // that are members of each project (P25); text tokens: [n] footnote [itemId, fragment], {kind:id|label} link
  // =============================================================================
  var chats = {
    tentaflow: [
      { id: 't1', title: 'Parowanie węzłów mesh w 0.4', at: '2026-12-03T09:40', msgs: [
        { id: 't1q', role: 'user', at: '2026-12-03T09:38', text: 'Jak węzeł mesh dołącza do instalacji w 0.4?' },
        { id: 't1a', role: 'ai', at: '2026-12-03T09:40', text: 'Węzły łączą się przez QUIC i parują kluczami; opisuje to notatka o mesh [1] i architektura przepływów 0.4 [2]. Ponowne parowanie po zmianie klucza dodaje {task:TF-147}.', cites: { 1: ['tentaflow-5', 0], 2: ['tentaflow-3', 0] } }] },
      { id: 't2', title: 'Co wchodzi do 0.4.0-beta.2', at: '2026-12-02T16:10', msgs: [
        { id: 't2q', role: 'user', at: '2026-12-02T16:09', text: 'Co wchodzi do 0.4.0-beta.2?' },
        { id: 't2a', role: 'ai', at: '2026-12-02T16:10', text: 'Plan wydania 0.4.0-beta.2 [1] wymienia węzeł z limitem tokenów ({task:TF-142}, PR #88) i przypięcie wersji narzędzi w CI ({task:TF-137}). Raport testów beta.1 [2] nie zgłasza blokad.', cites: { 1: ['tentaflow-4', 0], 2: ['tentaflow-7', 0] } }] }
    ],
    en: [
      { id: 'e1', title: 'Zakres umowy UM-2025-031', at: '2026-12-03T08:50', msgs: [
        { id: 'e1q', role: 'user', at: '2026-12-03T08:49', text: 'Co obejmuje umowa z Energetyką?' },
        { id: 'e1a', role: 'ai', at: '2026-12-03T08:50', text: 'Umowa {contract:UM-2025-031} [1] ma część serwisową Premium 24/7 i część wdrożeniową z Aneksu 2; protokół odbioru środowiska testowego [2] zamyka pierwszy kamień 17.11.', cites: { 1: ['en-1', 0], 2: ['en-2', 0] } }] },
      { id: 'e2', title: 'Kto jest kontaktem eskalacyjnym', at: '2026-12-01T13:20', msgs: [
        { id: 'e2q', role: 'user', at: '2026-12-01T13:19', text: 'Do kogo eskalujemy przekroczenie terminu?' },
        { id: 'e2a', role: 'ai', at: '2026-12-01T13:20', text: 'Według listy kontaktów [1] kontaktem eskalacyjnym jest {person:pawlak|Agnieszka Pawlak}; ustalenia ze spotkania statusowego [2] to potwierdzają.', cites: { 1: ['en-4', 0], 2: ['en-5', 0] } }] }
    ]
,
    przetargi: [
      { id: 'p1', title: 'Kryteria oceny w przetargu Łódź', at: '2026-12-02T11:05', msgs: [
        { id: 'p1q', role: 'user', at: '2026-12-02T11:04', text: 'Jakie są kryteria oceny ofert w przetargu Łódź - ewidencja szaf?' },
        { id: 'p1a', role: 'ai', at: '2026-12-02T11:05', text: 'SWZ podaje kryteria: cena 60% i funkcjonalność [1]. Wymagania funkcjonalne i liczbę szaf opisuje OPZ [2], a pytania wykonawców o integrację z systemem zgłoszeń wyjaśnia dokument z odpowiedziami zamawiającego [3].', cites: { 1: ['t-58', 0], 2: ['t-57', 0], 3: ['t-60', 0] } }] },
      { id: 'p2', title: 'Kary umowne we wzorach umów', at: '2026-11-27T14:30', msgs: [
        { id: 'p2q', role: 'user', at: '2026-11-27T14:29', text: 'Czy wzory umów z przetargów mają kary za SLA?' },
        { id: 'p2a', role: 'ai', at: '2026-11-27T14:30', text: 'Tak: wzory umów z Łodzi [1] i z Rzeszowa [2] zawierają kary umowne i SLA. Kwoty porównaj z kalkulacją kosztów [3].', cites: { 1: ['t-63', 0], 2: ['t-55', 0], 3: ['t-61', 0] } }] }
    ]
  };
  // agents that are members of a project (P25) and what they did there
  var projectAgents = {
    nextapp: { agents: ['ag-test', 'ag-sec', 'ag-review', 'ag-dev', 'ag-explore', 'ag-doc'] },
    tentaflow: { agents: ['ag-review', 'ag-dev', 'ag-sec', 'ag-doc', 'ag-explore'], history: [
      { id: 'th1', at: '2026-12-03T10:12', agent: 'ag-review', what: 'Pierwszy przegląd PR #88 (TF-142): 2 uwagi do limitu tokenów', ref: 'mr:pr-88', res: ['info', 'uwagi w PR'], dec: null },
      { id: 'th2', at: '2026-12-03T07:52', agent: 'ag-explore', what: 'Przebieg #45 testu agentowego „Kreator usług i panel projektu”', ref: null, res: ['ok', 'bez znalezisk'], dec: null },
      { id: 'th3', at: '2026-12-02T18:02', agent: 'ag-sec', what: 'Triage F-2014 (rustls-webpki, osv-scanner): affected, aktualizacja w TF-137', ref: 'finding:F-2014', res: ['warn', 'do decyzji'], dec: { state: 'czeka', who: 'jm', what: 'decyzja PSO o terminie aktualizacji' } }] },
    en: { agents: ['ag-doc', 'ag-explore'], history: [
      { id: 'eh1', at: '2026-12-02T14:41', agent: 'ag-explore', what: 'Przebieg #44 testu UAT wdrożenia DCIM: 1 znalezisko (brak punktu pomiarowego rzędu B7)', ref: null, res: ['warn', '1 do weryfikacji'], dec: { state: 'czeka', who: 'ak', what: 'weryfikacja z inżynierem klienta' } },
      { id: 'eh2', at: '2026-12-01T16:30', agent: 'ag-doc', what: 'Szkic instrukcji stanowiskowej dla operatorów Energetyki z danych projektu', ref: null, res: ['info', 'szkic'], dec: null }] }
  };
  projectAgents.wd = projectAgents.en;

  // =============================================================================
  // Lookups
  // =============================================================================
  function index(list, key) { var m = {}; list.forEach(function (x) { m[x[key]] = x; }); return m; }
  var personById = index(people.concat(agents, persons), 'id'), projectById = index(projects.concat(inactiveProjects), 'id'), clientById = index(companies, 'id');
  var taskByKey = index(tasks.concat(tfTasks, wdTasks), 'key'), ticketByKey = index(tickets, 'key'), findingByKey = index(findings.concat(tfFindings, closedFindings), 'key'), psirtByKey = index(psirt, 'key');
  var dealById = index(deals, 'id'), offerById = index(offers, 'id'), activityById = index(activities, 'id');
  // the next version of the offer of a deal: a draft that starts with the lines of the version it is made from (or empty)
  function addOffer(dealId, base, author) {
    var d = dealById[dealId], v = 'v' + (d.offers.length + 1);
    var o = sumOffer({ id: dealId + '-' + v, kind: 'offer', deal: dealId, version: v, date: NOW.slice(0, 10), state: 'robocza', author: author,
      lines: base ? base.lines.map(function (l) { return { what: l.what, qty: l.qty, unit: l.unit, cost: l.cost, price: l.price }; }) : [] });
    offers.push(o); offerById[o.id] = o; d.offers.push(o.id);
    return o;
  }
  function removeOffer(id) {
    var o = offerById[id], d = dealById[o.deal];
    offers.splice(offers.indexOf(o), 1); delete offerById[id]; d.offers.splice(d.offers.indexOf(id), 1);
    var s = salesState(); delete s.offers[id]; saveSales(s); patchDeal(d.id, { offers: d.offers });
  }
  var itemById = index(nextappItems.concat(tenderItems), 'id'), releaseByV = index(releases, 'v'), mrById = index(mrs, 'id'), procById = index(procedures, 'id');
  var envById = index(envs, 'id'), roundById = index(testRounds, 'id'), commitById = index(commitments, 'id'), riskById = index(risks, 'id');
  var msById = index(deployment.milestones, 'id'), installById = index(installs, 'id'), rmById = index(roadmap.items, 'id'), verifyById = index(verifyQueue, 'id'), dutyById = index(duties, 'id');
  var contractById = index(contracts, 'id'), componentById = index(sbom.components.concat(tfSbom.components), 'id'), incidentByKey = index(incidents, 'key');
  function itemsOf(pid) {
    if (pid === 'nextapp') return nextappItems;
    if (pid === 'przetargi') return tenderItems;
    var pp = projectById[pid];
    // a client project with subprojects shows its own elements and theirs ("z podprojektami")
    if (pp && pp.children.length && !otherItems[pid]) { otherItems[pid] = genProjectItems(pid); otherItems[pid].forEach(function (it) { itemById[it.id] = it; }); }
    if (!otherItems[pid]) { otherItems[pid] = genProjectItems(pid); otherItems[pid].forEach(function (it) { itemById[it.id] = it; }); }
    return otherItems[pid];
  }
  var KINDS = {
    person: function (id) { return personById[id]; }, agent: function (id) { return personById[id]; }, project: function (id) { return projectById[id]; }, client: function (id) { return clientById[String(id).replace(/^company:/, '')]; },
    task: function (k) { return taskByKey[k]; }, ticket: function (k) { return ticketByKey[k]; }, finding: function (k) { return findingByKey[k] || addedFindings.filter(function (f) { return f.key === k; })[0]; }, psirt: function (k) { return psirtByKey[k]; },
    item: function (id) { return itemById[id]; }, release: function (v) { return releaseByV[v]; }, mr: function (id) { return mrById[id]; }, proc: function (id) { return procById[id]; },
    env: function (id) { return envById[id]; }, round: function (id) { return roundById[id]; }, commitment: function (id) { return commitById[id]; }, risk: function (id) { return riskById[id]; },
    milestone: function (id) { return msById[id]; }, install: function (id) { return installById[id]; }, roadmap: function (id) { return rmById[id]; }, verify: function (id) { return verifyById[id]; },
    duty: function (id) { return dutyById[id]; }, contract: function (id) { return contractById[id]; }, component: function (id) { return componentById[id]; }, incident: function (k) { return incidentByKey[k]; },
    company: function (id) { return clientById[id]; }, deal: function (id) { return dealById[id]; }, doc: function (id) { return documents.filter(function (x) { return x.id === id; })[0]; },
    repo: function (id) { return repos.filter(function (x) { return x.id === id; })[0]; }, offer: function (id) { return offerById[id]; }, activity: function (id) { return activityById[id]; }
  };
  // ----- per project: what a module shows for the project of the panel (never the data of another project) -----
  function familyOf(pid) { var p = projectById[pid]; return p ? [pid].concat(p.children) : []; }
  // tasks of a project: NextApp and TentaFlow have their own boards; WD its deployment tasks; a maintenance project works on tickets
  function tasksOf(pid, withChildren) {
    var ids = withChildren ? familyOf(pid) : [pid];
    return tasks.concat(tfTasks, wdTasks).filter(function (t) { return ids.indexOf(t.project) >= 0; });
  }
  // tickets: the product board shows every ticket its bugs resolve; a client project those of its company (with subprojects)
  function ticketsOf(pid, withChildren) {
    var p = projectById[pid];
    if (!p) return [];
    if (pid === 'nextapp') return tickets;
    if (p.template === 'produkt') return [];
    var ids = withChildren ? familyOf(pid) : [pid];
    return tickets.filter(function (t) { return ids.indexOf(t.project) >= 0 || (withChildren && p.children.length && 'company:' + t.client === p.client); });
  }
  // TentaGraf of a project, one source for P03, P04 and P28: items ready with fragments are eligible, those with a graph give
  // passages (their fragments) and facts; "fragments" counts every fragment of the project
  // facts of one element: measured (graphFacts) or, for elements of the other projects, about 3 per fragment
  function graphFactsOf(r) { return r.graphFacts !== undefined ? r.graphFacts : Math.round((r.chunks || 0) * 3); }
  function graphOf(pid) {
    var items = itemsOf(pid), eligible = items.filter(function (r) { return (r.chunks || 0) > 0 && STATE_GROUP[r.state] === 'ready'; });
    var withG = eligible.filter(function (r) { return r.state !== 'bez-grafu'; }), passages = 0, facts = 0, fragments = 0;
    withG.forEach(function (r) { passages += r.chunks || 0; facts += graphFactsOf(r); });
    items.forEach(function (r) { fragments += r.chunks || 0; });
    return { eligible: eligible.length, withGraph: withG.length, ready: eligible.length, passages: passages, facts: facts, fragments: fragments, items: items.length };
  }
  function findingsOf(pid) { return pid === 'nextapp' ? findings.concat(closedFindings) : pid === 'tentaflow' ? tfFindings : []; }
  function sbomOf(pid) { return pid === 'nextapp' ? sbom : pid === 'tentaflow' ? tfSbom : null; }
  function releasesOf(pid) { var prod = pid === 'tentaflow' ? 'tentaflow' : pid === 'nextapp' ? 'nextapp' : null; return prod ? releases.filter(function (r) { return (r.product || 'nextapp') === prod; }) : []; }
  function linesOf(pid) { return lines.filter(function (l) { return l.product === pid; }); }
  function activitiesOf(pid, withChildren) { var ids = withChildren ? familyOf(pid) : [pid]; return activities.filter(function (a) { return ids.indexOf(a.project) >= 0; }); }
  // the project tree: roots in order, children under their parent
  function projectTree() { return projects.filter(function (p) { return !p.parent; }).map(function (p) { return { project: p, children: p.children.map(function (id) { return projectById[id]; }) }; }); }
  // graph facts of TentaGraf per element (what deleting it takes): measured for the specification, about 3 per fragment otherwise
  var GRAPH_FACTS = { 'd-spec': 1840 };
  function graphFactsOf(it) { return GRAPH_FACTS[it.id] !== undefined ? GRAPH_FACTS[it.id] : ['bez-grafu', 'pominiete', 'blad', 'czeka'].indexOf(it.state) >= 0 ? 0 : Math.round((it.chunks || 0) * 3); }
  nextappItems.concat(tenderItems).forEach(function (it) { it.graphFacts = graphFactsOf(it); });
  function entity(ref) {
    var i = String(ref).indexOf(':'), kind = ref.slice(0, i), id = ref.slice(i + 1);
    return KINDS[kind] ? KINDS[kind](id) || null : null;
  }

  // =============================================================================
  // Module ML Studio (P26): ML Studio projects linked to "Detekcja anomalii zasilania", the catalogue, members, mapping
  // =============================================================================
  var mlItems = itemsOf('ml-anomalie');
  function mlItem(n) { return mlItems[n - 1].id; }
  var LOSS = [0.92, 0.71, 0.58, 0.49, 0.44, 0.4, 0.37, 0.35, 0.33, 0.315, 0.302, 0.291, 0.283, 0.276, 0.27];
  var ML = [
    { id: 'mls-pdu', name: 'Anomalie zasilania PDU', kind: 'Dane tabelaryczne i anomalie', mlId: 'mls-7c21', since: '2026-09-15', by: 'pz', synced: '2026-12-03T10:02',
      models: [
        { v: 'v3', state: 'trening', epoch: LOSS.length, epochs: 24, loss: LOSS.slice(), started: '2026-12-03T10:12', by: 'pz', node: 'atlas', gpu: 'NVIDIA RTX 4090', snapshot: '02.12 06:00', algo: 'autoenkoder LSTM z progiem dynamicznym' },
        { v: 'v2', state: 'produkcja', since: '2026-11-18', trained: '2026-11-14T16:40', by: 'pz', node: 'atlas', snapshot: '10.11 06:00', algo: 'autoenkoder LSTM', deploy: 'przepływ „Alarmy zasilania” na węźle helios', decided: 'pz',
          m: { f1: 0.89, p: 0.91, r: 0.87, aucpr: 0.93, fa: 1.2 } },
        { v: 'v1', state: 'archiwalny', trained: '2026-09-30T11:00', by: 'pz', node: 'atlas', snapshot: '25.09 06:00', algo: 'Isolation Forest', m: { f1: 0.81, p: 0.84, r: 0.78, aucpr: 0.86, fa: 3.4 } }
      ],
      data: [{ item: mlItem(1), role: 'cechy: pomiary co 1 min', rows: 2418000, snap: '02.12 06:00', dir: 'in' }, { item: mlItem(5), role: 'etykiety anomalii', labels: [1312, 1398], snap: '02.12 06:00', dir: 'in' },
        { item: mlItem(2), role: 'opis cech (kontekst)', snap: '28.11', dir: 'in' }, { item: mlItem(4), role: 'progi alarmów', snap: '28.11', dir: 'in' },
        { item: mlItem(3), role: 'raport treningu v2', dir: 'out' }, { item: mlItem(6), role: 'raport walidacji v2', dir: 'out' }] },
    { id: 'mls-load', name: 'Prognoza obciążenia serwerowni', kind: 'Szeregi czasowe', mlId: 'mls-9e04', since: '2026-11-27', by: 'pz', synced: '2026-12-03T10:02', models: [],
      note: 'Trening ruszy po zatwierdzeniu etykiet szczytów obciążenia (zadanie w ML Studio).', data: [{ item: mlItem(1), role: 'cechy: pomiary co 15 min', rows: 161200, snap: 'czeka na etykiety', dir: 'in', wait: true }] }
  ];
  // ML Studio projects the signed-in person may link (the catalogue of ML Studio; owners from the organisation)
  var CATALOG = [
    { id: 'mls-hvac', mlId: 'mls-3a18', name: 'Detekcja anomalii HVAC', kind: 'Dane tabelaryczne i anomalie', owner: 'mk', models: 2 },
    { id: 'mls-bms', mlId: 'mls-51f0', name: 'Klasyfikacja alarmów BMS', kind: 'Fine-tuning LLM', owner: 'jw', models: 1 },
    { id: 'mls-pdu', name: 'Anomalie zasilania PDU', kind: 'Dane tabelaryczne i anomalie', owner: 'pz', models: 3 },
    { id: 'mls-load', name: 'Prognoza obciążenia serwerowni', kind: 'Szeregi czasowe', owner: 'pz', models: 0 }
  ];
  var MEMBERS = [
    { who: 'pz', fn: 'PM', note: 'prowadzi projekt' }, { who: 'ak', fn: 'Obserwator', note: 'PM organizacji; projekt prowadzi Piotr Zieliński' }, { who: 'ps', fn: 'Developer' },
    { who: 'jw', fn: 'DevOps', manual: { role: 'ed', by: 'mk', at: '2026-10-12' } }, { who: 'ew', fn: 'Tester' }, { who: 'ag-test', fn: 'Agent', agent: true }
  ];
  var MAP = [['PM', 'ed'], ['Developer', 'ed'], ['DevOps', 'ed'], ['Tester', 'view'], ['Obserwator', 'view']];
  var ml = { 'ml-anomalie': { links: ML, catalog: CATALOG, members: MEMBERS, map: MAP } };

  // =============================================================================
  // Facts for data-bind: computed from the data, never typed by hand
  // =============================================================================
  function count(list, fn) { return list.filter(fn).length; }
  function stateCount(list, group) { return count(list, function (it) { return STATE_GROUP[it.state] === group; }); }
  var totalBytes = nextappItems.reduce(function (s, it) { return s + it.bytes; }, 0);
  var bySev = function (s) { return count(findings, function (f) { return f.sev === s; }); };
  var procCount = {};
  procedures.forEach(function (p) { procCount[p.id] = p.inProgress; });
  procCount['zgloszenie-sla'] = tickets.length;
  procCount.podatnosc = psirt.length;
  // releases of both products run the release procedure (NextApp 2.5.0 and 2.4.4, TentaFlow 0.4.0-beta.2)
  procCount.wydanie = count(releases, function (r) { return r.state === 'stabilizacja' || r.state === 'planowane'; });
  // the budget approval of an offer runs while an offer waits for it
  procCount['akceptacja-budzetu'] = count(offers, function (o) { return o.approval && o.approval.state === 'czeka'; });
  procedures.forEach(function (p) { p.inProgress = procCount[p.id]; });
  var nowMin = toMin(NOW);
  var line23 = lines.filter(function (l) { return l.id === '2.3'; })[0];
  var annexBy = function (s) { return count(annex, function (a) { return a.state === s; }); };
  var psirt14 = psirtByKey['SEC-2026-014'];
  var facts = {
    org: { name: org.name },
    data: { total: nextappItems.length, ready: stateCount(nextappItems, 'ready'), busy: stateCount(nextappItems, 'busy'), errors: stateCount(nextappItems, 'error'), skipped: stateCount(nextappItems, 'skipped'), size: fmtBytes(totalBytes) },
    przetargi: { items: tenderItems.length },
    sla: { atRisk: count(tickets, function (t) { return t.risk === 'zagrozone'; }), breached: count(tickets, function (t) { return t.risk === 'przekroczone'; }), paused: count(tickets, function (t) { return t.risk === 'pauza'; }),
      ok: count(tickets, function (t) { return t.risk === 'ok'; }), open: tickets.length, newCount: count(tickets, function (t) { return t.isNew; }),
      attention: count(tickets, function (t) { return t.risk !== 'ok'; }),
      // the same sets on every screen (keys in dashboard order)
      lists: (function () { var m = { zagrozone: [], przekroczone: [], pauza: [], ok: [] }; tickets.forEach(function (t) { m[t.risk].push(t.key); }); return m; })() },
    security: { open: findings.length, critical: bySev('Critical'), high: bySev('High'), medium: bySev('Medium'), low: bySev('Low'), gate: 'czeka', gateBlocker: 'F-1042',
      vexPending: count(findings, function (f) { return f.vex && f.vex.status === 'not_affected' && !f.vex.decision; }) },
    psirt: { open: psirt.length, reportLeft: fmtDur(toMin(psirt14.clocks.report.due) - nowMin, '24/7'), finalLeft: fmtDur(toMin(psirt14.clocks.final.due) - nowMin, '24/7') },
    sbom: { total: sbom.total, direct: sbom.direct, transitive: sbom.transitive, added: sbom.vs.added, removed: sbom.vs.removed, changed: sbom.vs.changed, review: sbom.review },
    lines: { l23DaysLeft: Math.round((toMin(line23.supportTo) + 1440 - nowMin) / 1440) - 1, l23Clients: count(installs, function (i) { return /^2\.3/.test(i.version); }) },
    tasks: { open: count(tasks, function (t) { return t.type !== 'epic' && ['gotowe', 'wydanie'].indexOf(t.step) < 0; }), verify: verifyQueue.length },
    procedures: procCount,
    cra: { total: annex.length, met: annexBy('ok'), partial: annexBy('czesciowo'), missing: annexBy('brak'), docs: cra.docs.total, docsReady: cra.docs.ready, samm: cra.samm.value, sammTarget: cra.samm.target },
    report: { tickets: slaReport.tickets, p1p2: slaReport.p1p2, p1p2Ok: slaReport.p1p2Ok, pct: slaReport.pct, credit: slaReport.credit },
    git: { gitlab: git.gitlab.linked + ' z ' + git.gitlab.accounts, github: git.github.linked + ' z ' + git.github.accounts },
    inbox: { unread: count(inbox, function (n) { return n.unread; }) },
    sprint: { day: projectById.nextapp.sprint.day, days: projectById.nextapp.sprint.days },
    clients: { count: count(companies, function (c) { return !!c.contract; }) },
    contracts: { count: contracts.length },
    sales: { deals: deals.length, weighted: deals.reduce(function (a, d) { return a + d.weighted; }, 0), offersPending: count(offers, function (o) { return o.approval && o.approval.state === 'czeka'; }) },
    testRound: { progress: (function (r) { return Math.round((r.passed + r.failed) / (r.total - r.blocked) * 100); })(roundById['tr-250rc2']) },
    services: { running: count(securityServices, function (x) { return x.state === 'dziala'; }), missing: count(securityServices, function (x) { return x.state !== 'dziala' && !x.optional; }), total: securityServices.length }
  };

  releaseByV['2.5.0'].gates[0].note = 'runda 2.5.0-rc.2: ' + facts.testRound.progress + '%';

  // =============================================================================
  // Projects created in the session (P35 "Nowy projekt"): D.addProject(o) gives the project the fields of the data contract,
  // joins the index, the parent's children and the recent list, so the tree, the switcher, P02 and P04 show it on every
  // screen. The added projects are kept in localStorage (pj.data.added) and replayed on load; ?reset=1 drops them.
  // o: { name, template, key, parent, client, contract, unit, about, modules, access[], functions[], narrow[], owner, pm, matrix }
  // =============================================================================
  var ADDED_KEY = 'pj.data.added', PL_ASCII = { 'ą': 'a', 'ć': 'c', 'ę': 'e', 'ł': 'l', 'ń': 'n', 'ó': 'o', 'ś': 's', 'ź': 'z', 'ż': 'z' };
  function slug(s) { return String(s || '').toLowerCase().replace(/[ąćęłńóśźż]/g, function (c) { return PL_ASCII[c]; }).replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 24) || 'projekt'; }
  // outside a browser (node checks of the data) there is no storage: nothing is kept or replayed
  var STORE = typeof document !== 'undefined' && typeof localStorage !== 'undefined' ? localStorage : null;
  function addedList() { try { return STORE ? JSON.parse(STORE.getItem(ADDED_KEY) || '[]') : []; } catch (e) { return []; } }
  function storeAdded(list) { try { if (STORE) STORE.setItem(ADDED_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked */ } }
  function addProject(o, keep) {
    o = JSON.parse(JSON.stringify(o || {}));
    var tid = types[o.template] ? o.template : types[o.type] ? o.type : 'pusty', parent = o.parent ? projectById[o.parent] : null;
    var id = o.id && !projectById[o.id] ? o.id : null;
    if (!id) { var base = slug(o.key || o.name), n = 1; id = base; while (projectById[id]) id = base + '-' + (++n); }
    var extra = {};
    Object.keys(o).forEach(function (k) { if (['id', 'name', 'template', 'type', 'key', 'kind', 'children', 'fullName', 'company', 'clientId'].indexOf(k) < 0) extra[k] = o[k]; });
    // a subproject takes the client and the contract of its parent unless it names its own
    if (parent && extra.client === undefined) { extra.client = parent.clientId; if (extra.contract === undefined) extra.contract = parent.contract || null; }
    var p = project(id, o.name || 'Nowy projekt', tid, o.key || null, extra);
    p.parent = parent ? parent.id : null;
    p.modules = (o.modules || types[tid].modules).slice();
    p.access = o.access || []; p.narrow = o.narrow || []; p.functions = o.functions || [];
    var pmFn = p.functions.filter(function (f) { return f.fn === 'PM'; })[0];
    p.pm = o.pm || (pmFn ? pmFn.person : p.owner || 'ak');
    p.status = 'active'; p.lifecycle = 'active'; p.children = []; p.created = o.created || NOW;
    if (parent) p.inherit = o.inherit || { modules: false, types: true, priv: false };
    p.fullName = parent ? parent.name + ' › ' + p.name : p.name;
    // P04 lists the people from PJ_DATA.members: one row per person with the functions of the project
    if (!members[id]) {
      // the owner leads the list (as PM when no function is given: the owner of a sharing-only project)
      var rows = {}, order = [], own = p.owner || p.pm;
      if (own) { rows[own] = [own, [], { owner: true, admin: true }]; order.push(own); }
      p.functions.forEach(function (f) {
        if (!rows[f.person]) { rows[f.person] = [f.person, [], {}]; order.push(f.person); }
        if (rows[f.person][1].indexOf(f.fn) < 0) rows[f.person][1].push(f.fn);
        if (f.expires) rows[f.person][2].until = f.expires;
        if (f.admin) rows[f.person][2].admin = true;
      });
      if (own && !rows[own][1].length) rows[own][1].push('PM');
      members[id] = order.map(function (pid) { var r = rows[pid]; return [r[0], r[1].join(','), r[2]]; });
    }
    projects.push(p); projectById[id] = p;
    if (parent && parent.children.indexOf(id) < 0) parent.children.push(id);
    var ri = recentProjects.indexOf(id); if (ri >= 0) recentProjects.splice(ri, 1);
    recentProjects.unshift(id); if (recentProjects.length > 5) recentProjects.length = 5;
    if (keep !== false) { o.id = id; o.created = p.created; var list = addedList(); list.push(o); storeAdded(list); }
    return p;
  }
  // undo of a creation: the project leaves the index, its parent and the stored list
  function removeProject(id) {
    var p = projectById[id];
    if (!p || p.children.length) return false;
    projects.splice(projects.indexOf(p), 1); delete projectById[id]; delete members[id];
    if (p.parent && projectById[p.parent]) projectById[p.parent].children = projectById[p.parent].children.filter(function (x) { return x !== id; });
    var ri = recentProjects.indexOf(id); if (ri >= 0) recentProjects.splice(ri, 1);
    storeAdded(addedList().filter(function (x) { return x.id !== id; })); removeHandover(id);
    addedTasks().filter(function (t) { return t.project === id; }).forEach(function (t) { removeTask(t.key); });
    return true;
  }
  // ----- Handovers: what a project took from Sprzedaż (S02). One record per project, kept in pj.data.sales -----
  // rec: {project, deal, offer, version, at, from, pm, revenue, days, lines, reqs, docs, people, terms, stages, solution, note, insight: {team, people}}
  // Finanse starts with the amount of the accepted offer and the invoices of the stages; the cost and the margin stay in Sprzedaż.
  function handover(pid) { return handovers[pid] || null; }
  function useHandover(h) {
    handovers[h.project] = h;
    if (!budgets[h.project] || budgets[h.project].handed) budgets[h.project] = { project: h.project, handed: true, baseline: { from: h.version ? 'Oferta ' + h.version + ' przyjęta ' + fmtDay(h.accepted || h.at) : 'Kwota szansy', revenue: h.revenue, cost: null, days: h.days || 0 }, costs: [], time: [], spent: 0, progress: 0,
      invoices: h.stages.map(function (s) { return ['', s.date, s.name, Math.round(h.revenue * s.pct / 100), 'zaplanowana', s.id]; }) };
  }
  function fmtDay(iso) { return iso.slice(8, 10) + '.' + iso.slice(5, 7) + '.' + iso.slice(0, 4); }
  function putHandover(h) { useHandover(h); var s = salesState(); s.handovers = (s.handovers || []).filter(function (x) { return x.project !== h.project; }).concat([plain(h)]); saveSales(s); }
  // ----- The approved plan of a project (P39 -> P07): {streams, milestones, tasks in the shape of deploymentTasks, req}; WD has its own -----
  var projectPlans = {};
  function plan(pid) { return pid === 'wd' ? { streams: deployment.streams, milestones: deployment.milestones, tasks: deploymentTasks } : projectPlans[pid] || null; }
  function usePlan(pid, x) { projectPlans[pid] = x; x.milestones.forEach(function (m) { msById[m.id] = m; }); }
  function putPlan(pid, x) { usePlan(pid, x); var s = salesState(); s.plans = s.plans || {}; s.plans[pid] = plain(x); saveSales(s); }
  function removePlan(pid) { var x = projectPlans[pid], s; if (!x) return; x.milestones.forEach(function (m) { delete msById[m.id]; }); delete projectPlans[pid]; s = salesState(); if (s.plans) delete s.plans[pid]; saveSales(s); }
  // work on a plan that is not approved yet (P39): when the analysis started, what was picked, the edited draft
  function planDraft(pid) { return (salesState().drafts || {})[pid] || null; }
  function putPlanDraft(pid, x) { var s = salesState(); s.drafts = s.drafts || {}; if (x) s.drafts[pid] = plain(x); else delete s.drafts[pid]; saveSales(s); }
  function removeHandover(pid) {
    putPlanDraft(pid, null); removePlan(pid); if (!handovers[pid]) return; delete handovers[pid]; if (budgets[pid] && budgets[pid].handed) delete budgets[pid];
    var s = salesState(); s.handovers = (s.handovers || []).filter(function (x) { return x.project !== pid; }); saveSales(s);
  }
  // what a person sees of Sprzedaż inside a project: brak | zakres | budzet | pelny
  function insight(pid, who) { var h = handovers[pid]; if (!h) return 'brak'; return h.insight.people[who] || (effectiveAccess(pid).some(function (a) { return a.person === who; }) ? h.insight.team : 'brak'); }
  // amounts agreed with the client are visible in a project only from the level "budzet"; a project without a handover hides nothing
  function seesMoney(pid, who) { return !handovers[pid] || ['budzet', 'pelny'].indexOf(insight(pid, who)) >= 0; }
  // a company added by NIP (P35, register of companies) joins Kontakty the same way: lookups, the list and the storage
  var ADDED_CO_KEY = 'pj.data.addedCompanies';
  function addedCos() { try { return STORE ? JSON.parse(STORE.getItem(ADDED_CO_KEY) || '[]') : []; } catch (e) { return []; } }
  function storeCos(list) { try { if (STORE) STORE.setItem(ADDED_CO_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked */ } }
  function addCompany(c, keep) {
    var id = String(c.id).replace(/^company:/, '');
    if (clientById[id]) return clientById[id];
    var co = JSON.parse(JSON.stringify(c));
    co.id = id; co.ref = 'company:' + id; co.kind = 'company'; co.contacts = co.contacts || []; co.persons = co.persons || []; co.contract = co.contract || null;
    companies.push(co); clientById[id] = co;
    if (keep !== false) { var list = addedCos(); list.push(co); storeCos(list); }
    return co;
  }
  // a person of a client added on any screen: Kontakty is the one place they live in
  var ADDED_P_KEY = 'pj.data.addedPersons';
  function addedPeople() { try { return STORE ? JSON.parse(STORE.getItem(ADDED_P_KEY) || '[]') : []; } catch (e) { return []; } }
  function storePeople(list) { try { if (STORE) STORE.setItem(ADDED_P_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked */ } }
  function addPerson(x, keep) {
    var n = persons.length + 1, co; while (!x.id && personById['osoba-' + n]) n++;
    var p = contactPerson(x.id || 'osoba-' + n, x.name, x.company, x.title, x.email, x.phone); p.added = true;
    persons.push(p); personById[p.id] = p; co = clientById[p.company]; if (co) co.persons.push(p.id);
    if (keep !== false) storePeople(addedPeople().concat({ id: p.id, name: p.name, company: p.company, title: p.title, email: p.email, phone: p.phone }));
    return p;
  }
  function removePerson(id) {
    var p = personById[id], co; if (!p || !p.added) return;
    persons.splice(persons.indexOf(p), 1); delete personById[id]; co = clientById[p.company]; if (co) co.persons = co.persons.filter(function (x) { return x !== id; });
    storePeople(addedPeople().filter(function (x) { return x.id !== id; }));
  }
  function removeCompany(id) {
    id = String(id).replace(/^company:/, '');
    var co = clientById[id];
    if (!co || !co.isNew || projects.some(function (p) { return p.clientId === id; })) return false;
    companies.splice(companies.indexOf(co), 1); delete clientById[id];
    storeCos(addedCos().filter(function (x) { return x.id !== id; }));
    return true;
  }
  // Tasks created in the session ("Nowe zadanie" on any screen): kept in localStorage (pj.data.tasks) and replayed on load,
  // so the new task is on the board, in search and has its own card on P06. Fields starting with "__" are screen state.
  var TASKS_KEY = 'pj.data.tasks';
  function addedTasks() { try { return STORE ? JSON.parse(STORE.getItem(TASKS_KEY) || '[]') : []; } catch (e) { return []; } }
  function storeTasks(list) { try { if (STORE) STORE.setItem(TASKS_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked */ } }
  function plainTask(t) { var o = {}; Object.keys(t).forEach(function (k) { if (k.indexOf('__') !== 0) o[k] = t[k]; }); return o; }
  // A ticket registered in the session (P15 scene "nowe") joins the SLA dashboard on every screen; clocks are rebuilt from the stored arguments
  var TICKETS_KEY = 'pj.data.tickets';
  function addedTickets() { try { return STORE ? JSON.parse(STORE.getItem(TICKETS_KEY) || '[]') : []; } catch (e) { return []; } }
  function addTicket(a, keep) {
    var t = ticket(a.key, a.client, a.p, a.title, a.o);
    t.added = true; t.args = a;
    tickets.unshift(t); ticketByKey[t.key] = t;
    if (keep !== false) { try { if (STORE) STORE.setItem(TICKETS_KEY, JSON.stringify(addedTickets().concat([a]))); } catch (e) { /* storage blocked */ } }
    return t;
  }
  function removeTicket(key) {
    var t = ticketByKey[key];
    if (!t || !t.added) return false;
    tickets.splice(tickets.indexOf(t), 1); delete ticketByKey[key];
    try { if (STORE) STORE.setItem(TICKETS_KEY, JSON.stringify(addedTickets().filter(function (x) { return x.key !== key; }))); } catch (e) { /* storage blocked */ }
    return true;
  }
  function nextTaskKey(pid) {
    var prefix = (projectById[pid] && projectById[pid].key) || 'NA', max = prefix === 'NA' ? 236 : 0;
    Object.keys(taskByKey).forEach(function (k) { var m = k.split('-'); if (m[0] === prefix && +m[1] > max) max = +m[1]; });
    return prefix + '-' + (max + 1);
  }
  function addTask(t, keep) {
    t.kind = 'task'; t.added = true; t.created = t.created || NOW;
    tasks.push(t); taskByKey[t.key] = t;
    if (keep !== false) { var list = addedTasks(); list.push(plainTask(t)); storeTasks(list); }
    return t;
  }
  // a task created in the session can be taken back (undo, delete); the sample tasks stay
  function removeTask(key) {
    var t = taskByKey[key];
    if (!t || !t.added) return false;
    tasks.splice(tasks.indexOf(t), 1); delete taskByKey[key];
    storeTasks(addedTasks().filter(function (x) { return x.key !== key; }));
    return true;
  }
  // changes made on the card of a task (step, assignee, description) follow it to the board and the other screens: a created task is
  // stored whole, a sample task keeps only the fields the card can change (pj.data.taskPatch, replayed on load)
  var PATCH_KEY = 'pj.data.taskPatch', PATCH_FIELDS = ['step', 'who', 'stepNote', 'desc'];
  function patches() { try { return STORE ? JSON.parse(STORE.getItem(PATCH_KEY) || '{}') : {}; } catch (e) { return {}; } }
  function saveTask(t) {
    if (t.added) { storeTasks(addedTasks().map(function (x) { return x.key === t.key ? plainTask(t) : x; })); return; }
    var all = patches(), p = {};
    PATCH_FIELDS.forEach(function (k) { if (t[k] !== undefined) p[k] = t[k]; });
    all[t.key] = p;
    try { if (STORE) STORE.setItem(PATCH_KEY, JSON.stringify(all)); } catch (e) { /* storage blocked */ }
  }
  // Time logged on a task card (pj.data.timelog): the same records feed the week of the person in Czas, so both screens agree
  var TIMELOG_KEY = 'pj.data.timelog';
  function timeLog() { try { return STORE ? JSON.parse(STORE.getItem(TIMELOG_KEY) || '[]') : []; } catch (e) { return []; } }
  function writeTimeLog(list) { try { if (STORE) STORE.setItem(TIMELOG_KEY, JSON.stringify(list)); } catch (e) { /* storage blocked */ } }
  function logTime(e) { var l = timeLog(); l.push(e); writeTimeLog(l); return e; }
  function unlogTime(e) { writeTimeLog(timeLog().filter(function (x) { return !(x.task === e.task && x.who === e.who && x.at === e.at && x.min === e.min && x.desc === e.desc); })); }
  // Sales records of the session (pj.data.sales): deals created in Sprzedaż, changes of a deal (stage, value, offers), offers
  // (versions, lines, the decision on the budget) and contract drafts written in Umowy i SLA. Replayed on load so the chain
  // company -> deal -> offer -> contract -> project holds across screens; ?reset=1 drops it.
  var SALES_KEY = 'pj.data.sales', DEAL_FIELDS = ['title', 'stage', 'value', 'probability', 'close', 'source', 'next', 'lostWhy', 'lostAt', 'offers', 'project', 'since', 'owner', 'weighted', 'offerValue', 'people', 'team', 'signal', 'log'];
  function salesState() { var s = null; try { s = STORE ? JSON.parse(STORE.getItem(SALES_KEY) || 'null') : null; } catch (e) { s = null; } s = s || {}; s.newDeals = s.newDeals || []; s.deals = s.deals || {}; s.offers = s.offers || {}; s.contracts = s.contracts || []; s.activities = s.activities || []; return s; }
  function saveSales(s) { try { if (STORE) STORE.setItem(SALES_KEY, JSON.stringify(s)); } catch (e) { /* storage blocked */ } }
  function plain(o) { return JSON.parse(JSON.stringify(o)); }
  function addDeal(d, keep) {
    if (dealById[d.id]) return dealById[d.id];
    deals.push(d); dealById[d.id] = d;
    if (keep !== false) { var s = salesState(); s.newDeals.push(plain(d)); saveSales(s); }
    return d;
  }
  function removeDeal(id) {
    var d = dealById[id], s = salesState();
    if (!d || !s.newDeals.some(function (x) { return x.id === id; })) return;
    deals.splice(deals.indexOf(d), 1); delete dealById[id];
    s.newDeals = s.newDeals.filter(function (x) { return x.id !== id; }); delete s.deals[id]; saveSales(s);
  }
  function patchDeal(id, fields) {
    var d = dealById[id]; if (!d) return;
    var s = salesState(), p = s.deals[id] || {}, nd = s.newDeals.filter(function (x) { return x.id === id; })[0];
    DEAL_FIELDS.forEach(function (k) { if (k in fields) { d[k] = fields[k]; p[k] = plain({ v: fields[k] }).v; if (nd) nd[k] = p[k]; } });
    s.deals[id] = p; saveSales(s);
  }
  function putOffer(o) {
    if (!offerById[o.id]) { offers.push(o); offerById[o.id] = o; }
    var s = salesState(); s.offers[o.id] = plain(o); saveSales(s);
  }
  function addActivity(a, keep) {
    if (activityById[a.id]) return activityById[a.id];
    activities.push(a); activityById[a.id] = a;
    if (keep !== false) { var s = salesState(); s.activities.push(plain(a)); saveSales(s); }
    return a;
  }
  function removeActivity(id) {
    var a = activityById[id], s = salesState(); if (!a || !s.activities.some(function (x) { return x.id === id; })) return;
    activities.splice(activities.indexOf(a), 1); delete activityById[id]; s.activities = s.activities.filter(function (x) { return x.id !== id; }); saveSales(s);
  }
  function addContract(c, keep) {
    if (contractById[c.id]) return contractById[c.id];
    contracts.push(c); contractById[c.id] = c;
    var co = clientById[c.client]; if (co && !co.contract) co.contract = c.id;
    if (keep !== false) { var s = salesState(); s.contracts.push(plain(c)); saveSales(s); }
    return c;
  }
  function removeContract(id) {
    var c = contractById[id]; if (!c || !c.draft) return;
    contracts.splice(contracts.indexOf(c), 1); delete contractById[id];
    var s = salesState(); s.contracts = s.contracts.filter(function (x) { return x.id !== id; }); saveSales(s);
  }
  if (!(typeof location !== 'undefined' && /[?&]reset(=|&|$)/.test(location.search))) {
    (function () {
      var s = salesState();
      s.newDeals.forEach(function (d) { addDeal(d, false); });
      Object.keys(s.offers).forEach(function (id) { var o = s.offers[id]; if (offerById[id]) { Object.keys(o).forEach(function (k) { offerById[id][k] = o[k]; }); } else { offers.push(o); offerById[id] = o; } });
      Object.keys(s.deals).forEach(function (id) { var d = dealById[id]; if (d) Object.keys(s.deals[id]).forEach(function (k) { d[k] = s.deals[id][k]; }); });
      s.contracts.forEach(function (c) { addContract(c, false); });
      s.activities.forEach(function (x) { addActivity(x, false); });
    })();
    addedTasks().forEach(function (t) { if (!taskByKey[t.key]) addTask(t, false); });
    addedTickets().forEach(function (a) { if (!ticketByKey[a.key]) addTicket(a, false); });
    var patched = patches();
    Object.keys(patched).forEach(function (k) { var t = taskByKey[k]; if (t && !t.added) Object.keys(patched[k]).forEach(function (f) { t[f] = patched[k][f]; }); });
    addedCos().forEach(function (c) { addCompany(c, false); });
    addedPeople().forEach(function (p) { addPerson(p, false); });
    addedList().forEach(function (o) { addProject(o, false); });
    (salesState().handovers || []).forEach(function (h) { if (projectById[h.project]) useHandover(h); });
    var kept = salesState().plans || {}; Object.keys(kept).forEach(function (k) { if (projectById[k]) usePlan(k, kept[k]); });
  }

  // =============================================================================
  // Register of companies by NIP (mock of the public register): P35 and P34 "Nowa firma po NIP". 10 digits or null; a company
  // that is already in Kontakty comes back with inKontakty = its id; company is the record to add (isNew) or the existing one.
  // =============================================================================
  var REGISTRY = {
    '5830001234': { name: 'Elektrociepłownia Północ S.A.', short: 'EC Północ', city: 'Gdańsk' },
    '6762468820': { name: 'Centrum Danych Małopolska sp. z o.o.', short: 'CD Małopolska', city: 'Kraków' },
    '8133370011': { name: 'Port Lotniczy Rzeszów S.A.', short: 'Port Rzeszów', city: 'Rzeszów' }
  };
  function registryLookup(nip) {
    var d = String(nip || '').replace(/\D/g, '');
    if (d.length !== 10) return null;
    var fmt = d.slice(0, 3) + '-' + d.slice(3, 6) + '-' + d.slice(6, 8) + '-' + d.slice(8, 10);
    var known = companies.filter(function (c) { return String(c.nip || '').replace(/\D/g, '') === d; })[0] || null;
    // any other valid NIP answers with the first entry of the register (the mockup has no real register)
    var r = known ? { name: known.name, short: known.short, city: known.city || '' } : REGISTRY[d] || REGISTRY['5830001234'];
    return { nip: fmt, digits: d, name: r.name, short: r.short, city: r.city, country: 'PL', source: 'rejestr firm', inKontakty: known ? known.id : null,
      company: known || { id: 'nowa-' + d, ref: 'company:nowa-' + d, kind: 'company', name: r.name, short: r.short, nip: fmt, city: r.city, country: 'PL', tz: 'Europe/Warsaw', group: null, contract: null, contacts: [], persons: [], isNew: true } };
  }

  window.PJ_DATA = {
    NOW: NOW, org: org, me: 'ak', people: people, agents: agents, clients: clients, companies: companies, persons: persons, contracts: contracts, apps: apps,
    tfTasks: tfTasks, wdTasks: wdTasks, tfFindings: tfFindings, tfSbom: tfSbom, deploymentTasks: deploymentTasks, deals: deals, handovers: handovers, handover: handover, putHandover: putHandover, removeHandover: removeHandover, plan: plan, putPlan: putPlan, removePlan: removePlan, planDraft: planDraft, putPlanDraft: putPlanDraft, insight: insight, seesMoney: seesMoney, offers: offers, priceList: priceList, sumOffer: sumOffer, addOffer: addOffer, addDeal: addDeal, removeDeal: removeDeal, patchDeal: patchDeal, putOffer: putOffer, addActivity: addActivity, removeActivity: removeActivity, addContract: addContract, removeContract: removeContract, removeOffer: removeOffer, activities: activities, budgets: budgets,
    templates: templates, orgUnits: orgUnits, groups: groups, effectiveAccess: effectiveAccess, accessOf: accessOf, addProject: addProject, removeProject: removeProject, addTask: addTask, removeTask: removeTask, addTicket: addTicket, removeTicket: removeTicket, saveTask: saveTask, timeLog: timeLog, logTime: logTime, unlogTime: unlogTime, nextTaskKey: nextTaskKey, addCompany: addCompany, removeCompany: removeCompany, addPerson: addPerson, removePerson: removePerson, registryLookup: registryLookup, unitMembers: unitMembers, templateOf: function (pid) { var p = projectById[pid]; return p ? types[p.template] : null; },
    chats: chats, projectAgents: projectAgents, roadmapTf: roadmapTf, roadmapRd: roadmapRd, roles: roles, financeFunctions: financeFunctions, members: members, taskTypes: taskTypes, rag: rag, closedTickets: closedTickets, priorityMatrix: priorityMatrix, intakeMail: intakeMail, targets: TARGETS, inactiveProjects: inactiveProjects,
    documents: DOCUMENTS, documentList: documents, docTypes: TYPES, docTemplates: TEMPLATES, docAdminFix: ADMIN_FIX, repos: repos, ml: ml,
    reposOf: function (pid) { return repos.filter(function (r) { return r.project === pid; }); }, documentsOf: function (pid) { return DOCUMENTS[pid] || []; },
    platformInbox: platformInbox, inboxKind: inboxKind, retention: retention, trash: trash, orgTrash: orgTrash, projectCounts: projectCounts, linkedTasks: linkedTasks, agentTests: agentTests, halfDays: HALF_DAYS,
    tasksOf: tasksOf, ticketsOf: ticketsOf, graphOf: graphOf, graphFactsOf: graphFactsOf, findingsOf: findingsOf, sbomOf: sbomOf, releasesOf: releasesOf, linesOf: linesOf, activitiesOf: activitiesOf, projectTree: projectTree, familyOf: familyOf,
    company: function (id) { var k = String(id).replace(/^company:/, ''); return clientById[k] || companies.filter(function (c) { return c.id === k; })[0] || null; }, deal: function (id) { return dealById[String(id).replace(/^deal:/, '')] || null; }, offer: function (id) { return offerById[String(id).replace(/^offer:/, '')] || null; }, plans: plans, projects: projects, recentProjects: recentProjects, types: types, modules: modules,
    productModules: productModules, lines: lines, releases: releases, installs: installs, tasks: tasks, mrs: mrs, tickets: tickets, slaReport: slaReport, findings: findings, psirt: psirt, sbom: sbom,
    items: nextappItems, tenderItems: tenderItems, itemTypes: ITEM_TYPES, stateGroup: STATE_GROUP, roadmap: roadmap, deployment: deployment, commitments: commitments, risks: risks, cra: cra,
    procedures: procedures, incidents: incidents, holidays: HOLIDAY_LIST, securityServices: securityServices, meshNodes: meshNodes, testRounds: testRounds, verifyQueue: verifyQueue, envs: envs, git: git, inbox: inbox, work: work, duties: duties, typeLabel: TYPE_LABEL, calendars: CALENDARS,
    person: function (id) { return personById[id] || null; }, project: function (id) { return projectById[id] || null; }, client: function (id) { return clientById[String(id).replace(/^company:/, '')] || null; },
    task: function (k) { return taskByKey[k] || null; }, ticket: function (k) { return ticketByKey[k] || null; }, finding: function (k) { return findingByKey[k] || addedFindings.filter(function (f) { return f.key === k; })[0] || null; }, addedFindings: addedFindings,
    item: function (id) { return itemById[id] || null; }, release: function (v) { return releaseByV[v] || null; }, mr: function (id) { return mrById[id] || null; }, proc: function (id) { return procById[id] || null; },
    contract: function (id) { return contractById[id] || null; }, incident: function (k) { return incidentByKey[k] || null; }, itemsOf: itemsOf, entity: entity,
    time: { toMin: toMin, work: function (a, b, cal) { return workMinutes(toMin(a), toMin(b), cal); }, addWork: function (a, min, cal) { return isoOf(addWork(toMin(a), min, cal)); }, clock: clock, now: function () { return toMin(NOW); },
      holiday: function (iso) { return HOLIDAYS[String(iso).slice(0, 10)] || null; },
      isWorkday: function (iso) { var day = String(iso).slice(0, 10), wd = new Date(toMin(day) * 60000).getUTCDay(); return wd !== 0 && wd !== 6 && !HOLIDAYS[day]; } },
    fmt: { int: fmtInt, bytes: fmtBytes, date: fmtDate, dt: fmtDt, timeOrDt: fmtTimeOrDt, dur: fmtDur, plural: plural },
    rng: rng, facts: facts
  };
})();
