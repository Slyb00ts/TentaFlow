// ===== File: case-model.js - running cases of processes (window.CASE): the tasks people get, what they enter, what applications do in between =====
//
// A case is a record of BPM.M.cases and runs on the version it started on. c.run holds the engine state (tokens, results, parts, log);
// c.at, c.person, c.vals and c.log are what the lists of B01 read. Nothing here says who approves what: that comes from the task of the process.
//   start    a case of the process connected to an application (LNK), for a deal
//   tasksOf  what waits for a person; complete() ends their part and then runs every automatic step up to the next person
//   rights   whoever sees the deal in Sprzedaż sees the case, without a task as much as the process shows to such people; whoever only has a task sees what the task shows, until it is finished
//   handover a won deal goes to a project in its own process: c.ho keeps what the salesperson chose, what the project manager missed
//   costs    hours and expenses of preparing an offer; there is no limit and no approval of them
// The documents of a deal are the same files a project gets later. Loaded after bpm-model.js and links-model.js.
(function () {
  'use strict';
  const O = window.ORG, B = window.BPM, L = window.LNK, D = window.PJ_DATA, NOW = B.NOW, clone = B.clone, fold = t => String(t).toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/ł/g, 'l');

  // ----- Documents of deals: pages the assistant may quote -----
  const DOCS = {
    'sz-bms': [
      { name: 'Zapytanie ofertowe BMS 2027.pdf', from: 'klient', at: '2026-11-13', pages: 14, parts: [
        ['str. 3', 'Przedmiotem zamówienia jest nadzór nad ogrzewaniem i wentylacją w ośmiu budynkach szpitala wraz z integracją z działającym systemem NextApp.', 'zakres przedmiot budynki ile'], ['str. 5', 'Komunikacja ze sterownikami musi odbywać się przez protokoły Modbus TCP oraz BACnet/IP.', 'protokol sterowniki modbus bacnet komunikacja'],
        ['str. 6', 'System utrzymuje działanie przy utracie łączności z budynkiem przez co najmniej 24 godziny i uzupełnia dane po jej przywróceniu.', 'lacznosc awaria utrata dane brak internetu offline'], ['str. 8', 'Szkolenie obejmuje administratorów i operatorów wszystkich zmian. Wykonawca poda liczbę dni szkoleń.', 'szkolenia ile dni operatorzy administratorzy'],
        ['str. 9', 'Odbiór końcowy nastąpi nie później niż 30 czerwca 2027 r.', 'termin odbior kiedy koniec data'], ['str. 11', 'Kara umowna za każdy dzień opóźnienia w odbiorze wynosi 0,2% wynagrodzenia brutto.', 'kara kary umowne opoznienie'], ['str. 12', 'Oferty należy składać do 22 stycznia 2027 r. do godziny 12:00. Pytania przyjmujemy do 8 stycznia 2027 r.', 'termin oferta skladanie pytania kiedy']] },
      { name: 'Załącznik 1 - opis budynków.xlsx', from: 'klient', at: '2026-11-13', pages: 1, parts: [['wiersze 4-11', 'Budynki A-H, razem 214 punktów pomiarowych. Budynki C i F mają sterowniki z 2009 roku bez wyjścia sieciowego.', 'budynki punkty pomiarowe ile sterowniki stare bramki'], ['wiersz 15', 'Dostęp do budynku D (blok operacyjny) tylko w godzinach 20:00-5:00.', 'dostep godziny noc blok operacyjny ryzyko']] },
      { name: 'Notatka z wizji lokalnej.docx', from: 'Piotr Zieliński', at: '2026-11-20', pages: 2, parts: [['str. 1', 'W budynkach C i F potrzebne są bramki BACnet/IP, po jednej na węzeł cieplny, razem 8 sztuk.', 'bramki sprzet ile sztuk bacnet'], ['str. 2', 'Dział techniczny prosi o alarmy na telefon dyżurnego i o raport miesięczny zużycia ciepła.', 'alarmy telefon raport zuzycie wymagania dodatkowe']] }
    ],
    'urzad-bms': [{ name: 'Ogłoszenie o zamówieniu.pdf', from: 'klient', at: '2026-11-30', pages: 22, parts: [['str. 4', 'Zamówienie obejmuje system zarządzania budynkami w pięciu obiektach urzędu.', 'zakres budynki ile przedmiot'], ['str. 9', 'Kryteria oceny ofert: cena 60%, funkcjonalność 25%, termin realizacji 15%.', 'kryteria ocena cena'], ['str. 17', 'Termin składania ofert upływa 15 stycznia 2027 r.', 'termin skladanie oferta kiedy']] }],
    'ciep-bms': [{ name: 'Zapytanie - monitoring węzłów.pdf', from: 'klient', at: '2026-11-28', pages: 6, parts: [['str. 2', 'Monitoring obejmuje 34 węzły cieplne. Część sterowników nie obsługuje protokołu Modbus.', 'zakres wezly modbus sterowniki ile'], ['str. 5', 'Oczekujemy oferty do 29 stycznia 2027 r.', 'termin oferta kiedy']] }]
  };
  const REQS = { 'sz-bms': [['Nadzór nad ogrzewaniem i wentylacją w 8 budynkach', 'Zapytanie, str. 3', 'ok'], ['Modbus TCP i BACnet/IP', 'Zapytanie, str. 5', 'ok'], ['Praca bez łączności przez 24 godziny', 'Zapytanie, str. 6', 'ok'], ['Sterowniki bez sieci w budynkach C i F', 'Załącznik 1, wiersze 4-11', 'warn', 'potrzebne bramki, zapytanie o nich nie mówi'], ['Prace w bloku operacyjnym tylko nocą', 'Załącznik 1, wiersz 15', 'warn', 'wpływa na liczbę dni'], ['Liczba dni szkoleń', 'Zapytanie, str. 8', 'warn', 'klient jej nie podał'], ['Odbiór do 30.06.2027', 'Zapytanie, str. 9', 'ok']] };

  // ----- Cases -----
  const all = () => B.M.cases, closed = () => B.M.closed || (B.M.closed = []), byId = id => all().concat(closed()).filter(c => c.id === id)[0] || null, main = c => c.parent ? byId(c.parent.id) : c, childOf = c => all().filter(x => x.parent && x.parent.id === c.id)[0] || null;
  const ofDeal = id => all().concat(closed()).filter(c => c.deal === id && !c.parent && c.proc === ref('kwalifikacja'))[0] || null, ref = need => (L.M.links[need] || {}).ref;
  const def = c => B.defOf(c), node = (c, t) => def(c).nodes[t.node];
  // older records of the lists know only the step they stand on
  function run(c) {
    if (!c.run) { const p = def(c); c.run = { res: {}, tokens: [{ id: 't1', node: c.at, since: c.since, done: [] }], joins: {}, parts: {}, ended: [], n: 1, log: c.log.map(l => { const n = B.nodes(p).filter(x => x.name && l[2].indexOf(x.name) === 0)[0]; return { at: l[0], who: l[1], text: l[2], node: n ? n.id : null }; }) }; }
    // somebody was assigned by hand in the list of cases
    const t = c.run.tokens[0]; if (t && c.person && node(c, t).type === 'task' && c.person !== c.run.person) { if (node(c, t).who.many === 'all') { people(c, t); if (t.team.indexOf(null) >= 0) B.hand(node(c, t), t, null, c.person); } else t.who = c.person; c.run.person = c.person; }
    return c.run;
  }
  const ctx = c => ({ author: c.author, vals: c.vals, day: NOW.slice(0, 10) });
  function people(c, t) { return B.taskPeople(def(c), node(c, t), t, ctx(c)); }
  function engine(c, fn, now) {
    const r = run(c), R = Object.assign({ p: def(c), author: c.author, vals: c.vals, guard: 0 }, r, { now: now || NOW }), k = R.log.length; fn(R);
    c.run = { res: R.res, tokens: R.tokens, joins: R.joins, parts: R.parts, ended: R.ended, n: R.n, log: R.log, person: null }; c.vals = R.vals; c.person = null;
    R.log.slice(k).forEach(l => { const n = def(c).nodes[l.node]; if (n && n.type !== 'xor' && n.type !== 'and') c.log.push([l.at, l.who || null, l.text + (l.note ? '. „' + l.note + '”' : '')]); }); settle(c);
  }
  function settle(c) { const t = c.run.tokens[0]; if (t) { c.at = t.node; c.since = t.since; } }

  // ----- What applications do: the actions connected to automatic steps and to the results of a process -----
  const deal = c => c.deal ? D.deal(c.deal) : null, offerOf = c => { const d = deal(c); return d && d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null; };
  const setOffer = (o, x) => { Object.assign(o, x); D.putOffer(o); };
  const TOOLS = {
    'agent:streszczenie': c => { const l = DOCS[c.deal] || [], r = REQS[c.deal]; c.vals.streszczenie = c.deal === 'sz-bms' ? '8 budynków, 214 punktów pomiarowych, Modbus i BACnet. Odbiór do 30.06.2027, kara 0,2% za dzień.' : l.length ? l[0].parts.map(x => x[1]).slice(0, 2).join(' ') : c.vals.opis || 'Brak dokumentów do przeczytania.'; c.vals.wymog = r ? `${r.length} wymagań, ${r.filter(x => x[2] === 'warn').length} do wyjaśnienia` : 'Wymagania do spisania ręcznie'; },
    'agent:porownanie': c => { if (!B.has(c.vals.partner)) c.vals.partner = 'Instal-Aut'; },
    'tool:odblokuj': (c, at) => { const o = offerOf(c); if (o) setOffer(o, { state: 'zgoda na wysłanie', approval: Object.assign({}, o.approval, { state: 'zgoda', at }) }); },
    'tool:wyslij': (c, at) => { const o = offerOf(c); if (o) send(o, { by: c.author, at }); },
    'tool:projekt': c => { const v = c.vals, d = deal(c), l = [].concat(v.zespolmvp || []), p = D.addProject({ name: 'MVP: ' + (v.temat || c.title), template: 'rnd', client: d ? String(d.company).replace('company:', '') : null, unit: v.pion || 'qrd', pm: l[0] || c.author, deal: c.deal || null, functions: l.map((x, i) => ({ person: x, fn: i ? 'Developer' : 'PM', expires: null })), about: 'Sprawdzenie rozwiązania przed ofertą. Koszty idą na szansę.' }); v.projektmvp = p.name; c.mvp = p.id; }
  };
  // ----- Handover of a won deal to a project (S02) -----
  // What never passes: cost and margin, the estimate, notes and the chat with documents. It is not a choice, so it is not in c.ho.
  const handOf = id => all().concat(closed()).filter(c => c.deal === id && c.proc === ref('przekazanie') && !(c.end && c.end.stopped))[0] || null, isHand = c => !!c && c.proc === ref('przekazanie');
  const url = (c, me) => (main(c).invoice ? 'r01-rozliczenia.html' : isHand(main(c)) ? 's02-przekazanie.html' : 's01-kwalifikacja.html') + (main(c).invoice ? '?koszt=' + main(c).invoice + '&sprawa=' : '?sprawa=') + main(c).id + '&jako=' + (me || D.me);
  // documents of the deal the project may get: those of the client, those written on the way and the accepted offer
  function handDocs(id) {
    const m = ofDeal(id), o = offerOf({ deal: id }), v = m ? m.vals : {}, l = (DOCS[id] || []).concat(m && m.files || []).map(d => ({ name: d.name, from: d.from, at: d.at })), add = (n, from, at) => { if (n && !l.some(d => d.name === n)) l.push({ name: n, from, at }); };
    [].concat(v.pliki || []).forEach(n => add(n, 'klient', m.log[0][0].slice(0, 10))); [].concat(v.czesct || []).forEach(n => add(n, O.pname(m.author), o ? o.date : NOW.slice(0, 10))); if (o) add((o.file || {}).name || `Oferta ${o.version}.pdf`, O.pname(o.author), o.date); return l;
  }
  const kept = id => { const m = ofDeal(id); return [].concat(m && m.vals.czesch || []); };
  // hardware and software chosen by the experts: [who, name of the field, text]
  function handSolution(id) { const m = ofDeal(id), p = m && def(m), r = m && run(m).parts || {}, out = []; Object.keys(r).forEach(n => Object.keys(r[n]).forEach(w => ['soft', 'sprzet', 'partner', 'ryzyka'].forEach(f => { if (B.has(r[n][w][f])) out.push([w, B.field(p, f).name, r[n][w][f]]); }))); return out; }
  const shift = (iso, n) => { const x = new Date(iso + 'T12:00'); x.setDate(x.getDate() + n); return x.toISOString().slice(0, 10); };
  function handDefaults(d) {
    const m = ofDeal(d.id), v = m ? m.vals : {}, co = String(d.company).replace('company:', ''), parent = D.projects.filter(p => p.clientId === co && p.template === 'klient')[0], hosp = d.id === 'sz-bms', from = '2027-01-11', to = hosp ? '2027-06-30' : shift(from, 120);
    const pm = (d.team.filter(t => t[1] === 'PM')[0] || [])[0] || '', terms = hosp ? [['Odbiór końcowy', 'do 30.06.2027'], ['Kara za opóźnienie', '0,2% wynagrodzenia brutto za dzień'], ['Blok operacyjny (budynek D)', 'prace tylko 20:00-5:00']] : [];
    return { mode: 'new', project: '', name: d.title.split(' - ').pop().replace(/^./, x => x.toUpperCase()), template: 'realizacja', unit: v.pion || 'realizacja', parent: parent ? parent.id : '', from, to, pm, days: +v.praca || 0, off: {}, terms: terms.map((t, i) => ({ id: 't' + (i + 1), name: t[0], val: t[1] })),
      stages: hosp ? [{ id: 'e1', name: 'Projekt techniczny i dostawa bramek', date: '2027-02-26', pct: 30 }, { id: 'e2', name: 'Uruchomienie w 8 budynkach', date: '2027-05-28', pct: 50 }, { id: 'e3', name: 'Odbiór końcowy i szkolenia', date: to, pct: 20 }] : [{ id: 'e1', name: 'Odbiór końcowy', date: to, pct: 100 }], note: '', insight: { team: 'brak', pm: 'budzet', people: {} }, lacks: [] };
  }
  // everything the project will get, in the shape the project keeps; the preview of S02 and the project itself read the same record
  function handRecord(c) {
    const h = c.ho, d = deal(c), o = offerOf(c), on = (k, id) => !h.off[k + ':' + id], ppl = {}; ppl[h.pm || '?'] = h.insight.pm; Object.keys(h.insight.people).forEach(k => { ppl[k] = h.insight.people[k]; }); ppl[d.owner] = 'pelny';
    return { project: h.mode === 'old' ? h.project : c.project || '', deal: d.id, offer: o ? o.id : null, version: o ? o.version : null, accepted: o && o.answered || null, at: (h.sent || NOW), from: c.author, pm: h.pm, revenue: o ? o.revenue : d.value, days: on('blok', 'rozw') ? h.days : 0, lines: o ? o.lines.map(l => ({ what: l.what, qty: l.qty, unit: l.unit, price: l.price })) : [],
      solution: on('blok', 'rozw') ? handSolution(d.id) : [], reqs: (REQS[d.id] || []).filter((r, i) => on('req', i)), docs: handDocs(d.id).filter(x => on('doc', x.name)), people: d.people.map(p => p[0]).filter(p => on('os', p)), terms: h.terms.filter(t => t.name || t.val).map(t => [t.name, t.val]), stages: clone(h.stages), note: h.note, insight: { team: h.insight.team, people: ppl } };
  }
  // the case starts by itself when the deal is won; the salesperson who owns the deal prepares it
  function toHandover(id, at) { const d = D.deal(id), was = handOf(id); if (was || d.project) return was; const co = D.company(d.company), c = start(ref('przekazanie'), { title: d.title, deal: id, author: d.owner, now: at, vals: { firma: co ? co.name : '', temat: d.title.split(' - ').pop() } }); if (!c) return null; c.ho = handDefaults(d); if (!at) save(); return c; }
  const handStep = c => { const x = !c.end && now(c); return x ? (x.n.form.some(f => f.f === 'pm' && f.mode !== 'read') ? 'prep' : 'accept') : c.end ? 'done' : 'stuck'; };
  // the summary the process keeps: B01 shows it, the project manager reads it as one line
  function handVals(c) { const r = handRecord(c), h = c.ho, n = (k, a, b, e) => `${k} ${k === 1 ? a : k % 10 >= 2 && k % 10 <= 4 && (k % 100 < 12 || k % 100 > 14) ? b : e}`; return { projekt: h.mode === 'old' ? D.project(h.project).name : h.name, pm: [h.pm], przechodzi: [r.version ? 'oferta ' + r.version : '', n(r.reqs.length, 'wymaganie', 'wymagania', 'wymagań'), n(r.docs.length, 'dokument', 'dokumenty', 'dokumentów'), n(r.stages.length, 'etap', 'etapy', 'etapów')].filter(Boolean).join(', '), slowo: h.note }; }
  // what is missing before it can be sent
  function handMissing(c) {
    const h = c.ho, out = []; if (h.mode === 'old' ? !h.project : !h.name) out.push(h.mode === 'old' ? 'wybierz projekt' : 'wpisz nazwę projektu'); if (!h.pm) out.push('wybierz kierownika projektu'); if (h.mode === 'new' && h.from && h.to && h.to <= h.from) out.push('koniec projektu musi być po początku');
    const s = h.stages.reduce((a, x) => a + (+x.pct || 0), 0); if (h.stages.length && s !== 100) out.push(`etapy razem mają dać 100%, jest ${s}%`); if (h.stages.some(x => !x.name || !x.date)) out.push('uzupełnij nazwy i daty etapów'); const l = h.lacks.filter(x => !x.answer && !x.old).length; if (l) out.push(`odpowiedz na zgłoszone braki (${l})`); return out;
  }
  function handSend(c, at) { const x = now(c); c.ho.sent = at || NOW; Object.assign(c.vals, handVals(c)); const r = complete(c, x.t, x.n.out[0].id, c.author, '', Object.assign({}, c.vals), at); if (!at) save(); return r; }
  // the project manager takes it, or gives it back with a list; the list is also the note of the decision in the history
  function handAnswer(c, yes, at) { const x = now(c), l = c.ho.lacks.filter(q => !q.answer && !q.old), out = x.n.out.filter(o => (o.tone === 'ok') === yes)[0]; if (yes) c.ho.lacks.forEach(q => { q.old = true; }); const r = complete(c, x.t, out.id, x.who, yes ? '' : l.map(q => q.text).join(' '), Object.assign({}, c.vals), at); if (!at) save(); return r; }
  // the salesperson takes it back before the answer: the case returns to the step of preparing
  function handRecall(c) { const n = B.nodes(def(c)).filter(q => q.type === 'task' && q.form.some(f => f.f === 'pm' && f.mode !== 'read'))[0]; if (!n || c.end) return; c.run.tokens = [{ id: 't' + ++c.run.n, node: n.id, since: NOW, done: [] }]; c.run.log.push({ at: NOW, node: null, who: D.me, text: 'Cofnięte przed przyjęciem' }); c.log.push([NOW, D.me, 'Cofnięte przed przyjęciem']); c.ho.lacks = c.ho.lacks.filter(q => q.old || q.answer); settle(c); save(); }
  // a won deal may stay without a project, e.g. a delivery that nobody has to run
  function handClose(c, why) { all().splice(all().indexOf(c), 1); c.end = { at: NOW, by: D.me, why: 'Bez projektu', stopped: true }; c.run.tokens = []; c.run.log.push({ at: NOW, node: null, who: D.me, text: 'Zamknięte bez projektu', note: why }); c.log.push([NOW, D.me, 'Zamknięte bez projektu: ' + why]); closed().unshift(c); save(); }
  // the key of the tasks: an abbreviation from the name, otherwise the first letters; never one that is taken
  function keyFor(name) { const w = name.split(/[^A-Za-zĄĆĘŁŃÓŚŹŻąćęłńóśźż0-9]+/).filter(Boolean), k = (w.filter(x => /^[A-Z]{2,5}$/.test(x))[0] || fold(w.map(x => x[0]).join('')).toUpperCase().replace(/[^A-Z]/g, '').slice(0, 4) || 'PR'); let out = k, n = 2; while (D.projects.some(p => p.key === out)) out = k + String.fromCharCode(64 + n++); return out; }
  TOOLS['tool:przekaz'] = (c, at) => {
    const h = c.ho, d = deal(c); if (!h) return; if (h.mode === 'old') c.project = h.project;
    else { const co = String(d.company).replace('company:', ''), days = 'Pierwszy etap · ' + (h.stages[0] ? h.stages[0].date.slice(8) + '.' + h.stages[0].date.slice(5, 7) : 'do ustalenia');
      c.project = D.addProject({ name: h.name, key: keyFor(h.name), template: h.template, client: co, unit: h.unit, parent: h.parent || null, pm: h.pm, owner: h.pm, deal: d.id, isNew: true, created: at, narrow: h.parent ? [{ kind: 'unit', ref: 'sprzedaz' }] : [], contract: d.contract || null, golive: h.to, start: h.from, functions: [{ person: h.pm, fn: 'PM', expires: null, admin: true }], about: `Z szansy: ${d.title}`, next: days }).id; }
    D.putHandover(handRecord(c));
  };
  // results: the administrator connects each end of a process with one of these in Połączenia
  const RESULTS = {
    ksieguj: c => window.RB && window.RB.booked(c.invoice), odrzuc: c => window.RB && window.RB.refused(c.invoice, (c.run.log.filter(l => l.note).pop() || {}).note),
    wyslana: c => D.patchDeal(c.deal, { stage: 'oferta', probability: 60, value: c.vals.kwota || deal(c).value }),
    przegrana: c => D.patchDeal(c.deal, { stage: 'przegrana', lostAt: deal(c).stage, lostWhy: 'Rezygnacja: ' + (c.vals.powod || 'nie składamy oferty'), probability: 0, next: null }),
    rfi: c => D.patchDeal(c.deal, { stage: 'przegrana', lostAt: deal(c).stage, lostWhy: 'Zapytanie informacyjne, odpowiedź wysłana', probability: 0, next: null }),
    projekt: c => { if (c.project) D.patchDeal(c.deal, { project: c.project }); }, bezzmian: () => {},
    odblokuj: () => {}, szkic: c => { const o = offerOf(c); if (o) setOffer(o, { state: 'robocza', approval: Object.assign({}, o.approval, { state: 'zwrot' }) }); }
  };
  const linkOf = c => L.NEEDS.filter(n => n.kind === 'proc' && ref(n.id) === c.proc)[0];

  // runs everything that needs no person; returns the case that waits for somebody now, or null when the whole thing ended
  function advance(c, now) {
    for (let g = 0; g < 40; g++) {
      const t = run(c).tokens.filter(x => ['service', 'call'].indexOf(node(c, x).type) >= 0 && !x.child)[0]; if (!t) break; const n = node(c, t);
      if (n.type === 'service') { if (TOOLS[n.ref] && (!c.deal || deal(c))) TOOLS[n.ref](c, now || NOW); engine(c, R => B.finish(R, t.id, '', null), now); }
      else { t.child = true; const o = offerOf(c); if (o && n.proc === ref('zgoda')) setOffer(o, { state: 'czeka na zgodę', approval: { proc: B.M.defs[n.proc].live.name, approver: null, state: 'czeka', since: now || NOW } }); start(n.proc, { title: c.title, deal: c.deal, author: c.author, vals: clone(c.vals), parent: { id: c.id, token: t.id }, now, id: c.childId }); delete c.childId; }
    }
    stage(c); if (c.run.tokens.length) return c; const end = c.run.ended[c.run.ended.length - 1]; if (!end) return c;
    all().splice(all().indexOf(c), 1); c.end = { at: now || NOW, by: null, why: end }; closed().unshift(c); const need = linkOf(c), fx = need && (L.M.links[need.id].fx || {})[end]; if (fx && RESULTS[fx] && (deal(c) || c.invoice)) RESULTS[fx](c);
    if (c.parent) { const m = byId(c.parent.id), t = m && run(m).tokens.filter(x => x.id === c.parent.token)[0]; if (t) { engine(m, R => B.finish(R, t.id, end, null), now); return advance(m, now); } } return null;
  }
  // Sprzedaż shows the stage by itself: a step that asks for the amount of the offer means the deal is at the offer
  function stage(c) { const d = deal(c); if (!d || c.parent || ['wygrana', 'przegrana', 'commit'].indexOf(d.stage) >= 0) return; const t = c.run.tokens[0]; if (!t) return; const n = node(c, t), s = !c.run.log.some(l => l.who) ? 'lead' : n.type === 'call' || (n.form || []).some(x => x.f === 'kwota') ? 'oferta' : 'kwalifikacja'; if (d.stage !== s) D.patchDeal(d.id, { stage: s, since: O.TODAY, probability: s === 'oferta' ? 50 : s === 'lead' ? 10 : 30 }); }
  function start(proc, o) {
    const d = B.M.defs[proc]; if (!d || !d.live) return null; const link = L.NEEDS.map(n => L.M.links[n.id]).filter(l => l && l.ref === proc && l.ver !== 'live')[0], ver = link ? link.ver : B.version(proc), p = d.versions.filter(v => v.n === ver)[0].def; let i = all().length + closed().length + 1; while (byId('c-' + i)) i++;
    const r = B.startRun(p, { author: o.author, vals: o.vals || {} }), at = o.now || NOW, c = { id: o.id || 'c-' + i, proc, ver, title: o.title, deal: o.deal || null, invoice: o.invoice || null, author: o.author, day: '', person: null, vals: r.vals, log: [[at, o.author, 'Początek: ' + (r.log[0] ? r.log[0].text : p.name)]], parent: o.parent || null, costs: [], chat: [], asks: [] };
    r.tokens.forEach(t => { t.since = at; }); r.log.forEach(l => { l.at = at; }); c.run = { res: r.res, tokens: r.tokens, joins: r.joins, parts: r.parts, ended: r.ended, n: r.n, log: r.log, person: null }; settle(c); all().push(c); advance(c, o.now); return c;
  }
  const cost = (c, x) => { c.costs = c.costs || []; c.costs.push(Object.assign({ id: 'k' + (c.costs.length + 1), at: O.TODAY, who: D.me }, x)); };
  const KINDS = { przyg: ['Godziny', 'h'], wydatki: ['Wydatek', 'zł'], kosztmvp: ['Warsztaty i MVP', 'zł'] };
  function complete(c, t, out, who, note, v, now) {
    const n = node(c, t); people(c, t);
    // a person who got the decision by hand is checked again when they decide: the rule or the data may have changed since
    if (!now && (t.byHand || {})[who] === 'rule' && !canTake(c, t, who)) return null;
    n.form.forEach(x => { const f = B.field(def(c), x.f); if (f && f.add && x.mode !== 'read' && B.has(v[x.f])) cost(c, { kind: x.f, v: +v[x.f], what: n.name, who, at: (now || NOW).slice(0, 10) }); });
    const asks = n.form.some(x => x.f === 'kwota' && x.mode !== 'read'); engine(c, R => B.finish(R, t.id, out, who, note, v), now); const stays = c.run.tokens.some(x => x.id === t.id); if (asks && !stays) offer(c, who); const next = stays ? c : advance(c, now); if (!now) save(); return next;
  }
  // the offer of the deal takes the amount and the cost entered in the process; without a draft a first version is made
  function offer(c, who) {
    const d = deal(c), v = c.vals; if (!d) return; let o = offerOf(c); const m = +v.kwota ? Math.round((v.kwota - (+v.koszt || 0)) / v.kwota * 1000) / 10 : 0; v.marza = m;
    if (!o || ['robocza', 'czeka na zgodę'].indexOf(o.state) < 0) { const k = d.offers.length + 1; o = D.sumOffer({ id: d.id + '-v' + k, kind: 'offer', deal: d.id, version: 'v' + k, date: O.TODAY, state: 'robocza', author: who, lines: [{ what: v.temat || c.title, qty: 1, unit: 'kpl.', cost: +v.koszt || 0, price: +v.kwota || 0 }] }); if (d.offers.length) setOffer(D.offer(d.offers[d.offers.length - 1]), { state: 'zastąpiona' }); D.putOffer(o); D.patchDeal(d.id, { offers: d.offers.concat(o.id) }); }
    else if (o.revenue !== +v.kwota || o.cost !== +v.koszt) { const l = o.lines.length === 1 ? [] : o.lines, s = l.reduce((a, x) => [a[0] + x.qty * x.cost, a[1] + x.qty * x.price], [0, 0]); setOffer(o, D.sumOffer(Object.assign(o, { lines: l.concat({ what: l.length ? 'Korekta z kwalifikacji' : o.lines[0].what, qty: 1, unit: 'kpl.', cost: +v.koszt - s[0], price: +v.kwota - s[1] }) }))); }
    D.patchDeal(d.id, { value: +v.kwota });
  }
  function save() { B.save(); }

  // ----- The offer between the process and the client -----
  // one name and colour of a state for every screen of Sprzedaż
  const OFFER = { 'robocza': ['muted', 'wersja robocza'], 'czeka na zgodę': ['warn', 'czeka na zgodę'], 'zgoda na wysłanie': ['ok', 'zgoda na wysłanie'], 'wysłana': ['info', 'wysłana'], 'przyjęta': ['ok', 'przyjęta przez klienta'], 'odrzucona': ['bad', 'odrzucona przez klienta'], 'zastąpiona': ['muted', 'zastąpiona'] };
  const offerSt = o => OFFER[o.state] || ['muted', o.state], openOf = id => all().filter(c => c.deal === id && !c.parent && !isHand(c))[0] || null;
  // the consent that is being given now, whoever started it: the qualification or a new version of an offer already sent
  const consent = id => { const c = all().filter(x => x.deal === id && x.proc === ref('zgoda'))[0]; return c ? now(c) : null; };
  // the last answer to an offer of the deal: {who, at, text, note}
  const lastWord = id => { const c = closed().filter(x => x.deal === id && x.proc === ref('zgoda') && x.run)[0]; return c && c.run.log.filter(l => l.who && l.node && def(c).nodes[l.node].type === 'task').pop() || null; };
  // who takes a draft further: its step of the qualification, an earlier step of it, or the author directly when nothing is open
  function draftWay(id) { const c = openOf(id); if (!c) return { k: B.M.defs[ref('zgoda')] && B.M.defs[ref('zgoda')].live ? 'free' : 'none' }; const x = now(c); return { k: x && (x.n.form || []).some(f => f.f === 'kwota' && f.mode !== 'read') ? 'step' : 'early', c, x }; }
  // who will answer to this offer, read from the process before anybody is asked: {person, step}
  function willAsk(o) { const p = (B.M.defs[ref('zgoda')] || {}).live, t = p && B.nodes(p).filter(n => n.type === 'task')[0]; return t ? Object.assign(B.resolve(p, t, { author: o.author, vals: { kwota: o.revenue } }), { steps: t.who.steps || [] }) : null; }
  function askConsent(o, who, at) {
    const d = D.deal(o.deal), m = ofDeal(d.id), co = D.company(d.company), need = ref('zgoda'); if (draftWay(d.id).k !== 'free') return null;
    setOffer(o, { state: 'czeka na zgodę', approval: { proc: B.M.defs[need].live.name, approver: null, state: 'czeka', since: at || NOW } });
    const c = start(need, { title: d.title, deal: d.id, author: who, now: at, vals: Object.assign(m ? clone(m.vals) : { firma: co ? co.name : '', temat: d.title.split(' - ').pop() }, { kwota: o.revenue, koszt: o.cost, marza: o.margin }) }); if (!at) save(); return c;
  }
  // the author takes the offer back before the answer; in a qualification the case returns to the step that makes the offer
  function withdraw(id) {
    const x = consent(id), o = x && offerOf(x.c); if (!x) return; all().splice(all().indexOf(x.c), 1); x.c.end = { at: NOW, by: D.me, why: 'Wycofana przez autora' }; x.c.run.log.push({ at: NOW, node: null, who: D.me, text: 'Oferta wycofana przed decyzją' }); x.c.log.push([NOW, D.me, 'Oferta wycofana przed decyzją']); closed().unshift(x.c);
    if (o) setOffer(o, { state: 'robocza', approval: null }); const m = x.c.parent && byId(x.c.parent.id), n = m && B.nodes(def(m)).filter(q => q.type === 'task' && q.form.some(f => f.f === 'kwota' && f.mode !== 'read'))[0];
    if (n) { m.run.tokens = [{ id: 't' + ++m.run.n, node: n.id, since: NOW, done: [] }]; m.run.log.push({ at: NOW, node: null, who: D.me, text: 'Oferta wycofana, wraca: ' + n.name }); m.log.push([NOW, D.me, 'Oferta wycofana, wraca: ' + n.name]); settle(m); stage(m); } save();
  }
  // sending is always an activity of the deal; the version the client had before stops being the current one
  function send(o, x) {
    const d = D.deal(o.deal), at = x.at || NOW; d.offers.forEach(id => { const q = D.offer(id); if (q !== o && q.state === 'wysłana') setOffer(q, { state: 'zastąpiona' }); }); setOffer(o, { state: 'wysłana', date: at.slice(0, 10) });
    const act = D.addActivity({ id: 'a-sent-' + o.id, kind: 'activity', type: 'email', deal: d.id, company: d.company, at, who: x.to || (d.people[0] || [])[0] || null, by: x.by, dir: 'out', title: x.title || `Oferta ${o.version}: ${d.title}`, ref: 'offer:' + o.id, state: 'wykonana', attach: x.file || `Oferta ${o.version}.pdf` });
    if (['commit', 'wygrana', 'przegrana'].indexOf(d.stage) < 0) D.patchDeal(d.id, { stage: 'oferta', probability: 60, since: O.TODAY, next: d.next || { what: 'Telefon: czy oferta doszła', due: '2026-12-07', type: 'call', ref: null } }); return act;
  }
  // the answer of the client: an accepted offer is what the project will get, a refusal closes the deal
  function answer(o, yes, why, at) {
    setOffer(o, { state: yes ? 'przyjęta' : 'odrzucona', answered: (at || NOW).slice(0, 10) }); D.addActivity({ id: 'a-ans-' + o.id, kind: 'activity', type: 'note', deal: o.deal, company: D.deal(o.deal).company, at: at || NOW, by: at ? D.deal(o.deal).owner : D.me, title: yes ? `Klient przyjął ofertę ${o.version}` : `Klient odrzucił ofertę ${o.version}: ${why}`, ref: 'offer:' + o.id, state: 'wykonana' });
    if (yes) D.patchDeal(o.deal, { stage: 'commit', probability: 90, since: O.TODAY, next: { what: 'Podpisanie umowy', due: '2026-12-15', ref: null } }); else lose(o.deal, why);
  }
  function lose(id, why) { const c = openOf(id), d = D.deal(id); if (c) stop(c, why); else D.patchDeal(id, { stage: 'przegrana', lostAt: d.stage, lostWhy: why, probability: 0, next: null }); }
  // why a deal cannot be moved to a stage by hand; an empty text means it can. While a case is open the stage follows its steps.
  function stageBlock(id, to) {
    const d = D.deal(id), o = d.offers.length ? D.offer(d.offers[d.offers.length - 1]) : null, c = openOf(id), x = c && now(c); if (d.project) return `Z tej szansy jest już projekt ${(D.project(d.project) || {}).name || ''}.`; const hd = handOf(id); if (hd && !hd.end && handStep(hd) === 'accept') return `Przekazanie czeka na: ${O.pname(hd.ho.pm)}. Najpierw je cofnij.`; if (to === 'przegrana') return '';
    if (to !== 'commit' && to !== 'wygrana') return c ? `Etap zmienia się sam razem ze sprawą. Teraz: ${x ? x.n.name : 'brak zadania'}${x && x.who ? ', ' + O.pname(x.who) : ''}.` : '';
    if (!o) return 'Najpierw potrzebna jest oferta.'; if (o.state === 'czeka na zgodę') return `Oferta ${o.version} czeka na zgodę: ${x && x.who ? O.pname(x.who) : 'brak osoby'}.`; if (['wysłana', 'przyjęta'].indexOf(o.state) < 0) return `Klient nie dostał jeszcze oferty ${o.version}.`; return '';
  }

  // ----- Reading -----
  const taskTokens = c => run(c).tokens.filter(t => node(c, t).type === 'task');
  // what waits for a person: [{c, t, n, w, choose}]
  const tasksOf = me => all().reduce((a, c) => a.concat(def(c) ? taskTokens(c).map(t => ({ c, t, n: node(c, t), w: people(c, t) })).filter(x => x.w.chooser ? x.w.chooser === me : x.w.left.indexOf(me) >= 0).map(x => Object.assign(x, { choose: x.w.chooser === me })) : []), []);
  const due = (c, t) => B.dueOf(node(c, t).type === 'task' ? node(c, t) : { due: null }, c.vals, t.since);
  // where a deal stands: the case itself or the process it is waiting for
  function now(c) { const k = c && !c.end && childOf(c), x = k || c; if (!x || x.end) return null; const t = run(x).tokens[0]; if (!t) return null; const n = node(x, t), w = n.type === 'task' ? people(x, t) : { left: [], list: [], trace: [] }; return { c: x, t, n, w, who: w.chooser || w.left[0] || null, due: due(x, t) }; }
  // steps for people from the start to the wanted result: done, now, still to come by the shortest way
  const answered = c => { const k = closed().filter(x => x.parent && x.parent.id === c.id)[0], l = k && k.log.filter(x => x[1]).pop(); return l ? [l[1]] : []; };
  function path(c) {
    const p = def(c), r = run(c), out = [], add = (id, state, x) => { const i = out.findIndex(q => q.id === id); if (i >= 0) out.splice(i, 1); out.push(Object.assign({ id, name: p.nodes[id].name, state }, x)); }, human = n => n && (n.type === 'task' || n.type === 'call');
    r.log.forEach(l => { if (human(p.nodes[l.node]) && !/wspólny wynik/.test(l.text)) { const was = out.filter(q => q.id === l.node)[0]; add(l.node, 'done', { who: (was && was.who || []).concat(l.who || (p.nodes[l.node].type === 'call' ? answered(c) : [])).filter((x, i, a) => a.indexOf(x) === i), at: l.at, count: (was ? was.count : 0) + 1 }); } });
    r.tokens.forEach(t => { if (human(p.nodes[t.node])) add(t.node, 'now', { t }); }); if (c.end) return out; const need = linkOf(c), good = need && Object.keys(L.M.links[need.id].fx).filter(e => L.M.links[need.id].fx[e] === need.fx[0][0])[0]; const first = r.tokens[0]; if (!first) return out;
    // a decision by a field that is already known goes one way, by default only when nothing else fits
    const ways = (n, es, v) => { if (n.type !== 'xor' || n.by !== 'field' || !B.has(v)) return es; const m = es.filter(e => !e.def && (e.val === v || (e.val && e.val[0] === '!' && B.match(v, e.val)))); return m.length ? m : es.filter(e => e.def); };
    const seen = {}, q = [[first.node, []]]; while (q.length) { const [id, l] = q.shift(); if (seen[id]) continue; seen[id] = 1; const n = p.nodes[id]; if (n.type === 'end' && (!good || n.name === good)) { l.forEach(x => { if (!out.some(y => y.id === x && y.state === 'now')) add(x, 'next'); }); return out; } ways(n, B.outE(p, id), id !== first.node && c.vals[n.field]).forEach(e => q.push([e.to, human(p.nodes[e.to]) ? l.concat(e.to) : l])); } return out;
  }
  const went = c => run(c).log.map(l => l.node).filter(Boolean), taskSees = x => B.shown(x.n, x.c.vals, went(x.c));
  const as = (c, me) => main(c).author === me ? 'author' : 'others';
  // full = sees the deal in Sprzedaż; task = only what the task shows, while it is theirs
  function rights(c, me) { const mine = tasksOf(me).filter(x => x.c === c || (c.parent ? false : x.c.parent && x.c.parent.id === c.id)), m = main(c); if (m.author === me || (m.deal && L.hasApp(me, 'sprzedaz') && L.deals(me).some(d => d.id === m.deal))) { const own = mine.reduce((a, x) => a.concat(taskSees(x)), []), rest = m.end ? B.GROUPS.map(g => g.id) : B.restShown(def(m), as(m, me), m.vals, went(m)); return { k: 'full', sees: B.GROUPS.map(g => g.id).filter(g => own.indexOf(g) >= 0 || rest.indexOf(g) >= 0), mine }; } return mine.length ? { k: 'task', sees: mine.reduce((a, x) => a.concat(taskSees(x)), []), mine } : { k: 'none', sees: [], mine }; }
  const owner = (c, me) => main(c).author === me || B.isOwner();

  // ----- What people do besides the form -----
  function choose(c, t, id) { const w = people(c, t); B.hand(node(c, t), t, null, id); c.run.log.push({ at: NOW, node: t.node, who: w.chooser, text: 'Zadanie dla: ' + O.pname(id) }); c.log.push([NOW, w.chooser, 'Zadanie dla: ' + O.pname(id)]); save(); }
  // Who may get a task by hand. Work may go to anybody but an excluded author. A decision (a task with several results) stays with the
  // people its rule in the process names: them, whoever covers for them and their superiors. null = anybody. Only when the rule finds
  // nobody at all may the owner of processes appoint a person, so the case does not stop for good.
  const decides = n => n.type === 'task' && n.out.length > 1, barred = (c, n) => n.who.notAuthor ? [c.author] : [];
  function mayTake(c, t) {
    const n = node(c, t); if (!decides(n)) return null; const r = B.resolve(def(c), n, ctx(c)), out = r.list.concat(r.trace.map(x => x.who).filter(Boolean)); if (!r.list.length && B.isOwner()) return null;
    out.slice().forEach(id => { let x = id; for (let g = 0; g < 12 && x; g++) { x = B.bossOf(x, ctx(c).day, 'approvals'); if (x && out.indexOf(x) >= 0) break; if (x) out.push(x); } }); return out.filter((x, i, a) => a.indexOf(x) === i && barred(c, n).indexOf(x) < 0 && !O.isAway(x, ctx(c).day));
  }
  const canTake = (c, t, id) => { const l = mayTake(c, t); return l ? l.indexOf(id) >= 0 : barred(c, node(c, t)).indexOf(id) < 0; };
  function assign(c, t, from, id, why) { const n = node(c, t); if (!canTake(c, t, id)) return; people(c, t); B.hand(n, t, from, id); (t.byHand = t.byHand || {})[id] = mayTake(c, t) ? 'rule' : 'open'; c.log.push([NOW, D.me, `Przydzielone: ${O.pname(id)}. ${why}`]); c.run.log.push({ at: NOW, node: t.node, who: D.me, text: `${n.name}, przydzielone: ${O.pname(id)}. ${why}`, side: true }); save(); }
  function remind(c, t, id) { t.reminded = NOW; c.log.push([NOW, D.me, 'Przypomnienie: ' + O.pname(id)]); c.run.log.push({ at: NOW, node: null, who: D.me, text: 'Przypomnienie wysłane: ' + O.pname(id) }); save(); }
  // a change of scope after the consent opens the work of the experts again; a running approval is dropped, because it was about another offer
  const reopenNode = c => run(c).log.map(l => def(c).nodes[l.node]).filter(n => n && n.type === 'task' && n.who.many === 'all')[0] || null;
  function reopen(c, why) {
    const n = reopenNode(c), k = childOf(c) || all().filter(x => x !== c && x.deal === c.deal && x.proc === ref('zgoda'))[0]; if (!n) return; if (c.end) { closed().splice(closed().indexOf(c), 1); delete c.end; c.run.ended = []; all().push(c); } if (k) { all().splice(all().indexOf(k), 1); k.end = { at: NOW, by: D.me, why: 'Zmiana zakresu' }; k.log.push([NOW, D.me, 'Przerwane: zmiana zakresu']); closed().unshift(k); const o = offerOf(c); if (o && o.state === 'czeka na zgodę') setOffer(o, { state: 'robocza', approval: null }); }
    c.run.tokens = [{ id: 't' + ++c.run.n, node: n.id, since: NOW, done: [] }]; c.run.log.push({ at: NOW, node: null, who: D.me, text: 'Zmiana zakresu, wraca: ' + n.name, note: why }); c.log.push([NOW, D.me, `Zmiana zakresu: ${why}`]); settle(c); stage(c); save();
  }
  const addCost = (c, x) => { cost(c, x); c.vals[x.kind] = (+c.vals[x.kind] || 0) + x.v; save(); }, dropCost = (c, id) => { const x = c.costs.filter(y => y.id === id)[0]; if (!x) return; c.costs = c.costs.filter(y => y !== x); c.vals[x.kind] = (+c.vals[x.kind] || 0) - x.v; save(); };

  // ----- Asking the documents: an answer only with a source, otherwise a question to the client -----
  const words = t => fold(t).split(/[^a-z0-9]+/).filter(w => w.length > 2), docsOf = c => (DOCS[main(c).deal] || []).concat(main(c).files || []);
  function ask(c, q) {
    const ws = words(q).map(w => w.slice(0, 5)), hits = []; docsOf(c).forEach(d => (d.parts || []).forEach(x => { const k = words(x[2] + ' ' + x[1]), top = words(x[2]), s = ws.reduce((a, w) => a + (top.some(y => y.indexOf(w) === 0) ? 2 : k.some(y => y.indexOf(w) === 0) ? 1 : 0), 0); if (s > 1) hits.push({ s, doc: d.name, at: x[0], text: x[1] }); }));
    const best = hits.sort((a, b) => b.s - a.s).filter(h => h.s >= hits[0].s - 1).slice(0, 2), m = main(c), e = { id: 'q' + ((m.chat = m.chat || []).length + 1), at: NOW, who: D.me, q, a: best.length ? best.map(h => h.text).join(' ') : '', src: best.map(h => ({ doc: h.doc, at: h.at, text: h.text })) }; m.chat.push(e); save(); return e;
  }
  const toClient = (c, text) => { const m = main(c); m.asks = m.asks || []; m.asks.push({ id: 'p' + (m.asks.length + 1), text, at: NOW, who: D.me, state: 'do wysłania' }); save(); };

  // ----- Example: the hospital deal at any step -----
  // version 1 of the offer is below 500 000 zł, so the sales director answers; version 2 is above it and goes to the head of the company
  const FIRM = 'Szpital Wojewódzki im. Kopernika', V = {
    reg: { firma: FIRM, temat: 'Moduł BMS 2027', rodzaj: 'RFP', termin: '2027-01-22', wartosc: 480000, opis: 'Nadzór nad ogrzewaniem i wentylacją w 8 budynkach, połączony z działającym NextApp.', pliki: ['Zapytanie ofertowe BMS 2027.pdf', 'Załącznik 1 - opis budynków.xlsx'], kontakt: 'Jacek Wieczorek' }, kla: { sciezka: 'Wiemy na czym i mamy to', pion: 'infra', eksperci: ['ms', 'ip'] },
    ip: { soft: 'Sterowniki przez Modbus TCP i BACnet/IP', sprzet: 'Bramki BACnet/IP, 8 szt.', partner: 'Instal-Aut (montaż)', praca: 40, mvp: 'nie', ryzyka: 'Budynki C i F: sterowniki z 2009 roku' }, ms: { soft: 'NextApp z modułem BMS, bez zmian w kodzie', sprzet: 'Serwer klienta wystarczy', praca: 24, mvp: 'nie', ryzyka: 'Prace w bloku operacyjnym tylko nocą' },
    of1: { czesct: ['Część techniczna v1.docx'], czesch: ['Kosztorys v1.xlsx'], kwota: 480000, koszt: 180400, wspol: ['ms'], przyg: 9 }, of2: { czesct: ['Część techniczna v2.docx'], czesch: ['Kosztorys v2.xlsx'], kwota: 509000, koszt: 190000, wspol: ['ms'], przyg: 3, wydatki: 640 } };
  // [who, values, when, result, note, version of the offer that must be the last one before this step]
  const STEPS = [['kw', V.reg, '2026-11-13T09:40'], ['aw', V.kla, '2026-11-16T14:10'], ['ip', V.ip, '2026-11-23T12:30'], ['ms', V.ms, '2026-11-24T15:20'], ['rb', {}, '2026-11-25T10:15', 'zgoda'], ['kw', V.of1, '2026-11-26T12:20', '', '', 1], ['dh', {}, '2026-11-27T09:30', 'nie', 'Klient prosił o więcej dni szkoleń. Dodaj je i popraw wycenę integracji.'], ['kw', V.of2, '2026-12-02T15:10', '', '', 2], ['mk', {}, '2026-12-03T10:10', 'tak']];
  const UNTIL = { rejestracja: 0, klasyfikacja: 1, dobor: 3, mvp: 4, techniczna: 4, oferta: 5, zgoda: 8, koniec: 9 };
  function demo(until, quick) {
    const far = UNTIL[until], old = byId('c-bms-k'), keep = c => c.deal !== 'sz-bms'; if (old && old.mvp) D.removeProject(old.mvp); const hd = handOf('sz-bms'); if (hd && hd.project) { if (window.RB) window.RB.forget(hd.project); D.removeHandover(hd.project); if (hd.ho.mode === 'new') D.removeProject(hd.project); } B.M.cases = all().filter(keep); B.M.closed = closed().filter(keep);
    D.activities.filter(a => /^a-(sent|ans)-/.test(a.id) && a.deal === 'sz-bms').forEach(a => D.removeActivity(a.id)); D.deal('sz-bms').offers.filter(id => ['sb-v1', 'sb-v2'].indexOf(id) < 0).forEach(D.removeOffer);
    D.patchDeal('sz-bms', { stage: 'kwalifikacja', value: 480000, lostAt: null, lostWhy: null, offers: [], project: null }); [['sb-v1'], ['sb-v2']].forEach(k => { delete D.offer(k[0]).answered; });
    const c = start(ref('kwalifikacja'), { id: 'c-bms-k', title: 'Szpital - moduł BMS 2027', deal: 'sz-bms', author: 'kw', vals: { firma: FIRM, temat: V.reg.temat, kontakt: V.reg.kontakt }, now: '2026-11-13T09:05' }); if (!c) return null;
    STEPS.slice(0, far).forEach((s, i) => {
      const when = quick && i > 6 ? ['2026-11-27T15:10', '2026-11-30T10:10'][i - 7] : s[2];
      const x = now(c); if (!x || x.n.type !== 'task') return; if (s[5]) { D.patchDeal('sz-bms', { offers: ['sb-v1', 'sb-v2'].slice(0, s[5]) }); if (s[5] === 2) { c.childId = 'c-bms'; setOffer(D.offer('sb-v1'), { state: 'zastąpiona' }); } setOffer(D.offer('sb-v' + s[5]), { state: 'robocza', approval: null }); }
      const v = Object.assign({}, x.c.vals); x.n.form.forEach(q => { if (B.field(def(x.c), q.f).add) delete v[q.f]; }); Object.assign(v, clone(s[1])); if (until === 'mvp' && (i === 2 || i === 3)) Object.assign(v, { mvp: 'MVP', zespolmvp: ['ip', 'ms'] });
      complete(x.c, x.t, s[3] || x.n.out[0].id, s[0], s[4] || '', v, when); if (i === 1) { [['przyg', 6, 'Wizja lokalna: 8 budynków'], ['wydatki', 420, 'Dojazd na wizję lokalną']].forEach(k => { cost(c, { kind: k[0], v: k[1], what: k[2], who: 'pz', at: '2026-11-20' }); c.vals[k[0]] = k[1]; }); }
    });
    if (far > 1) Object.assign(c.vals, { krok: 'Umówić wizję lokalną w budynku C', krokdata: '2026-12-08', komentarze: [{ id: 'k1', who: 'kw', at: '2026-11-20T14:10', text: 'Klient woli rozmowy po 14:00.' }, { id: 'k2', who: 'aw', at: '2026-11-27T09:25', text: 'Sterowniki w C i F są z 2009 roku, proszę o zdjęcia tabliczek.' }] });
    // the task that waits came yesterday, or everything in the example would be late
    if (far < 8) { run(c).tokens.forEach(t => { t.since = '2026-12-02T15:10'; }); settle(c); }
    const call = { what: 'Telefon: kiedy zarząd wybierze ofertę', due: '2026-12-07', type: 'call', ref: null };
    D.patchDeal('sz-bms', far === 9 ? { probability: 60, since: O.TODAY, next: call } : far > 5 ? { probability: 60, since: '2026-11-26', next: call } : { probability: 30, since: '2026-11-13', next: null }); save(); return c;
  }
  // example answers for a task {c, n}: those of the story, otherwise something that fits the type of the field; what is already there stays
  function sample(x, v, who) {
    const p = def(x.c), s = Object.assign({}, V.reg, V.kla, V.of2, V[who] || V.ip, { wykonalne: 'wykonalne', sposob: 'partner', partner: 'Instal-Aut', powod: 'Nie zdążymy przed terminem klienta.', zespolmvp: ['ip', 'ms'] }), story = x.c.deal === 'sz-bms';
    for (let i = 0; i < 2; i++) x.n.form.forEach(q => { const f = B.field(p, q.f); if (!f || q.mode === 'read' || !B.active(q, v) || B.has(v[q.f])) return; v[q.f] = f.type === 'choice' ? s[q.f] && f.opts.indexOf(s[q.f]) >= 0 ? s[q.f] : f.opts[0] : f.type === 'date' ? '2027-01-29' : !story && f.group === 'zapytanie' && f.type !== 'amount' ? x.c.title : s[q.f] !== undefined ? clone(s[q.f]) : f.type === 'number' || f.type === 'amount' ? 10 : f.type === 'people' ? ['ms'] : f.type === 'unit' ? 'infra' : f.type === 'files' ? ['Załącznik.pdf'] : 'Przykład'; });
    return v;
  }
  // the same deal a few days later: the client accepted, the contract is signed, the handover stands at a given step
  const LACKS = [['terminy', 'Brakuje osoby, która wpuszcza na blok operacyjny w nocy.'], ['etapy', 'Uruchomienie 8 budynków do 28.05 to za mało czasu. Podzielmy ten etap na dwa.']];
  function demoHand(until) {
    demo('koniec', true); const o = D.offer('sb-v2'); answer(o, true, '', '2026-12-02T14:20'); D.patchDeal('sz-bms', { stage: 'wygrana', probability: 100, close: '2026-12-02', next: null }); const c = toHandover('sz-bms', '2026-12-02T15:00'); if (!c) return null; c.ho.pm = 'ak'; c.ho.note = 'Pani Sikora zna obiekt najlepiej, dzwoń najpierw do niej. Zależy im, żeby zacząć od budynków A i B.';
    if (until !== 'przygotowanie') { handSend(c, '2026-12-02T16:10'); if (until === 'zwrot') { c.ho.lacks = LACKS.map((l, i) => ({ id: 'b' + (i + 1), sec: l[0], text: l[1], who: 'ak', at: '2026-12-03T09:15' })); handAnswer(c, false, '2026-12-03T09:20'); } if (until === 'projekt') handAnswer(c, true, '2026-12-03T09:40'); } save(); return c;
  }
  // ends a case before its result, e.g. the client withdrew the inquiry; the deal is lost with this reason
  function stop(c, why) { [childOf(c), c].forEach(x => { if (!x) return; all().splice(all().indexOf(x), 1); x.end = { at: NOW, by: D.me, why }; x.run.log.push({ at: NOW, node: null, who: D.me, text: 'Zakończona', note: why }); x.log.push([NOW, D.me, 'Zakończona: ' + why]); closed().unshift(x); }); const d = deal(c); if (d) D.patchDeal(d.id, { stage: 'przegrana', lostAt: d.stage, lostWhy: why, probability: 0, next: null }); save(); }
  // the state of a deal with all its cases and offers; the returned function brings it back
  function snap(dealId) {
    const cs = JSON.stringify([all(), closed()]), d = dealId && D.deal(dealId), F = ['stage', 'value', 'probability', 'weighted', 'close', 'since', 'offers', 'next', 'lostAt', 'lostWhy'], was = d && clone(F.reduce((a, k) => { a[k] = d[k] === undefined ? null : d[k]; return a; }, {})), offers = d ? d.offers.map(id => clone(D.offer(id))) : [], projects = D.projects.map(p => p.id), acts = D.activities.map(a => a.id), proj = d && d.project || null, hands = Object.keys(D.handovers);
    return () => { Object.keys(D.handovers).filter(k => hands.indexOf(k) < 0).forEach(D.removeHandover); const x = JSON.parse(cs); B.M.cases = x[0]; B.M.closed = x[1]; if (d) { D.patchDeal(d.id, was); D.patchDeal(d.id, { project: proj }); offers.forEach(o => { const now = D.offer(o.id); Object.keys(now).forEach(k => { if (!(k in o)) delete now[k]; }); setOffer(now, o); }); } D.projects.filter(p => projects.indexOf(p.id) < 0).map(p => p.id).forEach(D.removeProject); D.activities.filter(a => acts.indexOf(a.id) < 0).map(a => a.id).forEach(D.removeActivity); save(); };
  }
  // who will most likely get a step that is still to come, read from the process with what the case knows now
  function ahead(c, id, vals) { const n = def(c).nodes[id], v = vals || c.vals; if (n.type === 'call') { const d = B.M.defs[n.proc]; if (!d || !d.live) return null; const s = B.nodes(d.live).filter(x => x.type === 'start')[0], e = s && B.outE(d.live, s.id)[0], t = e && d.live.nodes[e.to]; return t && t.type === 'task' ? Object.assign(B.resolve(d.live, t, { author: c.author, vals: v }), { n: t }) : null; } return Object.assign(B.resolve(def(c), n, { author: c.author, vals: v }), { n }); }
  // a deal added by hand starts its process at once; the person who adds it registers the inquiry
  function forDeal(d, vals, at) { const was = ofDeal(d.id); if (was) return was; const co = D.company(d.company), c = start(ref('kwalifikacja'), { title: d.title, deal: d.id, author: d.owner, vals: Object.assign({ firma: co ? co.name : '', temat: d.title.split(' - ').pop(), wartosc: d.value || '' }, vals), now: at }); if (!at) save(); return c; }
  // the other open deals of the story stand at different steps: [deal, kind, deadline, steps done, division, experts]
  const OTHERS = [['port-dcim', 'RFI', '2026-12-18', 4, 'infra', ['ip']], ['en-odnowienie', 'RFP', '2027-01-29', 2, 'biznes', ['ms']], ['logis-flota', 'WKR', '2027-01-15', 1], ['farm-gmp', 'RFP', '2027-01-22', 3, 'infra', ['ip']], ['koleje-dcim', 'RFP', '2026-12-21', 4, 'infra', ['ip']], ['huta-dcim', 'RFP', '2027-02-12', 0], ['mpt-zajezdnia', 'inne', '', 0], ['bank-soc', 'RFP', '', 0]];
  function others() {
    OTHERS.forEach(([id, rodzaj, termin, n, pion, ex], i) => {
      const d = D.deal(id); if (!d || ofDeal(id)) return; const was = clone({ stage: d.stage, probability: d.probability, since: d.since }), c = forDeal(d, { rodzaj, termin }, d.since + 'T09:10'); if (!c) return; const plan = [[d.owner, { opis: d.title.split(' - ').pop() + ': zakres do ustalenia z klientem', pliki: ['Zapytanie.pdf'] }], ['aw', { sciezka: 'Wiemy na czym i mamy to', pion, eksperci: ex }], [(ex || [])[0], { soft: 'Nasz system, konfiguracja pod klienta', praca: 30 + i * 4, mvp: 'nie', ryzyka: 'Termin zależy od dostępu do obiektu' }], ['', {}]];
      for (let k = 0; k < n; k++) { const x = now(c); complete(x.c, x.t, x.n.out[0].id, plan[k][0] || x.who, '', Object.assign({}, x.c.vals, plan[k][1]), `2026-1${k < 1 ? '1-27' : '2-0' + k}T1${k + 1}:2${i}`); }
      run(c).tokens.forEach(t => { t.since = n ? '2026-12-02T1' + (i % 5 + 1) + ':30' : '2026-12-03T08:40'; }); settle(c); D.patchDeal(id, was);
    }); save();
  }
  if (!B.M.seeded) { B.M.seeded = 1; demo('zgoda'); others(); }

  window.CASE = { DOCS, REQS, KINDS, V, all, closed, byId, main, childOf, ofDeal, ref, def, node, run, people, start, advance, complete, tasksOf, taskTokens, due, now, path, rights, went, as, owner, choose, assign, mayTake, canTake, remind, reopen, reopenNode, stop, snap, ahead, addCost, dropCost, ask, toClient, docsOf, demo, forDeal, offerOf, offerSt, openOf, consent, lastWord, draftWay, willAsk, askConsent, withdraw, send, answer, lose, stageBlock, save, url, isHand, handOf, handDefaults, handDocs, kept, handRecord, handStep, handMissing, toHandover, handSend, handAnswer, handRecall, handClose, demoHand, sample };
})();
