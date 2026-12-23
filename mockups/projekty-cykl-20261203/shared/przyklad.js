// ===== File: przyklad.js - the hospital example of index.html as one continuous case: ?krok=<step> opens the screen of a step =====
// The state is never prepared again: a step opens the same deal with everything that was typed before. Steps that were passed over are
// done with example answers, by the person the process names, and the next screen says which ones. ?od=nowa starts the example again.
// Prepared states for a single look are the scenes of the screens, not this page.
(function () {
  'use strict';
  const PJ = window.PJ, D = window.PJ_DATA, B = window.BPM, CS = window.CASE, RB = window.RB, DEAL = 'sz-bms', q = new URLSearchParams(location.search), step = q.get('krok') || 'zapytanie', did = [];
  const done = name => { if (did.indexOf(name) < 0) did.push(name); }, deal = () => D.deal(DEAL), offer = () => { const o = deal().offers; return o.length ? D.offer(o[o.length - 1]) : null; }, proj = () => deal().project;
  const first = () => { const o = offer(); return !!o && o.id === 'sb-v1' && o.state !== 'zastąpiona'; };
  const S01 = { zapytanie: 'rejestracja', klasyfikacja: 'klasyfikacja', dobor: 'dobor', oferta: 'oferta', zgoda: 'zgoda' };

  // ----- The qualification -----
  function reached(node) {
    const c = CS.ofDeal(DEAL); if (c.end || deal().stage === 'wygrana') return true; const t = CS.run(c).tokens[0]; if (node === 'zgoda') return t.node === 'zgoda' && !first();
    return t.node === node || CS.run(c).log.some(l => l.node === node);
  }
  // one task of the case, with what the person had already typed in it
  function pass() {
    const c = CS.ofDeal(DEAL), x = CS.now(c); if (!x || !x.who) return false; if (x.w.chooser) { CS.choose(x.c, x.t, x.w.left[0]); return true; }
    const asks = x.n.form.some(f => f.f === 'kwota' && f.mode !== 'read'), v = B.clone(x.c.vals), kept = ((x.c.drafts || {})[x.t.id + '|' + x.who] || {}).v || {}, all = x.n.who.many === 'all';
    x.n.form.forEach(f => { if (f.mode !== 'read' && (all || (B.field(CS.def(x.c), f.f) || {}).add)) delete v[f.f]; }); Object.assign(v, kept);
    // nobody wrote the offer: the story has two versions, the first one comes back from the sales director
    if (asks && !B.has(kept.kwota)) { const o = offer(), k = !o ? 1 : first() && o.state === 'robocza' ? 2 : 0; if (k) { D.patchDeal(DEAL, { offers: ['sb-v1', 'sb-v2'].slice(0, k) }); if (k === 2) D.putOffer(Object.assign(D.offer('sb-v1'), { state: 'zastąpiona' })); D.putOffer(Object.assign(D.offer('sb-v' + k), { state: 'robocza', approval: null })); Object.assign(v, CS.V['of' + k]); } else if (o && o.state === 'robocza') { v.kwota = o.revenue; v.koszt = o.cost; } }
    const back = x.n.id === 'decyzja' && first() && !asks, out = back ? x.n.out.filter(o => o.tone !== 'ok')[0] : x.n.out.filter(o => o.tone === 'ok')[0] || x.n.out[0]; CS.sample(x, v, x.who); done(x.n.name);
    return CS.complete(x.c, x.t, out.id, x.who, back ? 'Klient prosił o więcej dni szkoleń. Dodaj je i popraw wycenę integracji.' : out.note ? 'Zgodnie z przykładem.' : '', v) !== undefined;
  }
  function toNode(node) { for (let g = 0; g < 40 && !reached(node); g++) if (!pass()) break; }
  const sent = () => { for (let g = 0; g < 40 && !CS.ofDeal(DEAL).end; g++) if (!pass()) break; };

  // ----- From the answer of the client to the project -----
  function hand() {
    sent(); if (deal().stage !== 'wygrana') { const o = offer(); if (o && o.state === 'wysłana') { CS.answer(o, true, ''); done('Klient przyjął ofertę'); } D.patchDeal(DEAL, { stage: 'wygrana', probability: 100, close: D.NOW.slice(0, 10), next: null }); done('Umowa podpisana'); }
    return CS.handOf(DEAL) || CS.toHandover(DEAL);
  }
  function given() {
    const c = hand(); if (!c || CS.handStep(c) !== 'prep') return c; const h = c.ho; if (!h.pm) h.pm = 'ak'; h.lacks.forEach(l => { if (!l.answer) l.answer = 'Uzupełnione w przekazaniu.'; }); c.vals.pm = [h.pm]; CS.handSend(c); done('Przekazanie do projektu'); return c;
  }
  function made() { const c = given(); if (c && CS.handStep(c) === 'accept') { CS.handAnswer(c, true); done('Przyjęcie projektu'); } return proj(); }
  function planned() {
    const id = made(); if (!id || D.plan(id)) return id; const x = PJ.handPlan(id), w = D.planDraft(id); if (!x) return id; if (w && w.T) { x.T = w.T; x.ST = w.ST; x.R.list = w.L; x.R.questions = w.Q; }
    x.R.list.forEach(r => { if (r[7] === 'do decyzji') r[7] = 'przyjęte'; }); D.putPlanDraft(id, null); PJ.storePlan(id, x, D.project(id).pm); done('Plan projektu'); return id;
  }

  // ----- Stages and invoices -----
  const slots = id => RB.plan().filter(p => p.project === id && !p.contract), bills = id => RB.M.sales.filter(s => s.project === id && s.slot);
  function taken(id) { const l = slots(id), r = l.filter(p => p.ready)[0]; if (r || bills(id).length || !l.length) return r; RB.accept(l[0].slot, true, D.project(id).pm); done('Klient odebrał etap'); return slots(id).filter(p => p.ready)[0]; }

  // ----- Where each step leads -----
  const holder = c => { const x = c && !c.end && CS.now(c); return x && x.who; }, pm = id => D.project(id).pm;
  function s01(node) {
    toNode(node); const c = CS.ofDeal(DEAL), x = CS.now(c), at = x && CS.run(c).tokens[0].node === node, l = at ? x.w.left.filter(Boolean) : []; return `s01-kwalifikacja.html?sprawa=${c.id}&jako=${at && node === 'dobor' && l.indexOf('ms') >= 0 ? 'ms' : at && holder(c) || c.author}`;
  }
  const GO = {
    klient: () => { sent(); const o = offer(); return `p31-oferty.html?oferta=${o.id}&jako=${deal().owner}`; },
    przekazanie: () => { const c = hand(); return `s02-przekazanie.html?sprawa=${c.id}&jako=${c.author}`; },
    przyjecie: () => { const c = given(); return `s02-przekazanie.html?sprawa=${c.id}&jako=${c.ho.pm}`; },
    wymagania: () => { const id = made(); return `p39-wymagania.html?projekt=${id}&jako=${pm(id)}`; },
    zadania: () => { const id = planned(); return `p05-zadania.html?projekt=${id}&jako=${pm(id)}`; },
    etap: () => { const id = planned(), l = slots(id), p = l.filter(x => x.ready)[0] || l[0], b = bills(id)[0]; return `r01-rozliczenia.html?${p ? 'plan=' + p.slot : b ? 'faktura=' + b.id : 'widok=dzis'}&jako=${pm(id)}`; },
    faktura: () => { const id = planned(), p = taken(id), b = bills(id)[0]; return `r01-rozliczenia.html?${p ? 'plan=' + p.slot : 'faktura=' + b.id}&jako=zk`; },
    finanse: () => { const id = planned(); taken(id); return `p33-finanse.html?projekt=${id}&jako=${pm(id)}`; }
  };
  const lost = () => { const c = CS.ofDeal(DEAL); return !c || deal().stage === 'przegrana' || (c.end && !offer()); };
  if (!B.M.story || q.get('od') === 'nowa') { CS.demo('rejestracja'); B.M.story = 1; B.save(); } else if (lost()) { CS.demo('rejestracja'); B.save(); PJ.note('Szansa była już zamknięta, więc przykład zaczyna się od nowa.'); }
  const to = S01[step] ? s01(S01[step]) : (GO[step] || GO.klient)(); CS.save(); RB.save();
  if (did.length) PJ.note('Zrobione za Ciebie: ' + did.slice(0, 4).join(', ') + (did.length > 4 ? ` i ${did.length - 4} ${PJ.plural(did.length - 4, 'inny krok', 'inne kroki', 'innych kroków')}` : '') + '.');
  location.replace(to);
})();
