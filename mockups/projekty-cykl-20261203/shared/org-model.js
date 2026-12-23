// ===== File: org-model.js - the organisation structure of the mockups (window.ORG): units, positions, people, covers, history =====
//
// One model for every screen that asks "who": the structure editor (O01), the process steps and the approvals.
// A state is a plain object of maps (units, pos, asg, types, roles). Every change is made on a copy, so
//   diff(a, b)            says what changed in words (review before saving, planned reorganisations, history),
//   merge(base, after, x) puts a planned change on top of whatever was saved in the meantime.
// Who approves what is NOT here: a task of a BPMN process holds that rule, and resolve(S, rule, case) only reads the structure to find the person.
// Covers and absences are facts of a day, not structure: they are kept beside the state and take effect at once.
// Stored in localStorage 'pj.org.v4'; cleared by ?reset=1 and "Przywróć układ".
(function () {
  'use strict';
  const D = window.PJ_DATA, KEY = 'pj.org.v4', TODAY = '2026-12-03';
  const q = new URLSearchParams(location.search);
  const clone = o => JSON.parse(JSON.stringify(o));

  // ----- People who are not in the project story yet (accounts of the platform) -----
  const NEW_PEOPLE = [
    ['aw', 'Adam Woźniak', 'AW', 2, 'Dyrektor Pionu Q&R&D'], ['lb', 'Łukasz Baran', 'ŁB', 5, 'Architekt rozwiązań'],
    ['ms', 'Monika Sowa', 'MS', 4, 'Architekt infrastruktury'], ['rb', 'Rafał Borkowski', 'RB', 7, 'Dyrektor pionu'],
    ['bk', 'Barbara Król', 'BK', 6, 'Zastępca dyrektora pionu'], ['sg', 'Sebastian Górski', 'SG', 3, 'Inżynier automatyki'],
    ['ip', 'Igor Pietrzak', 'IP', 1, 'Inżynier automatyki'], ['dc', 'Dominik Czarnecki', 'DC', 8, 'Kierownik zespołu'],
    ['wu', 'Wiktor Duda', 'WD', 2, 'Inżynier sieci'], ['am', 'Alicja Michalska', 'AM', 6, 'Zastępca dyrektora pionu'],
    ['tk', 'Tadeusz Kalinowski', 'TK', 5, 'Analityk systemów'], ['kj', 'Kamil Jankowski', 'KJ', 3, 'Programista integracji'],
    ['em', 'Elżbieta Maj', 'EM', 4, 'Dyrektor finansowy'], ['hz', 'Hanna Zając', 'HZ', 1, 'Specjalista ds. kadr'],
    ['zk', 'Zofia Kubiak', 'ZK', 7, 'Księgowa'], ['jk', 'Julia Kaczmarek', 'JK', 8, 'Asystentka zarządu'],
    ['is', 'Iga Sobczak', 'IS', 6, 'nowe konto'], ['ro', 'Rafał Kowal', 'RK', 2, 'nowe konto'], ['ml', 'Marta Lipska', 'ML', 3, 'nowe konto']
  ];
  NEW_PEOPLE.forEach(p => {
    if (!D.people.some(x => x.id === p[0])) D.people.push({ id: p[0], kind: 'person', name: p[1], first: p[1].split(' ')[0], initials: p[2], av: p[3], functions: [p[4]], fn: p[4], load: 60, email: p[0] + '@solutio.pl', apps: ['projekty', 'kontakty', 'notatki', 'kalendarz', 'chat', 'ml', 'agenci', 'flow'].concat(['em', 'zk', 'jk', 'ml'].indexOf(p[0]) >= 0 ? ['sprzedaz', 'rozliczenia'] : []) });
  });
  // the lookup of data.js was built before these people joined
  const storyPerson = D.person;
  D.person = id => storyPerson(id) || D.people.filter(p => p.id === id)[0] || null;
  const ADMINS = ['hz', 'em'];

  // ----- Seed -----
  function seed() {
    const S = { units: {}, pos: {}, asg: {}, types: {}, roles: {} };
    const type = (id, name, icon, rank) => { S.types[id] = { id, name, icon, rank }; };
    type('firma', 'Firma', 'building', 0); type('pion', 'Pion', 'layers', 1); type('dzial', 'Dział', 'briefcase', 2); type('zespol', 'Zespół', 'users', 3);
    const role = (id, name, manager, about) => { S.roles[id] = { id, name, manager: !!manager, about: about || '', active: true }; };
    role('prezes', 'Prezes zarządu', 1, 'Kieruje firmą'); role('dyrektor', 'Dyrektor', 1, 'Prowadzi pion albo dział');
    role('zastepca', 'Zastępca dyrektora', 0, 'Zastępuje dyrektora pod jego nieobecność'); role('kierownik', 'Kierownik zespołu', 1, 'Prowadzi zespół, rozdziela zadania');
    role('handlowiec', 'Handlowiec', 0, 'Prowadzi szanse i oferty'); role('architekt', 'Architekt', 0, 'Dobiera rozwiązanie techniczne w kwalifikacji szansy');
    role('analityk', 'Analityk', 0, 'Analizuje rynek, dostawców i wymagania'); role('developer', 'Developer', 0, 'Wytwarza i przegląda kod'); role('tester', 'Tester', 0, 'Sprawdza wersje');
    role('inzynier', 'Inżynier', 0, 'Uruchamia i utrzymuje rozwiązania'); role('pm', 'Kierownik projektu (PM)', 0, 'Prowadzi projekty realizacji'); role('specjalista', 'Specjalista', 0, 'Prace biurowe i wsparcie');
    role('security', 'Security', 0, 'Bezpieczeństwo produktu'); role('ksiegowa', 'Księgowość', 0, 'Faktury i płatności'); role('asystent', 'Asystent', 0, 'Wsparcie zarządu, poza linią');
    let n = 0;
    const unit = (id, name, code, t, parent, color) => { S.units[id] = { id, name, code, type: t, parent: parent || null, color, head: null, deputies: [], order: ++n }; };
    const pos = (id, u, title, r, person, o) => {
      o = o || {};
      S.pos[id] = { id, unit: u, title, role: r, staff: !!o.staff, reports: o.reports || null, functional: o.functional || [], order: ++n };
      if (o.head) S.units[u].head = id;
      if (o.deputy) S.units[u].deputies.push(id);
      if (person) S.asg['a-' + id] = { id: 'a-' + id, pos: id, person, type: o.type || 'stale', share: o.share || 1, main: o.main !== false, from: o.from || '2024-01-01' };
    };
    unit('solutio', 'Solutio', 'SOL', 'firma', null, 1);
    unit('sprzedaz', 'Dział Sprzedaży', 'SPR', 'dzial', 'solutio', 6); unit('kluczowi', 'Zespół Klientów Kluczowych', 'SPR-KK', 'zespol', 'sprzedaz', 6); unit('nowy-biznes', 'Zespół Nowego Biznesu', 'SPR-NB', 'zespol', 'sprzedaz', 6);
    unit('qrd', 'Pion Q&R&D', 'QRD', 'pion', 'solutio', 5); unit('architektura', 'Zespół Architektury Rozwiązań', 'QRD-ARCH', 'zespol', 'qrd', 5); unit('rozwoj', 'Dział Rozwoju Produktu', 'QRD-ROZ', 'dzial', 'qrd', 5); unit('bezpieczenstwo', 'Zespół Bezpieczeństwa', 'QRD-SEC', 'zespol', 'rozwoj', 5);
    unit('infra', 'Pion Infrastruktury i Automatyki', 'INF', 'pion', 'solutio', 7); unit('automatyka', 'Zespół Automatyki i BMS', 'INF-BMS', 'zespol', 'infra', 7); unit('serwerownie', 'Zespół Serwerowni i Sieci', 'INF-DC', 'zespol', 'infra', 7);
    unit('biznes', 'Pion Systemów Biznesowych', 'SYB', 'pion', 'solutio', 4); unit('integracje', 'Zespół Integracji', 'SYB-INT', 'zespol', 'biznes', 4);
    unit('realizacja', 'Dział Realizacji', 'REA', 'dzial', 'solutio', 3); unit('finanse', 'Dział Finansów i Kadr', 'FIN', 'dzial', 'solutio', 2);
    pos('p-prezes', 'solutio', 'Prezes zarządu', 'prezes', 'mk', { head: 1 }); pos('p-asyst', 'solutio', 'Asystentka zarządu', 'asystent', 'jk', { staff: 1 });
    pos('p-dh', 'sprzedaz', 'Dyrektor handlowy', 'dyrektor', 'dh', { head: 1 });
    pos('p-ib', 'kluczowi', 'Kierownik zespołu', 'kierownik', 'ib', { head: 1 }); pos('p-kw', 'kluczowi', 'Handlowiec', 'handlowiec', 'kw'); pos('p-ol', 'kluczowi', 'Handlowiec', 'handlowiec', 'ol');
    pos('p-gs', 'nowy-biznes', 'Kierownik zespołu', 'kierownik', 'gs', { head: 1 }); pos('p-nw', 'nowy-biznes', 'Handlowiec', 'handlowiec', 'nw'); pos('p-fa', 'nowy-biznes', 'Handlowiec', 'handlowiec', 'fa');
    pos('p-aw', 'qrd', 'Dyrektor Pionu Q&R&D', 'dyrektor', 'aw', { head: 1 });
    pos('p-lb', 'architektura', 'Główny architekt', 'architekt', 'lb', { head: 1 }); pos('p-ms', 'architektura', 'Architekt infrastruktury', 'architekt', 'ms', { functional: ['p-rb'] }); pos('p-rynek', 'architektura', 'Analityk rynku i dostawców', 'analityk', null);
    pos('p-kd', 'rozwoj', 'Kierownik rozwoju produktu', 'kierownik', 'kd', { head: 1 }); pos('p-mn', 'rozwoj', 'Developer', 'developer', 'mn'); pos('p-pz', 'rozwoj', 'Główny developer', 'developer', 'pz'); pos('p-ps', 'rozwoj', 'Developer', 'developer', 'ps', { reports: 'p-pz' });
    pos('p-ew', 'rozwoj', 'Tester', 'tester', 'ew'); pos('p-ta', 'rozwoj', 'Tester automatyzujący', 'tester', null); pos('p-tl', 'rozwoj', 'Projektant UI', 'specjalista', 'tl');
    pos('p-jm', 'bezpieczenstwo', 'Kierownik bezpieczeństwa', 'security', 'jm', { head: 1 });
    pos('p-rb', 'infra', 'Dyrektor pionu', 'dyrektor', 'rb', { head: 1 }); pos('p-bk', 'infra', 'Zastępca dyrektora', 'zastepca', 'bk', { deputy: 1 });
    pos('p-sg', 'automatyka', 'Kierownik zespołu', 'kierownik', 'sg', { head: 1 }); pos('p-ip', 'automatyka', 'Inżynier BMS', 'inzynier', 'ip');
    pos('p-dc', 'serwerownie', 'Kierownik zespołu', 'kierownik', 'dc', { head: 1 }); pos('p-wu', 'serwerownie', 'Inżynier sieci', 'inzynier', 'wu');
    pos('p-syb', 'biznes', 'Dyrektor pionu', 'dyrektor', null, { head: 1 }); pos('p-am', 'biznes', 'Zastępca dyrektora', 'zastepca', 'am', { deputy: 1 });
    pos('p-tk', 'integracje', 'Kierownik zespołu', 'kierownik', 'tk', { head: 1 }); pos('p-kj', 'integracje', 'Programista integracji', 'developer', 'kj');
    pos('p-real', 'realizacja', 'Dyrektor realizacji', 'dyrektor', 'mk', { head: 1, type: 'po', share: 0.5, main: false, from: '2026-10-01' }); S.asg['a-p-prezes'].share = 0.5;
    pos('p-ak', 'realizacja', 'Kierownik projektów', 'pm', 'ak'); pos('p-rk', 'realizacja', 'Koordynator zgłoszeń', 'specjalista', 'rk'); pos('p-jw', 'realizacja', 'DevOps', 'inzynier', 'jw', { functional: ['p-dc'] });
    pos('p-em', 'finanse', 'Dyrektor finansowy', 'dyrektor', 'em', { head: 1 }); pos('p-hz', 'finanse', 'Specjalista ds. kadr', 'specjalista', 'hz'); pos('p-zk', 'finanse', 'Księgowa', 'ksiegowa', 'zk');
    return S;
  }
  function seedStore() {
    const now = seed();
    // the past: the structure before the Q&R&D division and before the acting director of delivery
    const s2 = clone(now); delete s2.asg['a-p-real']; s2.asg['a-p-real'] = { id: 'a-p-real', pos: 'p-real', person: 'rk', type: 'stale', share: 1, main: true, from: '2024-01-01' }; delete s2.asg['a-p-rk']; s2.asg['a-p-prezes'].share = 1;
    const s1 = clone(s2);
    s1.units.rozwoj.parent = 'solutio'; ['qrd', 'architektura'].forEach(u => { delete s1.units[u]; });
    ['p-aw', 'p-lb', 'p-ms', 'p-rynek'].forEach(p => { delete s1.pos[p]; delete s1.asg['a-' + p]; });
    const after = clone(now);
    after.units.jakosc = { id: 'jakosc', name: 'Zespół Jakości', code: 'QRD-QA', type: 'zespol', parent: 'qrd', color: 5, head: 'p-qa', deputies: [], order: 90 };
    after.pos['p-qa'] = { id: 'p-qa', unit: 'jakosc', title: 'Kierownik jakości', role: 'kierownik', staff: false, reports: null, functional: [], order: 91 };
    after.pos['p-ew'].unit = 'jakosc'; after.pos['p-ta'].unit = 'jakosc';
    return {
      live: now,
      snaps: [
        { id: 's1', date: '2026-03-01', at: '2026-03-01 09:12', who: 'hz', title: 'Pierwszy import struktury', source: 'import', state: s1 },
        { id: 's2', date: '2026-07-01', at: '2026-06-24 14:03', who: 'hz', title: 'Powstał Pion Q&R&D', source: 'reorganizacja', state: s2 },
        { id: 's3', date: '2026-10-01', at: '2026-09-29 11:40', who: 'em', title: 'Zmiana w Dziale Realizacji', source: 'edycja', state: clone(now) }
      ],
      plans: [{ id: 'r1', name: 'Wydzielenie Zespołu Jakości', date: '2027-01-01', author: 'em', state: 'czeka', at: '2026-12-01 13:20', note: 'Testerzy przechodzą pod Q&R&D, kierownika szukamy.', base: clone(now), after, log: [['2026-12-01 13:20', 'em', 'wysłano do zatwierdzenia']] }],
      covers: [{ id: 'c1', person: 'aw', by: 'lb', scope: 'approvals', from: '2026-12-02', to: '2026-12-08' }, { id: 'c2', person: 'ib', by: 'gs', scope: 'all', from: '2026-12-14', to: '2026-12-19' }],
      away: [{ id: 'n1', person: 'aw', from: '2026-12-02', to: '2026-12-08' }, { id: 'n2', person: 'jw', from: '2026-12-07', to: '2026-12-09' }, { id: 'n3', person: 'ib', from: '2026-12-14', to: '2026-12-19' }, { id: 'n4', person: 'tl', from: '2026-12-21', to: '2027-01-02' }],
      ext: [{ id: 'x1', name: 'Bartosz Cichy', email: 'b.cichy@partner.example', firm: 'Partner IT' }],
      photos: {}, drafts: {}, seq: 100
    };
  }
  if (q.get('reset') === '1') { try { localStorage.removeItem(KEY); } catch (e) { /* storage may be blocked */ } }
  let M = null;
  try { M = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch (e) { M = null; }
  if (!M || !M.live) M = seedStore();
  function save() { try { localStorage.setItem(KEY, JSON.stringify(M)); } catch (e) { /* the mockup still works without storage */ } feed(); }
  function reset() { M = seedStore(); save(); }
  // Another open card of the same browser saved something: take it over at once, or the next save from here would undo it.
  // The draft of the person signed in here stays as it is on this card.
  let heard = null;
  window.addEventListener('storage', e => { if (e.key !== KEY || !e.newValue || window.ORG.alone) return; let n; try { n = JSON.parse(e.newValue); } catch (x) { return; } if (!n || !n.live) return; const mine = M.drafts[D.me], was = M.live; M = n; if (mine) M.drafts[D.me] = mine; feed(); if (heard) heard(was); });
  const uid = p => p + '-' + (++M.seq);

  // ----- Lookups -----
  const vals = m => Object.keys(m).map(k => m[k]);
  const byOrder = (a, b) => a.order - b.order;
  function person(id) {
    if (!id) return null;
    const x = M.ext.filter(e => e.id === id)[0];
    if (x) return { id: x.id, kind: 'ext', name: x.name, initials: x.name.split(' ').map(w => w[0]).join('').slice(0, 2).toUpperCase(), av: 0, email: x.email, firm: x.firm };
    return D.person(id);
  }
  const pname = id => { const p = person(id); return p ? p.name : 'wakat'; };
  const kids = (S, id) => vals(S.units).filter(u => u.parent === (id || null)).sort(byOrder);
  const posOf = (S, u) => vals(S.pos).filter(p => p.unit === u).sort(byOrder);
  const asgOf = (S, pid) => vals(S.asg).filter(a => a.pos === pid);
  const holder = (S, pid) => { const a = asgOf(S, pid)[0]; return a ? a.person : null; };
  const asgsOfPerson = (S, id) => vals(S.asg).filter(a => a.person === id);
  const mainPos = (S, id) => { const l = asgsOfPerson(S, id), a = l.filter(x => x.main)[0] || l[0]; return a ? a.pos : null; };
  function subtree(S, id) { return kids(S, id).reduce((a, u) => a.concat(subtree(S, u.id)), [id]); }
  function unitPath(S, id) { const out = []; let u = S.units[id], g = 0; while (u && g++ < 30) { out.unshift(u); u = S.units[u.parent]; } return out; }
  function headAbove(S, unitId) { let u = S.units[unitId], g = 0; while (u && g++ < 30) { if (u.head && S.pos[u.head]) return u.head; u = S.units[u.parent]; } return null; }
  // the position above: an explicit line, else the head of the unit; for a head the head of the unit above
  function managerPos(S, pid) {
    const p = S.pos[pid];
    if (!p) return null;
    if (p.reports && S.pos[p.reports]) return p.reports;
    const u = S.units[p.unit];
    if (!u) return null;
    if (u.head && u.head !== pid && S.pos[u.head]) return u.head;
    return u.parent ? headAbove(S, u.parent) : null;
  }
  const reportsOf = (S, pid) => vals(S.pos).filter(p => p.id !== pid && managerPos(S, p.id) === pid).sort(byOrder);
  function below(S, pid, seen) { seen = seen || {}; if (seen[pid]) return []; seen[pid] = 1; return reportsOf(S, pid).reduce((a, p) => a.concat([p.id], below(S, p.id, seen)), []); }
  function peopleIn(S, unitId, deep) { const us = deep ? subtree(S, unitId) : [unitId], out = []; vals(S.pos).forEach(p => { if (us.indexOf(p.unit) >= 0) asgOf(S, p.id).forEach(a => { if (out.indexOf(a.person) < 0) out.push(a.person); }); }); return out; }
  const vacIn = (S, unitId, deep) => { const us = deep ? subtree(S, unitId) : [unitId]; return vals(S.pos).filter(p => us.indexOf(p.unit) >= 0 && !holder(S, p.id)); };
  const free = S => D.people.filter(p => !asgsOfPerson(S, p.id).length && !gone(p.id, TODAY));
  function stats(S) { const ppl = {}; vals(S.asg).forEach(a => { ppl[a.person] = 1; }); return { people: Object.keys(ppl).length, units: vals(S.units).length, vac: vals(S.pos).filter(p => !holder(S, p.id)).length, pos: vals(S.pos).length }; }

  // ----- Days -----
  const inDay = (r, day) => r.from <= day && day < r.to;
  // A departure is a plan with .leave {person, date: the last day, items, covers: {cover id: who takes it or null}}.
  // Nothing is changed in advance: what follows from it is computed for a day, so calling the plan off undoes all of it.
  const leaves = () => M.plans.filter(p => p.leave && p.state === 'zatwierdzona').map(p => p.leave).sort((a, b) => a.date < b.date ? -1 : 1);
  const leaveOf = id => leaves().filter(l => l.person === id)[0] || null;
  const gone = (id, day) => { const l = leaveOf(id); return !!l && day > l.date; };
  const isAway = (id, day) => gone(id, day) || M.away.some(a => a.person === id && inDay(a, day));
  function coverList() {
    let out = M.covers.map(c => Object.assign({ src: c.id }, c));
    leaves().forEach(x => {
      const end = addDays(x.date, 1), cut = c => Object.assign({}, c, { to: c.to < end ? c.to : end }), next = [];
      out.forEach(c => {
        if (c.person === x.person) { if (c.from < end) next.push(cut(c)); return; }
        if (c.by !== x.person || c.to <= end) { next.push(c); return; }
        if (c.from < end) next.push(cut(c));
        const to = x.covers[c.src]; if (to && to !== c.person) next.push(Object.assign({}, c, { by: to, from: c.from > end ? c.from : end }));
      });
      out = next;
    });
    return out;
  }
  const coverOf = (id, day, scope) => coverList().filter(c => c.person === id && inDay(c, day) && (c.scope === 'all' || c.scope === scope))[0] || null;
  const addDays = (d, n) => { const x = new Date(d + 'T12:00:00Z'); x.setUTCDate(x.getUTCDate() + n); return x.toISOString().slice(0, 10); };
  const fmt = d => d ? d.slice(8, 10) + '.' + d.slice(5, 7) + '.' + d.slice(0, 4) : '';
  const fmtS = d => d ? d.slice(8, 10) + '.' + d.slice(5, 7) : '';
  const lastDay = to => addDays(to, -1);

  // ----- Structure on a day: the last saved state not later than the day, then approved plans -----
  function asOf(day, skip) {
    if (day < TODAY) { const s = M.snaps.filter(x => x.date <= day).slice(-1)[0]; return s ? s.state : { units: {}, pos: {}, asg: {}, types: M.live.types, roles: M.live.roles }; }
    let S = M.live;
    M.plans.filter(p => p.state === 'zatwierdzona' && p.date <= day && p.id !== skip).sort((a, b) => a.date < b.date ? -1 : 1).forEach(p => { S = merge(p.base, p.after, S, p.fix).state; });
    // somebody who left holds nothing, also what they were given after the departure was planned
    const ended = vals(S.asg).filter(a => gone(a.person, day));
    if (ended.length) { if (S === M.live) S = clone(S); ended.forEach(a => { delete S.asg[a.id]; }); fixMain(S); }
    return S;
  }
  // a plan put on the structure of its day; .open lists what the plan leaves without a place, it needs a decision before the approval
  const planMerge = p => merge(p.base, p.after, asOf(p.date, p.id), p.fix);
  // three-way merge field by field; a field changed on both sides to different values is a conflict (the plan wins, the caller asks)
  function merge(base, after, live, fix) {
    const out = clone(live), conflicts = [];
    ['units', 'pos', 'asg', 'types', 'roles'].forEach(c => {
      const ids = {}; [base, after, live].forEach(s => Object.keys(s[c]).forEach(k => { ids[k] = 1; }));
      Object.keys(ids).forEach(id => {
        const b = base[c][id], a = after[c][id], l = live[c][id], same = (x, y) => JSON.stringify(x) === JSON.stringify(y);
        if (same(a, b)) return;
        if (!a) { if (l) { if (!same(l, b)) conflicts.push([c, id]); delete out[c][id]; } return; }
        if (!b) { out[c][id] = clone(a); return; }
        if (!l) { conflicts.push([c, id]); return; }
        Object.keys(a).forEach(f => { if (!same(a[f], b[f])) { if (!same(l[f], b[f]) && !same(l[f], a[f])) conflicts.push([c, id, f]); out[c][id][f] = clone(a[f] === undefined ? null : a[f]); } });
      });
    });
    return Object.assign(repair(out, after, live, fix || {}, conflicts), { conflicts });
  }
  // The structure may have grown where the plan closes something. Every such unit or position gets the place chosen in fix
  // ('unit:<id>' or 'pos:<id>' -> a unit, '' for the top level, '-' to close it), until then the nearest unit above that stays.
  function repair(S, after, live, fix, conflicts) {
    const open = [], lost = [], unitName = id => (live.units[id] || {}).name || '';
    const above = id => { let u = live.units[id], g = 0; while (u && !S.units[u.id] && g++ < 30) u = live.units[u.parent]; return u ? u.id : null; };
    const place = (kind, x, from, def) => { const key = kind + ':' + x.id, f = fix[key], ok = f === '' || f === '-' || !!S.units[f]; if (!ok) open.push({ key, kind, id: x.id, name: x.name || x.title, from: unitName(from), def }); return ok ? f || null : def; };
    vals(S.units).forEach(u => { if (u.parent && !S.units[u.parent]) u.parent = place('unit', u, u.parent, above(u.parent)); });
    vals(S.units).forEach(u => { const seen = {}; let x = u; while (x && !seen[x.id]) { seen[x.id] = 1; x = S.units[x.parent]; } if (x && x.id === u.id) u.parent = place('unit', u, u.parent, null); });
    vals(S.pos).forEach(p => {
      if (S.units[p.unit]) return;
      const to = place('pos', p, p.unit, above(p.unit)); if (to && to !== '-') { p.unit = to; p.reports = null; return; }
      asgOf(S, p.id).forEach(a => lost.push({ person: a.person, title: p.title })); removePos(S, p.id);
    });
    const byPos = {};
    vals(S.asg).forEach(a => {
      if (!S.pos[a.pos]) { lost.push({ person: a.person, title: (live.pos[a.pos] || {}).title || '' }); delete S.asg[a.id]; return; }
      const o = byPos[a.pos]; if (!o) { byPos[a.pos] = a; return; }
      const drop = after.asg[a.id] ? o : a; byPos[a.pos] = drop === o ? a : o; conflicts.push(['asg', drop.id]); delete S.asg[drop.id];
    });
    vals(S.units).forEach(u => { const own = d => S.pos[d] && S.pos[d].unit === u.id; if (u.head && !own(u.head)) u.head = null; u.deputies = u.deputies.filter(d => own(d) && d !== u.head); if (!S.types[u.type]) u.type = vals(S.types).sort((a, b) => b.rank - a.rank)[0].id; });
    vals(S.pos).forEach(p => { if (p.reports && !S.pos[p.reports]) p.reports = null; p.functional = p.functional.filter(x => S.pos[x]); if (!S.roles[p.role]) p.role = (S.roles.specjalista || vals(S.roles)[0]).id; });
    fixMain(S);
    return { state: S, open, lost };
  }

  // ----- What changed, in words -----
  const TYPE_A = { stale: 'stałe', po: 'p.o.', kontraktor: 'kontraktor' };
  const posLabel = (S, id) => S.pos[id] ? S.pos[id].title + (holder(S, id) ? ' (' + pname(holder(S, id)) + ')' : ' (wakat)') : 'brak';
  function diff(a, b) {
    const out = [], add = (op, kind, id, text, was, now, unit) => out.push({ op, kind, id, text, was, now, unit });
    const uname = (S, id) => S.units[id] ? S.units[id].name : 'poziom najwyższy';
    vals(b.units).sort(byOrder).forEach(u => {
      const o = a.units[u.id];
      if (!o) { add('+', 'unit', u.id, 'Nowa jednostka: ' + u.name, '', 'pod: ' + uname(b, u.parent), u.id); return; }
      if (o.name !== u.name) add('~', 'unit', u.id, 'Zmiana nazwy jednostki', o.name, u.name, u.id);
      if ((o.short || '') !== (u.short || '')) add('~', 'unit', u.id, 'Krótka nazwa: ' + u.name, o.short || 'brak', u.short || 'brak', u.id);
      if (o.parent !== u.parent) add('~', 'unit', u.id, 'Przeniesiona jednostka: ' + u.name, uname(a, o.parent), uname(b, u.parent), u.id);
      if (o.type !== u.type) add('~', 'unit', u.id, 'Typ jednostki: ' + u.name, (a.types[o.type] || {}).name, (b.types[u.type] || {}).name, u.id);
      if (o.head !== u.head) add('~', 'unit', u.id, 'Kierownik jednostki: ' + u.name, posLabel(a, o.head), posLabel(b, u.head), u.id);
      if (JSON.stringify(o.deputies) !== JSON.stringify(u.deputies)) add('~', 'unit', u.id, 'Zastępcy kierownika: ' + u.name, o.deputies.map(x => posLabel(a, x)).join(', ') || 'brak', u.deputies.map(x => posLabel(b, x)).join(', ') || 'brak', u.id);
      if (o.color !== u.color || o.code !== u.code) add('~', 'unit', u.id, 'Oznaczenie jednostki: ' + u.name, o.code, u.code, u.id);
    });
    vals(a.units).forEach(u => { if (!b.units[u.id]) add('-', 'unit', u.id, 'Zlikwidowana jednostka: ' + u.name, uname(a, u.parent), '', u.parent); });
    vals(b.pos).sort(byOrder).forEach(p => {
      const o = a.pos[p.id];
      if (!o) { add('+', 'pos', p.id, 'Nowe stanowisko: ' + p.title, '', uname(b, p.unit), p.unit); return; }
      if (o.title !== p.title) add('~', 'pos', p.id, 'Zmiana nazwy stanowiska', o.title, p.title, p.unit);
      if (o.unit !== p.unit) add('~', 'pos', p.id, 'Przeniesione: ' + posLabel(b, p.id), uname(a, o.unit), uname(b, p.unit), p.unit);
      if (o.role !== p.role) add('~', 'pos', p.id, 'Rola: ' + posLabel(b, p.id), (a.roles[o.role] || {}).name || 'brak', (b.roles[p.role] || {}).name || 'brak', p.unit);
      if (o.staff !== p.staff) add('~', 'pos', p.id, 'Stanowisko sztabowe: ' + p.title, o.staff ? 'tak' : 'nie', p.staff ? 'tak' : 'nie', p.unit);
      if (o.unit === p.unit && managerPos(a, p.id) !== managerPos(b, p.id)) add('~', 'pos', p.id, 'Przełożony: ' + posLabel(b, p.id), posLabel(a, managerPos(a, p.id)), posLabel(b, managerPos(b, p.id)), p.unit);
      if (JSON.stringify(o.functional) !== JSON.stringify(p.functional)) add('~', 'pos', p.id, 'Linie funkcjonalne: ' + posLabel(b, p.id), o.functional.map(x => posLabel(a, x)).join(', ') || 'brak', p.functional.map(x => posLabel(b, x)).join(', ') || 'brak', p.unit);
    });
    vals(a.pos).forEach(p => { if (!b.pos[p.id]) add('-', 'pos', p.id, 'Zamknięte stanowisko: ' + p.title, uname(a, p.unit), '', p.unit); });
    const ids = {}; vals(a.pos).concat(vals(b.pos)).forEach(p => { ids[p.id] = p; });
    Object.keys(ids).forEach(pid => {
      const x = asgOf(a, pid)[0], y = asgOf(b, pid)[0], p = ids[pid];
      if (!x && !y) return;
      if (!x) add('+', 'asg', pid, pname(y.person) + ' obejmuje: ' + p.title, 'wakat', pname(y.person), p.unit);
      else if (!y) { if (b.pos[pid] || a.pos[pid]) add('-', 'asg', pid, pname(x.person) + ' schodzi ze stanowiska: ' + p.title, pname(x.person), b.pos[pid] ? 'wakat' : 'stanowisko zamknięte', p.unit); }
      else if (x.person !== y.person) add('~', 'asg', pid, 'Zmiana osoby: ' + p.title, pname(x.person), pname(y.person), p.unit);
      else if (x.type !== y.type || x.share !== y.share || x.main !== y.main) add('~', 'asg', pid, 'Warunki przypisania: ' + pname(y.person) + ', ' + p.title, TYPE_A[x.type] + ', ' + share(x.share) + (x.main ? ', główne' : ''), TYPE_A[y.type] + ', ' + share(y.share) + (y.main ? ', główne' : ''), p.unit);
    });
    [['types', 'Typ jednostki'], ['roles', 'Rola']].forEach(([c, label]) => {
      vals(b[c]).forEach(x => { const o = a[c][x.id]; if (!o) add('+', c, x.id, label + ': ' + x.name, '', 'nowa pozycja'); else if (JSON.stringify(o) !== JSON.stringify(x)) add('~', c, x.id, label + ': ' + x.name, o.name + (o.active === false ? ' (wyłączona)' : ''), x.name + (x.active === false ? ' (wyłączona)' : '')); });
      vals(a[c]).forEach(x => { if (!b[c][x.id]) add('-', c, x.id, label + ': ' + x.name, x.name, 'usunięta'); });
    });
    return out;
  }
  const share = s => String(s).replace('.', ',') + (s % 1 ? ' etatu' : s === 1 ? ' etat' : s > 1 && s < 5 ? ' etaty' : ' etatów');

  // ----- Warnings -----
  function warnings(S) {
    const out = [];
    vals(S.units).forEach(u => {
      if (!u.head || !S.pos[u.head]) out.push({ kind: 'unit', id: u.id, tone: 'warn', text: u.name + ': brak kierownika', fix: 'Wskaż kierownika', why: 'Sprawy z tej jednostki idą od razu do przełożonego wyżej.' });
      else if (!holder(S, u.head)) out.push({ kind: 'pos', id: u.head, tone: 'warn', text: u.name + ': stanowisko kierownika to wakat', fix: 'Przypisz osobę', why: u.deputies.some(d => holder(S, d)) ? 'Obowiązki przejmuje ' + pname(holder(S, u.deputies.filter(d => holder(S, d))[0])) + ' jako zastępca.' : 'Nie ma zastępcy, sprawy z tej jednostki idą poziom wyżej.' });
    });
    const sum = {}; vals(S.asg).forEach(a => { sum[a.person] = (sum[a.person] || 0) + a.share; });
    Object.keys(sum).forEach(id => { if (sum[id] > 1.001) out.push({ kind: 'person', id, tone: 'warn', text: pname(id) + ': ' + share(Math.round(sum[id] * 100) / 100), fix: 'Zobacz przypisania', why: 'Suma części etatu przekracza 1,0.' }); });
    Object.keys(sum).forEach(id => { const l = asgsOfPerson(S, id); if (l.filter(a => a.main).length !== 1) out.push({ kind: 'person', id, tone: 'bad', text: pname(id) + ': ' + (l.some(a => a.main) ? 'kilka stanowisk głównych' : 'brak stanowiska głównego'), fix: 'Ustaw główne', why: 'Dział i przełożony osoby wynikają ze stanowiska głównego.' }); });
    vals(S.pos).forEach(p => { if (p.reports && S.pos[p.reports] && !holder(S, p.reports)) out.push({ kind: 'pos', id: p.id, tone: 'warn', text: p.title + ' raportuje do wakatu', fix: 'Pokaż', why: 'Eskalacja pominie ten poziom.' }); });
    return out;
  }

  // ----- Moves: a reason when a move is not allowed, null when it is -----
  function cantMoveUnit(S, id, to) {
    if (id === to) return 'To ta sama jednostka';
    if (S.units[id].parent === (to || null)) return 'Już tu jest';
    if (to && subtree(S, id).indexOf(to) >= 0) return 'Ta jednostka leży w przenoszonej gałęzi, powstałaby pętla';
    return null;
  }
  function cantReport(S, pid, to) {
    if (pid === to) return 'To ta sama karta';
    if (S.pos[to].staff) return 'Stanowisko sztabowe nie może mieć podwładnych';
    if (managerPos(S, pid) === to) return 'Już podlega temu przełożonemu';
    if (below(S, pid).indexOf(to) >= 0) return 'To podwładny przenoszonej osoby, powstałaby pętla';
    return null;
  }
  // a position leaves its unit: it stops being the head or a deputy there
  function movePos(S, pid, unitId) {
    const p = S.pos[pid], old = S.units[p.unit];
    if (old && old.id !== unitId) { if (old.head === pid) old.head = null; old.deputies = old.deputies.filter(d => d !== pid); }
    p.unit = unitId; p.reports = null; p.order = ++M.seq;
  }
  // The line above a position: under a head of a unit the position joins that unit, under anybody else it keeps an explicit line.
  // A head of its own unit moves together with the unit.
  function setManager(S, pid, to) {
    const p = S.pos[pid], t = S.pos[to], own = S.units[p.unit], target = S.units[t.unit];
    if (own.head === pid) { if (target.head === to && target.id !== own.id && subtree(S, own.id).indexOf(target.id) < 0) { own.parent = target.id; p.reports = null; return 'unit'; } p.reports = to; return 'line'; }
    if (p.unit !== t.unit) movePos(S, pid, t.unit);
    p.reports = target.head === to ? null : to;
    return 'pos';
  }
  function removePos(S, pid) {
    vals(S.units).forEach(u => { if (u.head === pid) u.head = null; u.deputies = u.deputies.filter(d => d !== pid); });
    vals(S.pos).forEach(p => { if (p.reports === pid) p.reports = null; p.functional = p.functional.filter(x => x !== pid); });
    asgOf(S, pid).forEach(a => { delete S.asg[a.id]; }); delete S.pos[pid];
  }
  function removeUnit(S, id, mode) {
    const parent = S.units[id].parent;
    if (mode === 'up' && parent) {
      kids(S, id).forEach(k => { k.parent = parent; });
      posOf(S, id).forEach(p => movePos(S, p.id, parent));
      delete S.units[id];
    } else subtree(S, id).reverse().forEach(u => { posOf(S, u).forEach(p => removePos(S, p.id)); delete S.units[u]; });
  }
  function assign(S, pid, personId, o) {
    o = o || {};
    asgOf(S, pid).forEach(a => { delete S.asg[a.id]; });
    if (!personId) return;
    const others = asgsOfPerson(S, personId), main = o.main !== undefined ? o.main : !others.some(a => a.main);
    if (main) others.forEach(a => { a.main = false; });
    const id = uid('a'); S.asg[id] = { id, pos: pid, person: personId, type: o.type || (person(personId).kind === 'ext' ? 'kontraktor' : 'stale'), share: o.share || 1, main, from: o.from || TODAY };
  }
  // the person whose main position ended gets another one as the main position
  function fixMain(S) { const seen = {}; vals(S.asg).forEach(a => { (seen[a.person] = seen[a.person] || []).push(a); }); Object.keys(seen).forEach(k => { if (!seen[k].some(a => a.main)) seen[k][0].main = true; }); }

  // Who takes over a kind of cases ('approvals' | 'escalations') from the holder of a position on a day: a deputy of the unit first,
  // then a cover entered for that time. The same order as in resolve().
  function standIn(S, pid, day, scope) {
    const u = S.units[S.pos[pid].unit], h = holder(S, pid), here = id => id && !isAway(id, day) ? id : null;
    if (u.head === pid) for (const d of u.deputies) { const x = here(holder(S, d)); if (x) return x; }
    const c = h && coverOf(h, day, scope); return c ? here(c.by) : null;
  }
  // the same in words, with the kinds told apart when they go to different people
  function standText(S, pid, day) {
    const a = standIn(S, pid, day, 'approvals'), e = standIn(S, pid, day, 'escalations'), w = x => x ? pname(x) : 'przełożony wyżej';
    if (!a && !e) return 'bez zastępstwa, sprawy idą poziom wyżej';
    return a === e ? 'zastępuje: ' + pname(a) : 'sprawy do zatwierdzenia: ' + w(a) + ', eskalacje: ' + w(e);
  }
  const load = (S, id, skip) => Math.round(asgsOfPerson(S, id).filter(a => a.pos !== skip).reduce((n, a) => n + a.share, 0) * 100) / 100;

  // ----- For BPMN: a rule set in a process task + a case -> one person with the reason -----
  // rule: {how: 'head'|'role'|'boss'|'person', unitFrom: 'fixed'|'case'|'author', unit, type, role, person}; ctx: {author, caseUnit, day, scope, away: [ids], allowAuthor}
  function ruleText(S, r) {
    const from = r.unitFrom === 'fixed' ? (S.units[r.unit] ? S.units[r.unit].name : 'nie wskazano jednostki') : r.unitFrom === 'case' ? 'jednostka wskazana w sprawie' : r.type ? 'najbliższy ' + (S.types[r.type] ? S.types[r.type].name : '') + ' nad autorem' : 'jednostka autora';
    if (r.how === 'head') return 'kierownik: ' + from;
    if (r.how === 'role') return (S.roles[r.role] ? S.roles[r.role].name : 'nie wskazano roli') + ': ' + from;
    if (r.how === 'boss') return 'przełożony autora';
    return r.person ? pname(r.person) : 'nie wskazano osoby';
  }
  function resolve(S, r, ctx) {
    const day = ctx.day || TODAY, scope = ctx.scope || 'approvals', trace = [], away = id => (ctx.away || []).indexOf(id) >= 0 || isAway(id, day);
    const note = (text, ok, who) => trace.push({ text, ok, who });
    const usable = (id, label) => { if (!id) { note(label + ': wakat', false); return false; } if (id === ctx.author && !ctx.allowAuthor) { note(label + ': ' + pname(id) + ' to autor sprawy, nie zatwierdza własnej pracy', false, id); return false; } if (away(id)) { note(label + ': ' + pname(id) + ' ma nieobecność', false, id); return false; } note(label + ': ' + pname(id), true, id); return true; };
    // one level: the holder, then the deputies of a head, then a temporary cover
    const level = (pid, label) => {
      const h = holder(S, pid), u = S.units[S.pos[pid].unit];
      if (usable(h, label)) return h;
      if (u && u.head === pid) for (const d of u.deputies) if (usable(holder(S, d), 'Zastępca kierownika (' + u.name + ')')) return holder(S, d);
      const c = h && coverOf(h, day, scope);
      if (c && usable(c.by, 'Zastępstwo za: ' + pname(h))) return c.by;
      return null;
    };
    const climb = start => { let pid = start, g = 0; const seen = {}; while (pid && !seen[pid] && g++ < 20) { seen[pid] = 1; const w = level(pid, S.pos[pid].title + ', ' + S.units[S.pos[pid].unit].name); if (w) return w; pid = managerPos(S, pid); } return null; };
    const authorPos = ctx.author ? mainPos(S, ctx.author) : null;
    let unitId = null;
    if (r.how === 'head' || r.how === 'role') {
      if (r.unitFrom === 'fixed') unitId = r.unit; else if (r.unitFrom === 'case') unitId = ctx.caseUnit; else if (authorPos) { unitId = S.pos[authorPos].unit; if (r.type) { const p = unitPath(S, unitId).reverse().filter(u => u.type === r.type)[0]; unitId = p ? p.id : null; } }
      if (!unitId || !S.units[unitId]) { note(r.unitFrom === 'case' ? 'W sprawie nie wskazano jednostki' : r.unitFrom === 'author' ? 'Autor nie ma jednostki tego rodzaju' : 'Jednostka z reguły nie istnieje', false); return { person: null, trace, list: [] }; }
    }
    if (r.how === 'head') { const h = S.units[unitId].head; if (h) return { person: climb(h), trace, unit: unitId, list: [] }; note(S.units[unitId].name + ': brak kierownika', false); const up = S.units[unitId].parent ? headAbove(S, S.units[unitId].parent) : null; return { person: up ? climb(up) : null, trace, unit: unitId, list: [] }; }
    if (r.how === 'boss') { if (!authorPos) { note('Autor nie ma stanowiska w strukturze', false); return { person: null, trace, list: [] }; } const m = managerPos(S, authorPos); if (!m) { note('Nad autorem nie ma przełożonego', false); return { person: null, trace, list: [] }; } return { person: climb(m), trace, list: [] }; }
    if (r.how === 'role') {
      const us = subtree(S, unitId), list = vals(S.pos).filter(p => p.role === r.role && us.indexOf(p.unit) >= 0).map(p => ({ pos: p.id, person: holder(S, p.id) })).filter(x => x.person);
      const ok = list.filter(x => usable(x.person, S.pos[x.pos].title));
      if (ok.length) return { person: ok[0].person, list: ok.map(x => x.person), trace, unit: unitId };
      note('Nikt dostępny w tej roli, sprawa idzie do kierownika jednostki', false); const h = S.units[unitId].head || headAbove(S, S.units[unitId].parent); return { person: h ? climb(h) : null, trace, unit: unitId, list: [] };
    }
    const c = r.person && away(r.person) ? coverOf(r.person, day, scope) : null;
    if (r.person && usable(r.person, 'Wskazana osoba')) return { person: r.person, trace, list: [] };
    if (c && usable(c.by, 'Zastępstwo za: ' + pname(r.person))) return { person: c.by, trace, list: [] };
    return { person: null, trace, list: [] };
  }

  // The other screens read units and their people from PJ_DATA.orgUnits: it is filled from this structure, so there is one source.
  // The array stays the same object, because the rules of access in data.js hold on to it.
  function feed() {
    const S = asOf(TODAY), out = []; const walk = id => kids(S, id).forEach(u => { const l = posOf(S, u.id).filter(p => p.id !== u.head).map(p => holder(S, p.id)).filter((x, i, a) => x && a.indexOf(x) === i); out.push({ id: u.id, name: u.name, parent: u.parent, head: u.head ? holder(S, u.head) : null, members: l }); walk(u.id); });
    walk(null); D.orgUnits.splice(0, D.orgUnits.length, ...out);
  }

  window.ORG = {
    TODAY, ADMINS, get M() { return M; }, save, reset,
    // a draft belongs to the administrator who made it; nobody else can see or resume it
    get draft() { return M.drafts[D.me] || null; }, set draft(d) { if (d) M.drafts[D.me] = d; else delete M.drafts[D.me]; }, uid, clone, vals, person, pname, kids, posOf, asgOf, holder, asgsOfPerson, mainPos, subtree, unitPath, headAbove, managerPos, reportsOf, below, peopleIn, vacIn, free, stats,
    isAway, gone, leaves, leaveOf, coverList, coverOf, planMerge, standText, load, addDays, fmt, fmtS, lastDay, asOf, merge, diff, warnings, cantMoveUnit, cantReport, movePos, setManager, removePos, removeUnit, assign, fixMain, ruleText, resolve, standIn, share, posLabel, TYPE_A,
    onOther: fn => { heard = fn; },
    isAdmin: () => ADMINS.indexOf(D.me) >= 0
  };
  feed();
})();
