// ===== File: billing-model.js - Rozliczenia: sales invoices, cost invoices with their split and payments (window.RB) =====
// Money of a project lives here once: P33, P34 and R01 read the same records. Planned invoices are not stored - they come from the
// stages of a handover, from the implementation part of a contract and from its recurring part. Who agrees to a cost is decided only
// by the process connected in Połączenia (case-model.js); this file books or drops the cost when that process ends.
(function () {
  'use strict';
  const D = window.PJ_DATA, KEY = 'pj.billing.v1', TODAY = D.NOW.slice(0, 10), clone = o => JSON.parse(JSON.stringify(o)), plus = (iso, n) => { const d = new Date(iso + 'T12:00'); d.setDate(d.getDate() + n); return d.toISOString().slice(0, 10); }, gap = (a, b) => Math.round((new Date(b + 'T12:00') - new Date(a + 'T12:00')) / 864e5);
  const line = (what, qty, unit, price) => ({ what, qty, unit, price });
  function seed() {
    const s = (id, no, co, issued, days, lines, o) => Object.assign({ id, no, co, issued, due: plus(issued, days), vat: 23, lines, project: null, slot: null, ksef: '9571124083-' + issued.replace(/-/g, '') + '-' + id.toUpperCase() + '0F', paid: [], notes: [], by: 'zk', fix: null }, o);
    const c = (id, sup, nip, no, net, issued, due, src, what, split, why, state, o) => Object.assign({ id, sup, nip, no, net, vat: 23, issued, due, src, what, split, why, state, came: plus(issued, 1), case: null, paidAt: null, note: '' }, o);
    const pr = (ref, net) => ({ kind: 'projekt', ref, net }), un = (ref, net) => ({ kind: 'jednostka', ref, net }), fi = net => ({ kind: 'firma', ref: '', net });
    return {
      seq: 28,
      sales: [
        s('s1', 'FV/2026/10/031', 'szpital', '2026-10-31', 14, [line('Dodatkowe prace przy raportach', 15, 'godz.', 230), line('Aktualizacja środowiska testowego', 1, 'kpl.', 15000)], { project: 'sw', notes: [['2026-11-18', 'zk', 'Wysłane przypomnienie']] }),
        s('s2', 'FV/2026/11/014', 'energetyka', '2026-11-14', 21, [line('Utrzymanie NextApp, IV kwartał 2026', 1, 'kwartał', 55000)], { project: 'ec', contract: 'UM-2025-031' }),
        s('s3', 'FV/2026/11/019', 'energetyka', '2026-11-18', 14, [line('Odbiór środowiska testowego', 1, 'etap', 114000)], { project: 'wd', slot: 'wd:0', paid: [['2026-12-01', 140220]] }),
        s('s4', 'FV/2026/11/022', 'wodociagi', '2026-11-20', 14, [line('Przygotowanie migracji do linii 2.4', 1, 'kpl.', 12300)], { project: 'wm' }),
        s('s5', 'FV/2026/11/027', 'koleje', '2026-11-27', 14, [line('Audyt infrastruktury', 1, 'kpl.', 36000)], { deal: 'koleje-audyt' }),
        s('s6', 'FV/2026/10/018', 'politechnika', '2026-10-20', 14, [line('Pilot TentaFlow', 1, 'kpl.', 42000)], { deal: 'pol-pilot', paid: [['2026-10-30', 51660]] })
      ],
      costs: [
        c('k1', 'Kabel-Instal sp. z o.o.', '583-101-22-09', 'FZ/2026/11/031', 22800, '2026-11-20', '2026-12-04', 'KSeF', 'Okablowanie BACnet w serwerowni B', [pr('wd', 22800)], '', 'zapłacona', { paidAt: '2026-11-30', base: true }),
        c('k2', 'CloudNova S.A.', '701-044-18-32', '11/2026/4471', 8920, '2026-12-01', '2026-12-15', 'KSeF', 'Serwery w chmurze, listopad', [pr('nextapp', 5352), pr('wd', 3568)], 'Tak samo dzielone były trzy poprzednie faktury tej firmy: 60% NextApp, 40% wdrożenie DCIM.', 'nowa'),
        c('k3', 'Instal-Aut sp. z o.o.', '957-055-31-80', 'FS 214/12/2026', 14760, '2026-12-01', '2026-12-15', 'KSeF', 'Montaż czujników w serwerowni A', [pr('wd', 14760)], 'Na fakturze jest adres serwerowni z wdrożenia DCIM.', 'nowa'),
        c('k4', 'SoftLic Polska', '525-233-90-11', 'SL/12/0087', 3800, '2026-12-02', '2026-12-16', 'e-mail', 'Licencje narzędzi programistów, 22 stanowiska', [un('rozwoj', 3800)], 'Licencje mają konta osób z Działu Rozwoju Produktu.', 'nowa'),
        c('k5', 'Telko S.A.', '526-025-09-95', 'T/2026/11/99120', 1200, '2026-11-24', '2026-12-08', 'KSeF', 'Łącze do biura, listopad', [fi(1200)], '', 'do zapłaty'),
        c('k6', 'Serwer-Max sp. z o.o.', '779-210-44-56', 'SM/2026/1203', 41800, '2026-11-30', '2026-12-14', 'KSeF', 'Serwery testowe, 2 szt.', [un('infra', 41800)], 'Zamówienie składał Pion Infrastruktury i Automatyki.', 'nowa'),
        c('k7', 'Instal-Aut sp. z o.o.', '957-055-31-80', 'FS 214/12/2026', 14760, '2026-12-01', '2026-12-15', 'e-mail', 'Montaż czujników w serwerowni A', [pr('wd', 14760)], 'Na fakturze jest adres serwerowni z wdrożenia DCIM.', 'nowa', { came: '2026-12-03' }),
        c('k8', 'Biuro Plus', '586-012-77-41', 'BP/3391', 640, '2026-11-12', '2026-11-26', 'plik', 'Materiały biurowe', [fi(640)], '', 'zapłacona', { paidAt: '2026-11-25' })
      ]
    };
  }
  let M; try { M = JSON.parse(localStorage.getItem(KEY)); } catch (e) { M = null; } if (!M || !M.sales) M = seed();
  const save = () => { try { localStorage.setItem(KEY, JSON.stringify(M)); } catch (e) { /* private mode: the state lasts for the page */ } sync(); };
  let heard = null; window.addEventListener('storage', e => { if (e.key !== KEY || !e.newValue) return; try { const n = JSON.parse(e.newValue); if (n && n.sales) { M = n; sync(); if (heard) heard(); } } catch (x) { /* a broken write of another tab is ignored */ } });

  // ----- Amounts and states -----
  const sale = id => M.sales.filter(x => x.id === id)[0], costOf = id => M.costs.filter(x => x.id === id)[0], sum = (l, f) => l.reduce((a, x) => a + f(x), 0), r2 = n => Math.round(n * 100) / 100;
  const netOf = i => r2(sum(i.lines, l => l.qty * l.price)), grossOf = i => r2(netOf(i) * (100 + i.vat) / 100), costGross = c => r2(c.net * (100 + c.vat) / 100);
  // a correction changes what is left to pay on the invoice it corrects
  const fixes = i => M.sales.filter(x => x.fix === i.id), paidOf = i => r2(sum(i.paid, p => p[1])), leftOf = i => r2(grossOf(i) + sum(fixes(i), grossOf) - paidOf(i));
  // what an invoice is worth now, with its corrections
  const realNet = i => r2(netOf(i) + sum(fixes(i), netOf));
  const saleState = i => i.fix ? 'korekta' : leftOf(i) <= 0 ? 'zapłacona' : i.due < TODAY ? 'po terminie' : 'wystawiona', saleTone = { 'korekta': 'muted', 'zapłacona': 'ok', 'po terminie': 'bad', 'wystawiona': 'info' };
  const costState = c => c.state === 'do zapłaty' && c.due < TODAY ? 'po terminie' : c.state, costTone = { 'nowa': 'info', 'w obiegu': 'warn', 'do zapłaty': 'accent', 'zapłacona': 'ok', 'odrzucona': 'muted', 'po terminie': 'bad' };
  const twin = c => M.costs.filter(x => x !== c && !c.notTwin && x.state !== 'odrzucona' && x.nip === c.nip && x.no === c.no && M.costs.indexOf(x) < M.costs.indexOf(c))[0] || null;
  const co = id => D.company('company:' + String(id).replace('company:', '')), dealOf = pid => (D.handover(pid) || {}).deal || (D.deals.filter(d => d.project === pid)[0] || {}).id || null;

  // ----- Planned invoices -----
  // slot = the place an invoice comes from, so the same stage or quarter cannot be invoiced twice
  const RECUR = [['UM-2026-007', '2026-12-01', 'Utrzymanie NextApp, XII 2026 - II 2027', 'kwartał', 24000, 'sw'], ['UM-2025-031', '2027-01-04', 'Utrzymanie NextApp, I kwartał 2027', 'kwartał', 55000, 'ec']];
  function plan() {
    const out = []; Object.keys(D.budgets).forEach(pid => { const b = D.budgets[pid], p = D.project(pid); if (!p) return; b.invoices.forEach((v, i) => { const slot = pid + ':' + i, a = (M.done || {})[slot]; if (M.sales.some(s => s.slot === slot)) return; out.push({ slot, project: pid, co: p.clientId, what: v[2].replace(/ \(kamień \d\)$/, ''), unit: 'etap', date: v[1], net: v[3], ready: !!a, why: a ? `Etap odebrany ${D.fmt.date(a[0].slice(0, 10))}` : 'Czeka na odbiór etapu', by: a ? a[1] : p.pm }); }); });
    RECUR.forEach(r => { const slot = r[0] + ':' + r[1], c = D.contract(r[0]); if (!c || M.sales.some(s => s.slot === slot)) return; out.push({ slot, project: r[5], contract: r[0], co: c.client, what: r[2], unit: r[3], date: r[1], net: r[4], ready: r[1] <= TODAY, why: r[1] <= TODAY ? 'Termin z umowy ' + r[0] : 'Umowa ' + r[0], by: null }); });
    return out.sort((a, b) => a.date < b.date ? -1 : 1);
  }
  const slotOf = s => plan().filter(x => x.slot === s)[0] || null;
  // the project manager confirms that the client took the stage; only then the invoice may go out
  function accept(slot, on, who, at, file) { M.done = M.done || {}; if (on) M.done[slot] = [at || TODAY, who || D.me, file || '']; else delete M.done[slot]; save(); }

  // ----- Sales -----
  const nextNo = iso => `FV/${iso.slice(0, 4)}/${iso.slice(5, 7)}/${String(M.seq).padStart(3, '0')}`;
  function issue(o) { const id = 's' + (Math.max(0, ...M.sales.map(s => +s.id.slice(1))) + 1), i = { id, no: o.no || nextNo(o.issued), co: o.co, issued: o.issued, due: o.due, vat: o.vat, lines: o.lines, project: o.project || null, deal: o.deal || null, contract: o.contract || null, slot: o.slot || null, ksef: '', paid: [], notes: [[TODAY, D.me, o.fix ? 'Wystawiona korekta: ' + o.why : 'Wystawiona i wysłana']], by: D.me, fix: o.fix || null }; M.seq++; M.sales.unshift(i); if (o.fix) sale(o.fix).notes.push([TODAY, D.me, `Korekta ${i.no}: ${o.why}`]); save(); return i; }
  function pay(i, at, amount) { i.paid.push([at, amount]); i.notes.push([at, D.me, 'Wpłata ' + D.fmt.int(amount) + ' zł']); save(); }
  function note(i, text) { i.notes.push([TODAY, D.me, text]); save(); }

  // ----- Costs -----
  function addCost(o) { const id = 'k' + (Math.max(0, ...M.costs.map(c => +c.id.slice(1))) + 1), c = Object.assign({ id, vat: 23, split: [], why: '', state: 'nowa', came: TODAY, case: null, paidAt: null, note: '' }, o); M.costs.unshift(c); save(); return c; }
  const splitSum = c => r2(sum(c.split, s => +s.net || 0)), pmsOf = c => c.split.filter(s => s.kind === 'projekt' && D.project(s.ref)).map(s => D.project(s.ref).pm).filter((x, i, a) => a.indexOf(x) === i);
  const ORG = () => window.ORG && window.ORG.M.live.units, splitName = s => s.kind === 'projekt' ? (D.project(s.ref) || {}).fullName || 'projekt' : s.kind === 'szansa' ? (D.deal(s.ref) || {}).title || 'szansa' : s.kind === 'jednostka' ? (ORG() && ORG()[s.ref] || {}).name || s.ref : 'Koszt całej firmy';
  const splitText = c => c.split.map(s => `${splitName(s)}: ${D.fmt.int(s.net)} zł`).join('\n');
  // the end of the process: the cost goes to the projects of its split, or back to the supplier
  function booked(id) { const c = costOf(id); if (!c) return; c.state = 'do zapłaty'; c.bookedAt = D.NOW; save(); }
  function refused(id, why) { const c = costOf(id); if (!c) return; c.state = 'odrzucona'; c.note = why || ''; save(); }
  const setCost = (c, o) => { Object.assign(c, o); save(); };

  // ----- Projects: the budgets of PJ_DATA follow the invoices -----
  const BASE = {};
  function sync() {
    Object.keys(D.budgets).forEach(pid => {
      const b = D.budgets[pid]; BASE[pid] = BASE[pid] || b.costs.slice();
      b.costs = BASE[pid].concat(...M.costs.filter(c => !c.base && ['do zapłaty', 'zapłacona'].indexOf(c.state) >= 0).map(c => c.split.filter(s => s.kind === 'projekt' && s.ref === pid).map(s => [c.what, 'faktura ' + c.no, +s.net, c.id]))); b.spent = sum(b.costs, c => c[2]);
      b.invoices.forEach((v, i) => { const s = M.sales.filter(x => x.slot === pid + ':' + i)[0], a = (M.done || {})[pid + ':' + i]; v[0] = s ? s.no : ''; v[4] = s ? saleState(s) : a ? 'do wystawienia' : 'zaplanowana'; v[1] = s ? s.issued : v[6] || v[1]; if (!v[6]) v[6] = v[1]; v[7] = s ? s.id : ''; });
    });
  }
  // one row for each project that has money here: budget, invoiced, paid, costs
  function money(pid) { const b = D.budgets[pid], l = M.sales.filter(s => s.project === pid), k = M.costs.filter(c => !c.base && ['do zapłaty', 'zapłacona'].indexOf(c.state) >= 0), extra = b ? 0 : sum(k, c => sum(c.split.filter(s => s.kind === 'projekt' && s.ref === pid), s => +s.net)); return { pid, budget: b ? b.baseline.revenue : null, planCost: b ? b.baseline.cost : null, invoiced: r2(sum(l, netOf)), paid: r2(sum(l.filter(s => !s.fix && leftOf(s) <= 0), realNet)), costs: b ? b.spent : extra, wait: sum(M.costs.filter(c => ['nowa', 'w obiegu'].indexOf(c.state) >= 0 && !twin(c)), c => sum(c.split.filter(s => s.kind === 'projekt' && s.ref === pid), s => +s.net)) }; }
  const projects = () => D.projects.map(p => p.id).filter(id => D.budgets[id] || M.sales.some(s => s.project === id) || M.costs.some(c => c.split.some(s => s.kind === 'projekt' && s.ref === id)));

  // ----- Who sees what: finance and the head of the company see everything, a project manager and a salesperson their own -----
  const all = me => { const O = window.ORG; if (['em', 'zk', 'mk'].indexOf(me) >= 0) return true; return !!O && O.asgsOfPerson(O.M.live, me).some(a => (O.M.live.pos[a.pos] || {}).unit === 'finanse'); };
  // the amounts of a sale in a project: finance and the salesperson of the deal always, the people of the project by their insight
  const seesMoney = (me, pid) => all(me) || !pid || D.seesMoney(pid, me) || D.deals.some(d => d.owner === me && dealOf(pid) === d.id);
  const myProject = (me, pid) => { const p = pid && D.project(pid); return !!p && p.pm === me; }, seesSale = (me, i) => all(me) || (myProject(me, i.project) && seesMoney(me, i.project)) || (D.deals.some(d => d.owner === me && (d.id === i.deal || (i.project && dealOf(i.project) === d.id))) || (co(i.co) || {}).owner === me), seesCost = (me, c) => all(me) || c.split.some(s => s.kind === 'projekt' && myProject(me, s.ref));
  // a project of the example is made again from the start: its invoices go with the old one, its costs wait for a new split
  function forget(pid) {
    const gone = M.sales.filter(s => s.project === pid).map(s => s.id); M.sales = M.sales.filter(s => gone.indexOf(s.id) < 0 && gone.indexOf(s.fix) < 0); ['done', 'asked'].forEach(k => Object.keys(M[k] || {}).forEach(x => { if (x.indexOf(pid + ':') === 0) delete M[k][x]; }));
    M.costs.forEach(c => c.split.forEach(s => { if (s.kind === 'projekt' && s.ref === pid) Object.assign(s, { kind: 'firma', ref: '' }); })); save();
  }
  // the whole state for one "Cofnij"
  function snap() { const m = JSON.stringify(M), c = window.CASE ? window.CASE.snap(null) : null; return () => { M = JSON.parse(m); if (c) c(); save(); }; }
  sync();
  window.RB = { get M() { return M; }, TODAY, plus, gap, save, onOther: fn => { heard = fn; }, sale, costOf, netOf, realNet, forget, grossOf, costGross, leftOf, paidOf, fixes, saleState, saleTone, costState, costTone, twin, co, dealOf, plan, slotOf, accept, nextNo, issue, pay, note, addCost, setCost, splitSum, splitName, splitText, pmsOf, booked, refused, sync, money, projects, all, seesMoney, seesSale, seesCost, snap };
})();
