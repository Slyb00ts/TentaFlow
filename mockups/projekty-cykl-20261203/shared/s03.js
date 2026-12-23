// ===== File: s03.js - S03 Głos: leads by voice: a whole lead, one field, a next step, a comment, a contact, a search =====
// One bar with the microphone is on every screen. A next step and a comment are stored at once and can be undone;
// a lead, a company and a person wait for one tap. What was not clear is asked about, never guessed.
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, H = window.HEAR, C = window.O1C, O = window.ORG, F = D.fmt, esc = PJ.esc, icon = PJ.icon, pl = PJ.plural, sc = PJ.scene();
  const $ = (s, r) => (r || document).querySelector(s), body = $('.pj-body'), bar = $('.pj-toolbar'), frame = $('.pj-work'), ME = 'kw';
  PJ.setMe(ME); PJ.ctx(null);
  const btn = (a, ic, t, v, cls) => `<button class="btn ${cls || ''}" type="button" data-a="${a}"${v === undefined ? '' : ` data-v="${esc(v)}"`}>${ic ? icon(ic) : ''}${t}</button>`;
  const zl = n => F.int(n) + ' zł', day = d => O.fmt(d), clone = x => JSON.parse(JSON.stringify(x));

  let S = {
    companies: [{ id: 'ml', name: 'Meritum Logistics', city: 'Gdańsk' }, { id: 'mm', name: 'Meritum Medical', city: 'Warszawa' }, { id: 'sw', name: 'Szpital Wojewódzki im. Kopernika', city: 'Toruń' }, { id: 'pl', name: 'Port Lotniczy Gdańsk', city: 'Gdańsk' }, { id: 'hs', name: 'Huta Szkła Podkarpacie', city: 'Krosno' }],
    people: [{ id: 'al', name: 'Anna Lis', company: 'ml', role: 'Kierownik IT', phone: '502 114 870', mail: 'a.lis@meritum.example' }, { id: 'mz', name: 'Marek Zieliński', company: 'sw', role: 'Dyrektor techniczny', phone: '601 220 145', mail: 'm.zielinski@szpital.example' }, { id: 'ek', name: 'Ewa Kruk', company: 'pl', role: 'Zakupy', phone: '58 348 11 20', mail: 'e.kruk@port.example' }],
    leads: [
      { id: 'port', topic: 'Rozbudowa sieci Wi-Fi', company: 'pl', kind: 'RFP', value: 180000, due: '2026-12-18', person: 'ek', next: 'Zebrać plany pięter', nextAt: '2026-12-07', step: 0, comments: [{ id: 'c1', who: 'kw', at: '2026-12-02T14:20', text: 'Prace tylko w nocy.' }] },
      { id: 'bms', topic: 'Moduł BMS 2027', company: 'sw', kind: 'RFP', value: 640000, due: '2027-01-22', person: 'mz', next: '', nextAt: '', step: 4, comments: [] },
      { id: 'huta', topic: 'Kamery w halach', company: 'hs', kind: 'Mail', value: null, due: '', person: '', next: 'Zadzwonić do kierownika hali', nextAt: '2026-12-04', step: 0, comments: [] }
    ]
  };
  const STEPS = [['Klasyfikacja', 'dh'], ['Rozwiązanie i pracochłonność', 'lb'], ['Decyzja techniczna', 'rb'], ['Przygotowanie oferty', 'kw'], ['Zgoda na ofertę', 'mk'], ['Odpowiedź klienta', 'kw']];
  // the process lets the author change the estimated value only until the solution is chosen
  const mayValue = l => l.step === 0;
  const lead = id => S.leads.find(x => x.id === id), comp = id => S.companies.find(x => x.id === id), pers = id => S.people.find(x => x.id === id), compName = id => (comp(id) || { name: '' }).name;

  const V = { view: 'list', id: null, q: '', draft: null, win: null, focus: null };
  const M = { on: false, state: 'idle', text: '', heard: '', cards: [], field: null, typing: false, denied: false, sec: 0 };
  const past = [];
  const keep = () => past.push({ S: clone(S), V: { view: V.view, id: V.id } });
  function undo() { const p = past.pop(); if (!p) return false; S = p.S; Object.assign(V, p.V); M.cards = []; draw(); return true; }
  const toastUndo = t => { const n = past.length; PJ.toast(t, { undo: () => { if (past.length >= n) { past.length = n; undo(); } } }); };

  // ===== Screens =====
  function list() {
    const l = S.leads.filter(x => !V.q || H.match(V.q, x.topic + ' ' + compName(x.company))), open = l.length;
    bar.innerHTML = `<label class="search-box pj-search s3-search">${icon('search')}<input type="text" name="find" value="${esc(V.q)}" placeholder="Szukaj" aria-label="Szukaj leada" autocomplete="off"></label>${V.q ? btn('clear', 'x', 'Wyczyść', undefined, 'btn-ghost btn-sm') : ''}<span class="pj-spacer"></span>${btn('new', 'plus', 'Nowy lead', undefined, 'btn-primary')}`;
    body.innerHTML = `<div class="s1-wrap"><section class="o1-card2 s1-list"><div class="pj-sec-title">${icon('activity')}W toku<span class="n">${open}</span></div>${l.map(x => `<div class="s1-row s3-row" role="button" tabindex="0" data-a="open" data-v="${x.id}"><span class="o1-who"><b>${esc(x.topic)}</b><small>${esc([compName(x.company), x.value ? zl(x.value) : ''].filter(Boolean).join(', '))}</small></span><span class="s1-step">${esc(STEPS[x.step][0])}</span><span class="s1-who">${C.av(STEPS[x.step][1], 'sm')}<span>${esc(O.pname(STEPS[x.step][1]))}</span></span><span class="s1-due">${x.due ? 'do ' + day(x.due) : ''}</span></div>`).join('') || `<div class="s1-none">${icon('search')}Nie ma takiego leada</div>`}</section></div>`;
  }
  const back = (to, name) => btn('back', 'chevron-l', name, to, 'btn-ghost btn-sm');
  function one(x) {
    const p = pers(x.person);
    bar.innerHTML = `${back('list', 'Leady')}<span class="pj-spacer"></span>`;
    body.innerHTML = `<div class="s1-wrap"><header class="s1-head"><div><h1>${esc(x.topic)}</h1><p>${esc([compName(x.company), x.kind].filter(Boolean).join(', '))}</p></div>${x.due ? `<div class="s1-dead"><small>Termin klienta</small><b>${day(x.due)}</b></div>` : ''}</header>
      <ol class="s1-path" aria-label="Przebieg">${STEPS.map(([n, who], i) => { const st = i < x.step ? 'done' : i === x.step ? 'now' : 'next'; return `<li class="is-${st}"><span class="s1-pt">${icon(st === 'done' ? 'check' : st === 'now' ? 'play' : 'circle')}</span><b>${n}</b><small>${C.av(who, 'xs')}<span>${esc(window.CSUI.first(who))}</span></small></li>`; }).join('')}</ol>
      <div class="s1-data"><section class="o1-card2 s1-sec s1-live"><div class="pj-sec-title">${icon('activity')}Bieżąca praca<span class="pj-spacer"></span><button class="pj-link" type="button" data-a="editnext">Zmień</button></div><div class="s1-next${x.freshNext ? ' s3-fresh' : ''}">${icon('arrow-r')}<span class="o1-who"><b>${esc(x.next || 'Brak następnego kroku')}</b><small>${x.nextAt ? day(x.nextAt) : ''}</small></span></div>${x.comments.map(m => `<div class="s1-com${m.fresh ? ' s3-fresh' : ''}">${C.av(m.who, 'sm')}<span class="o1-who"><b>${esc(O.pname(m.who))} <small>${F.dt(m.at)}</small></b><span>${esc(m.text)}</span></span><button class="pj-icon-btn is-sm" type="button" data-a="comdel" data-v="${m.id}" aria-label="Usuń komentarz" data-tip="Usuń">${icon('trash')}</button></div>`).join('')}<form class="s1-addcom"><input class="input" name="com" placeholder="Dodaj komentarz" aria-label="Komentarz" autocomplete="off"><button class="pj-icon-btn" type="submit" aria-label="Dodaj komentarz">${icon('send')}</button></form></section>
      <section class="o1-card2 s1-sec"><div class="pj-sec-title">${icon('inbox')}Zapytanie</div><dl class="pj-props"><dt>Firma</dt><dd>${esc(compName(x.company))}</dd>${x.kind ? `<dt>Rodzaj</dt><dd>${esc(x.kind)}</dd>` : ''}<dt>Wartość szacowana</dt><dd class="${x.freshValue ? 's3-fresh' : ''}">${x.value ? zl(x.value) : '-'}</dd></dl></section>
      <section class="o1-card2 s1-sec"><div class="pj-sec-title">${icon('contact')}Osoba u klienta</div>${p ? `<button class="s3-person" type="button" data-a="contact" data-v="${p.id}"><span class="o1-who"><b>${esc(p.name)}</b><small>${esc([p.role, p.phone].filter(Boolean).join(', '))}</small></span>${icon('chevron-r')}</button>` : '<div class="s1-none">Nie wskazano</div>'}</section></div></div>`;
  }
  function contact(p) {
    const l = S.leads.filter(x => x.person === p.id);
    bar.innerHTML = `${back(V.from ? 'lead' : 'list', V.from ? 'Lead' : 'Leady')}<span class="pj-spacer"></span>`;
    body.innerHTML = `<div class="s1-wrap"><header class="s1-head"><div><h1>${esc(p.name)}</h1><p>${esc([p.role, compName(p.company)].filter(Boolean).join(', '))}</p></div></header><div class="s1-data"><section class="o1-card2 s1-sec"><div class="pj-sec-title">${icon('contact')}Dane</div><dl class="pj-props"><dt>Telefon</dt><dd class="${p.freshPhone ? 's3-fresh' : ''}">${esc(p.phone || '-')}</dd><dt>E-mail</dt><dd>${esc(p.mail || '-')}</dd><dt>Firma</dt><dd>${esc(compName(p.company))}</dd></dl></section><section class="o1-card2 s1-sec"><div class="pj-sec-title">${icon('trending-up')}Leady<span class="n">${l.length}</span></div>${l.map(x => `<button class="s3-person" type="button" data-a="open" data-v="${x.id}"><span class="o1-who"><b>${esc(x.topic)}</b><small>${esc(STEPS[x.step][0])}</small></span>${icon('chevron-r')}</button>`).join('') || '<div class="s1-none">Brak</div>'}</section></div></div>`;
  }

  // ===== The new lead =====
  const FIELDS = [['company', 'Firma'], ['topic', 'Temat'], ['kind', 'Rodzaj zapytania'], ['due', 'Termin klienta'], ['value', 'Wartość szacowana'], ['person', 'Osoba u klienta'], ['next', 'Następny krok'], ['comment', 'Komentarz']];
  const newDraft = () => ({ company: null, topic: '', kind: '', due: '', value: '', person: null, next: '', nextAt: '', comment: '', by: {}, err: '' });
  const nameOf = v => !v ? '' : v.id ? (comp(v.id) || pers(v.id)).name : v.name;
  // a company or a person: a known one, a new one, or a question about which one
  function pickField(k, d) {
    const v = d[k];
    if (v && v.ask) return `<div class="s3-ask"><b>${v.ask.length ? (v.ask.length > 1 ? 'Które „' + esc(v.name) + '”?' : 'Czy to ta osoba?') : 'Nie ma w Kontaktach: ' + esc(v.name)}</b><div>${v.ask.map(id => { const c = comp(id) || pers(id); return `<button class="btn btn-sm" type="button" data-a="pick" data-v="${k}:${id}">${esc(c.name)}<small>${esc(c.city || compName(c.company))}</small></button>`; }).join('')}<button class="btn btn-sm" type="button" data-a="pick" data-v="${k}:+">${icon('plus')}Dodaj ${k === 'company' ? 'nową firmę' : 'nową osobę'}</button>${v.ask.length ? '' : `<button class="btn btn-sm btn-ghost" type="button" data-a="pick" data-v="${k}:-">Wybiorę z listy</button>`}</div></div>`;
    const all = k === 'company' ? S.companies : S.people.filter(p => !d.company || !d.company.id || p.company === d.company.id || (v && p.id === v.id));
    return `<select class="select" name="${k}" aria-label="${k === 'company' ? 'Firma' : 'Osoba u klienta'}"><option value="">wybierz</option>${all.map(c => `<option value="${c.id}"${v && v.id === c.id ? ' selected' : ''}>${esc(c.name)}</option>`).join('')}${v && !v.id ? `<option value="+" selected>${esc(v.name)}</option>` : ''}</select>${v && !v.id ? '<span class="s3-new">nowy kontakt</span>' : ''}`;
  }
  const micOf = (k, label) => `<button class="pj-icon-btn is-sm s3-mic${M.field === k ? ' is-on' : ''}" type="button" data-a="fieldmic" data-v="${k}" aria-label="Dyktuj: ${label}" data-tip="Dyktuj tylko to pole">${icon('mic')}</button>`;
  function draftHtml() {
    const d = V.draft, inp = { company: () => pickField('company', d), person: () => pickField('person', d),
      topic: () => `<span class="s3-in"><input class="input" name="topic" value="${esc(d.topic)}" aria-label="Temat" autocomplete="off">${micOf('topic', 'temat')}</span>`,
      kind: () => `<select class="select" name="kind" aria-label="Rodzaj zapytania"><option value="">wybierz</option>${['RFP', 'RFI', 'Mail', 'Telefon'].map(k => `<option${d.kind === k ? ' selected' : ''}>${k}</option>`).join('')}</select>`,
      due: () => `<input class="input s3-short" type="date" name="due" value="${d.due}" aria-label="Termin klienta">`,
      value: () => d.ask ? `<div class="s3-ask"><b>Jaka kwota?</b><div>${d.ask.map(n => `<button class="btn btn-sm" type="button" data-a="amount" data-v="${n}">${zl(n)}</button>`).join('')}<button class="btn btn-sm btn-ghost" type="button" data-a="amount" data-v="">Wpiszę później</button></div></div>` : `<span class="s3-in s3-short"><input class="input" name="value" inputmode="numeric" value="${d.value === '' ? '' : F.int(d.value)}" aria-label="Wartość szacowana"><i>zł</i></span>`,
      next: () => `<span class="s3-two"><span class="s3-in"><input class="input" name="next" value="${esc(d.next)}" aria-label="Następny krok" autocomplete="off">${micOf('next', 'następny krok')}</span><input class="input" type="date" name="nextAt" value="${d.nextAt}" aria-label="Kiedy"></span>`,
      comment: () => `<span class="s3-in"><textarea class="textarea" name="comment" rows="2" aria-label="Komentarz">${esc(d.comment)}</textarea>${micOf('comment', 'komentarz')}</span>` };
    return `<div class="s3-form">${FIELDS.map(([k, n]) => `<div class="s3-f${d.by[k] ? ' is-by' : ''}" data-f="${k}"><label>${n}${d.by[k] ? `<span class="s3-by" data-tip="Z głosu: „${esc(d.by[k])}”" tabindex="0">${icon('mic')}<span class="s3-sr">wpisane głosem</span></span>` : ''}</label><div>${inp[k]()}</div></div>`).join('')}</div>${d.err ? `<div class="o1-err" role="alert">${icon('alert')}<span>${esc(d.err)}</span></div>` : ''}`;
  }
  function openDraft() {
    if (V.win) return; V.draft = V.draft || newDraft();
    V.win = PJ.window({ title: 'Nowy lead', icon: 'trending-up', body: '<div data-draft></div>', foot: `<span class="pj-spacer"></span>${btn('dropdraft', '', 'Anuluj')}${btn('savelead', 'plus', 'Utwórz', undefined, 'btn-primary')}` });
    const w = V.win.el, foot = $('.window-foot', w); w.classList.add('s3-win'); foot.before(dock);
    w.addEventListener('click', e => { if (e.target.closest('.window-close')) { e.stopPropagation(); closeDraft(); } }, true);
    w.addEventListener('input', e => readDraft(e.target)); w.addEventListener('change', e => readDraft(e.target, true));
    drawDraft();
  }
  function closeDraft() { stop(); if (V.win) { frame.append(dock); V.win.close(); } V.win = null; V.draft = null; drawDock(); }
  function drawDraft(fresh) {
    const h = V.win && $('[data-draft]', V.win.el); if (!h) return; const a = document.activeElement, n = a && h.contains(a) && a.name;
    h.innerHTML = draftHtml(); (fresh || []).forEach(k => { const f = $(`[data-f="${k}"]`, h); if (f) { f.classList.add('s3-fresh'); f.scrollIntoView({ block: 'nearest' }); } });
    if (n && h.querySelector(`[name="${n}"]`)) h.querySelector(`[name="${n}"]`).focus({ preventScroll: true });
    const ok = $('[data-a="savelead"]', V.win.el), d = V.draft, nw = [d.company && !d.company.id && !d.company.ask && 'firmę', d.person && !d.person.id && !d.person.ask && 'osobę'].filter(Boolean); ok.innerHTML = icon('plus') + (nw.length ? `Utwórz lead i ${nw.join(' i ')}` : 'Utwórz');
  }
  function readDraft(t, done) {
    const d = V.draft, k = t.name; if (!d || !k) return; const v = t.value;
    if (k === 'company' || k === 'person') { if (v !== '+') { d[k] = v ? { id: v } : null; if (k === 'company') { const p = d.person && d.person.id && pers(d.person.id); if (p && v && p.company !== v) d.person = null; } } } else if (k === 'value') d.value = v.replace(/\D/g, '') === '' ? '' : +v.replace(/\D/g, ''); else d[k] = v;
    delete d.by[k === 'nextAt' ? 'next' : k]; d.err = ''; if (done) drawDraft(); else { const f = t.closest('.s3-f'), b = f && $('.s3-by', f); if (b) { b.remove(); f.classList.remove('is-by'); } }
  }
  function saveLead() {
    const d = V.draft, miss = [!d.company && 'Firma', !d.topic.trim() && 'Temat'].filter(Boolean), ask = [d.company && d.company.ask && 'która to firma', d.person && d.person.ask && 'która to osoba', d.ask && 'jaka kwota'].filter(Boolean);
    if (miss.length || ask.length) { d.err = [miss.length && 'Uzupełnij: ' + miss.join(', ') + '.', ask.length && 'Wybierz: ' + ask.join(', ') + '.'].filter(Boolean).join(' '); drawDraft(); const e = $('.o1-err', V.win.el); if (e) e.scrollIntoView({ block: 'nearest' }); return; }
    keep(); let c = d.company.id, p = d.person && d.person.id, extra = [];
    if (!c) { c = 'c' + Date.now(); S.companies.push({ id: c, name: d.company.name, city: '' }); extra.push(d.company.name); } if (d.person && !p) { p = 'p' + Date.now(); S.people.push({ id: p, name: d.person.name, company: c, role: '', phone: '', mail: '' }); extra.push(d.person.name); }
    const id = 'l' + Date.now(); S.leads.unshift({ id, topic: d.topic.trim(), company: c, kind: d.kind, value: d.value || null, due: d.due, person: p || '', next: d.next.trim(), nextAt: d.nextAt, step: 0, comments: d.comment.trim() ? [{ id: 'k' + Date.now(), who: ME, at: D.NOW, text: d.comment.trim() }] : [] });
    closeDraft(); V.view = 'lead'; V.id = id; draw(); toastUndo(`Dodano lead${extra.length ? ' i w Kontaktach: ' + extra.join(', ') : ''}`);
  }

  // ===== What was heard =====
  function look(kind, text, within) { const l = (kind === 'company' ? S.companies : S.people.filter(p => !within || p.company === within)).filter(x => H.match(text, x.name)); return l.length === 1 ? { id: l[0].id } : { name: H.cap(text), ask: l.map(x => x.id) }; }
  // "Anną Lis" said in the middle of a sentence: the name in the form a new contact should have cannot be guessed, so it is kept as said
  function toDraft(list, said) {
    const d = V.draft, got = [];
    list.forEach(({ k, text }) => {
      if (['save', 'undo', 'stop', 'find', 'new', 'phone', 'mail'].indexOf(k) >= 0) return; const t = H.trim(text); if (!t) return; got.push(k);
      if (k === 'company') { d.company = look('company', t); const p = d.person; if (p && p.id && d.company.id && pers(p.id).company !== d.company.id) d.person = null; }
      else if (k === 'person') { const near = t.replace(/^(z )?(panem|panią|pani|pan)\s+/i, ''); d.person = look('person', near, d.company && d.company.id); if (d.person.ask && !d.person.ask.length) { const w = look('person', near); d.person = { name: H.cap(near), ask: w.id ? [w.id] : w.ask }; } const p = d.person.id && pers(d.person.id); if (p && d.company && d.company.ask && d.company.ask.indexOf(p.company) >= 0) { d.company = { id: p.company }; got.push('company'); } }
      else if (k === 'value') { const a = H.amounts(t); if (a.length > 1) { d.ask = a; d.value = ''; } else if (a.length) { d.value = a[0]; d.ask = null; } else got.pop(); }
      else if (k === 'due') { const x = H.date(t); if (x) d.due = x.iso; else got.pop(); }
      else if (k === 'next') { const x = H.date(t); d.next = H.cap(H.trim(x ? t.slice(0, x.from) + t.slice(x.to) : t)); d.nextAt = x ? x.iso : d.nextAt; }
      else d[k] = H.cap(t);
      if (got.indexOf(k) >= 0) d.by[k] = k === 'comment' ? t : said;
    });
    if (/\brfp\b|zapytanie ofertowe/i.test(said)) { d.kind = 'RFP'; d.by.kind = said; got.push('kind'); }
    d.err = ''; return got;
  }
  const missed = said => { M.cards = [{ k: 'missed', said }]; };
  // one finished sentence
  function understand(said) {
    M.heard = said; const { head, list } = H.clauses(said), has = k => list.find(x => x.k === k);
    if (M.field && V.draft) { const k = M.field, d = V.draft, t = H.trim(said); if (k === 'next') { const x = H.date(t); d.next = H.cap(H.trim(x ? t.slice(0, x.from) + t.slice(x.to) : t)); if (x) d.nextAt = x.iso; } else d[k] = k === 'comment' && d.comment ? d.comment + ' ' + H.cap(t) + '.' : H.cap(t); d.by[k] = said; stop(); drawDraft([k]); return; }
    M.cards = [];
    if (has('stop')) { stop(); return; }
    if (has('undo')) { if (!undo()) PJ.toast('Nie ma czego cofnąć', { tone: 'info' }); else PJ.toast('Cofnięto', { icon: 'restore', tone: 'info' }); return; }
    if (has('find')) { search(has('find').text); return; }
    if (V.draft) { const got = toDraft(list, said); if (has('save')) { saveLead(); return; } if (!got.length) missed(said); drawDraft(got); return; }
    if (has('new') || (V.view === 'list' && (has('company') || has('topic')))) { openDraft(); drawDraft(toDraft(list, said)); return; }
    if (has('phone') || has('mail')) { const k = has('phone') ? 'phone' : 'mail', who = V.view === 'contact' ? pers(V.id) : S.people.find(p => H.match(H.trim(head.replace(/\b(ma|zmienił\w*)\b.*/i, '')), p.name)), value = H.trim(has(k).text.replace(/^(to|na)\s+/i, '')); if (who && value) { M.cards = [{ k: 'contact', id: who.id, field: k, value }]; return; } missed(said); return; }
    if (V.view === 'lead') { inLead(list, said); return; }
    missed(said);
  }
  function inLead(list, said) {
    const x = lead(V.id), did = [], before = clone(S); S.leads.forEach(l => { l.freshNext = l.freshValue = false; l.comments.forEach(c => { c.fresh = false; }); });
    list.forEach(({ k, text }) => { const t = H.trim(text); if (!t) return;
      if (k === 'next') { const w = H.date(t); x.next = H.cap(H.trim(w ? t.slice(0, w.from) + t.slice(w.to) : t)); x.nextAt = w ? w.iso : ''; x.freshNext = true; did.push('następny krok'); }
      if (k === 'comment') { x.comments.unshift({ id: 'k' + Date.now(), who: ME, at: D.NOW, text: H.cap(t) + '.', fresh: true }); did.push('komentarz'); }
      if (k === 'value') { const a = H.amounts(t); if (a.length) M.cards = mayValue(x) ? [{ k: 'value', opts: a }] : [{ k: 'locked', said }]; }
    });
    if (did.length) { past.push({ S: before, V: { view: V.view, id: V.id } }); draw(); toastUndo(`Zapisano: ${did.join(', ')}`); } else if (!M.cards.length) missed(said);
  }
  function search(text) {
    const q = H.trim(text), p = S.people.filter(x => H.match(q, x.name)), l = S.leads.filter(x => H.match(q, x.topic + ' ' + compName(x.company)));
    if (/^leady?\b/i.test(q) && V.view === 'list' && !V.draft) { V.q = q.replace(/^leady?\s*/i, ''); draw(); return; }
    M.cards = [{ k: 'found', q, people: p.map(x => x.id), leads: l.map(x => x.id) }];
  }

  // ===== The bar with the microphone =====
  const dock = document.createElement('div'); dock.className = 's3-dock'; frame.append(dock);
  new ResizeObserver(() => document.documentElement.style.setProperty('--dock', dock.offsetHeight + 'px')).observe(dock);
  const SAY = {
    list: ['Nowy lead, firma Meritum, temat monitoring magazynów, wartość około czterysta tysięcy, termin do 22 stycznia. Rozmawiałem z Anną Lis. Następny krok: wizja lokalna we wtorek. Komentarz: klient woli rozmowy po czternastej.', 'Nowy lead, firma Zielony Dach, temat sterowanie fotowoltaiką, wartość sto dwadzieścia czy sto dwadzieścia pięć tysięcy.', 'Nowy lead, firma Meritum, temat nowe skanery.', 'Znajdź Annę Lis.', 'Pokaż leady Port.'],
    draft: ['Termin do końca stycznia. Następny krok: przesłać ankietę jutro.', 'Rozmawiałem z Anną Lis.', 'Zapisz.'],
    lead: ['Następny krok: wysłać zakres w piątek. Komentarz: klient prosi o dwa warianty.', 'Zmień wartość na czterysta pięćdziesiąt tysięcy.', 'Anna Lis ma nowy telefon 501 222 333.', 'Cofnij.'],
    contact: ['Nowy telefon 501 222 333.', 'Znajdź Meritum.'], field: ['Monitoring magazynów w dwóch halach']
  };
  const samples = () => M.field ? SAY.field : V.draft ? SAY.draft : V.view === 'lead' ? SAY.lead : V.view === 'contact' ? SAY.contact : SAY.list;
  function cardHtml(c) {
    const x = V.view === 'lead' && lead(V.id), box = (ic, t, h, acts) => `<div class="s3-card">${icon(ic)}<div><b>${t}</b>${h ? `<p>${h}</p>` : ''}${acts ? `<div class="s3-acts">${acts}</div>` : ''}</div><button class="pj-icon-btn is-sm" type="button" data-a="dropcard" aria-label="Zamknij">${icon('x')}</button></div>`;
    if (c.k === 'missed') return box('info', 'Nie wiem, gdzie to zapisać', `„${esc(c.said)}”`, `${x || V.draft ? btn('ascomment', 'message', 'Dodaj jako komentarz', undefined, 'btn-sm') : ''}${btn('again', 'mic', 'Powiem inaczej', undefined, 'btn-sm')}`);
    if (c.k === 'value') return box('wallet', c.opts.length > 1 ? 'Jaka wartość?' : `Wartość: ${zl(c.opts[0])}`, x && x.value ? `Teraz ${zl(x.value)}` : '', c.opts.map(n => btn('setvalue', c.opts.length > 1 ? '' : 'check', c.opts.length > 1 ? zl(n) : 'Zapisz', n, 'btn-sm' + (c.opts.length > 1 ? '' : ' btn-primary'))).join(''));
    if (c.k === 'locked') return box('lock', 'Wartości nie można już zmienić', `W kroku „${STEPS[x.step][0]}” to pole jest zamknięte.`, btn('ascomment', 'message', 'Dodaj jako komentarz', undefined, 'btn-sm'));
    if (c.k === 'contact') { const p = pers(c.id); return box('contact', esc(p.name), `${c.field === 'phone' ? 'Telefon' : 'E-mail'}: <strong>${esc(c.value)}</strong>${p[c.field] ? `<br>Teraz ${esc(p[c.field])}` : ''}`, btn('savecontact', 'check', 'Zapisz', undefined, 'btn-sm btn-primary')); }
    const n = c.people.length + c.leads.length; return box('search', n ? `Znaleziono: ${n}` : `Nie ma: ${esc(c.q)}`, '', c.people.map(id => `<button class="s3-person" type="button" data-a="contact" data-v="${id}">${icon('contact')}<span class="o1-who"><b>${esc(pers(id).name)}</b><small>${esc(compName(pers(id).company))}</small></span></button>`).concat(c.leads.map(id => `<button class="s3-person" type="button" data-a="open" data-v="${id}">${icon('trending-up')}<span class="o1-who"><b>${esc(lead(id).topic)}</b><small>${esc(compName(lead(id).company))}</small></span></button>`)).join(''));
  }
  const STATE = { listen: 'Słucham', think: 'Rozumiem', pause: 'Pauza' }, fieldName = () => (FIELDS.find(f => f[0] === M.field) || [])[1];
  function drawDock() {
    dock.classList.toggle('is-on', M.on); dock.classList.toggle('is-in', !!V.win); dock.dataset.state = M.state;
    const cards = M.cards.length ? `<div class="s3-cards">${M.cards.map(cardHtml).join('')}</div>` : '';
    if (!M.on) { dock.innerHTML = cards + `<button class="btn btn-primary s3-talk" type="button" data-a="talk" aria-label="Mów">${icon('mic')}<span>Mów</span><kbd>⌘ ⇧ M</kbd></button>`; return; }
    if (M.denied) { dock.innerHTML = `<div class="s3-bar is-denied">${icon('mic-off')}<div class="s3-live"><b>Przeglądarka blokuje mikrofon</b><span>Kliknij ikonę przy adresie strony i zezwól na mikrofon.</span></div>${btn('retrymic', 'refresh', 'Spróbuj ponownie', undefined, 'btn-sm')}<button class="pj-icon-btn" type="button" data-a="type" aria-label="Wpisz zamiast mówić" data-tip="Wpisz zamiast mówić">${icon('edit')}</button><button class="pj-icon-btn" type="button" data-a="stop" aria-label="Zakończ">${icon('x')}</button></div>`; return; }
    const t = `${String(Math.floor(M.sec / 60)).padStart(2, '0')}:${String(M.sec % 60).padStart(2, '0')}`;
    dock.innerHTML = cards + `${M.typing ? `<form class="s3-type"><input class="input" name="line" placeholder="Wpisz to, co chcesz powiedzieć" aria-label="Polecenie" autocomplete="off"><button class="pj-icon-btn" type="submit" aria-label="Wykonaj">${icon('send')}</button></form>` : ''}
      <div class="s3-bar"><button class="s3-round" type="button" data-a="pause" aria-label="${M.state === 'pause' ? 'Wznów' : 'Pauza'}" data-tip="${M.state === 'pause' ? 'Wznów' : 'Pauza'}">${icon(M.state === 'pause' ? 'play' : 'mic')}</button><div class="s3-live" role="status"><b>${STATE[M.state] || ''}${M.field ? ': ' + fieldName() : ''} <small>${t}</small></b><span data-live>${esc(M.text || M.heard)}</span></div><span class="s3-wave" aria-hidden="true">${'<i></i>'.repeat(9)}</span><button class="pj-icon-btn" type="button" data-a="type" aria-label="Wpisz zamiast mówić" aria-pressed="${M.typing}" data-tip="Wpisz zamiast mówić">${icon('edit')}</button><button class="pj-icon-btn" type="button" data-a="stop" aria-label="Zakończ" data-tip="Zakończ">${icon('x')}</button></div>
      <div class="s3-say"><span>Makieta, powiedz:</span>${samples().map((s, i) => `<button class="s1-mock" type="button" data-a="say" data-v="${i}">${esc(s.length > 62 ? s.slice(0, 60) + '…' : s)}</button>`).join('')}</div>`;
  }
  let timer = 0, clock = 0;
  function start(field) { M.on = true; M.field = field || null; M.state = M.denied ? 'denied' : 'listen'; M.text = M.heard = ''; M.cards = []; M.sec = 0; clearInterval(clock); clock = setInterval(() => { if (M.state !== 'pause' && M.on && !M.denied) { M.sec++; const s = $('.s3-live small', dock); if (s) s.textContent = `${String(Math.floor(M.sec / 60)).padStart(2, '0')}:${String(M.sec % 60).padStart(2, '0')}`; } }, 1000); drawDock(); if (V.draft) drawDraft(); }
  function stop() { clearTimeout(timer); clearInterval(clock); const f = M.field; Object.assign(M, { on: false, state: 'idle', text: '', heard: '', field: null, typing: false, rest: null }); drawDock(); if (f && V.draft) drawDraft(); }
  // words come one by one, and each finished sentence is understood at once, before the next one
  function speak(text, fast) {
    clearTimeout(timer); const words = (text.match(/[^.]+\.?/g) || [text]).map(s => s.trim()).filter(Boolean).map(s => s.split(' ')); M.cards = [];
    const run = (i, j) => { M.rest = [i, j, words]; if (i >= words.length) { M.rest = null; M.state = 'listen'; M.text = ''; if (M.on) drawDock(); return; }
      if (j < words[i].length) { M.text = words[i].slice(0, j + 1).join(' '); if (M.state !== 'listen') { M.state = 'listen'; drawDock(); } else { const l = $('[data-live]', dock); if (l) l.textContent = M.text; } timer = setTimeout(() => run(i, j + 1), fast ? 0 : 170); return; }
      M.state = 'think'; drawDock(); timer = setTimeout(() => { const s = M.text.replace(/\.$/, ''); M.text = ''; understand(s); if (!M.on) return; M.state = 'listen'; drawDock(); run(i + 1, 0); }, fast ? 0 : 420); };
    run(0, 0); M.go = run;
  }

  // ===== Actions =====
  function draw() { bar.hidden = false; if (V.view === 'lead' && !lead(V.id)) { V.view = 'list'; V.id = null; } if (V.view === 'lead') one(lead(V.id)); else if (V.view === 'contact') contact(pers(V.id)); else list(); drawDock(); }
  const go = (view, id) => { M.cards = []; V.view = view; V.id = id || null; draw(); };
  const comment = t => { keep(); lead(V.id).comments.unshift({ id: 'k' + Date.now(), who: ME, at: D.NOW, text: t, fresh: true }); M.cards = []; draw(); toastUndo('Zapisano: komentarz'); };
  const A = {
    talk: () => start(), stop: () => stop(), again: () => { M.cards = []; if (!M.on) start(); else drawDock(); }, dropcard: () => { M.cards = []; drawDock(); }, retrymic: () => { M.denied = false; start(); },
    pause: () => { if (M.state === 'pause') { M.state = 'listen'; drawDock(); if (M.rest) M.go(...M.rest); } else { clearTimeout(timer); M.state = 'pause'; drawDock(); } },
    type: () => { M.denied = false; if (M.state === 'denied') M.state = 'pause'; M.typing = !M.typing; drawDock(); const i = $('.s3-type input', dock); if (i) i.focus(); }, say: v => speak(samples()[+v]),
    fieldmic: k => { if (M.on && M.field === k) stop(); else { stop(); start(k); } }, new: () => openDraft(), dropdraft: () => { closeDraft(); }, savelead: () => saveLead(),
    pick: v => { const [k, id] = v.split(':'), d = V.draft; d[k] = id === '-' ? null : id === '+' ? { name: d[k].name } : { id }; d.err = ''; drawDraft([k]); }, amount: v => { V.draft.value = v === '' ? '' : +v; V.draft.ask = null; drawDraft(['value']); },
    open: id => { if (V.win) closeDraft(); go('lead', id); }, contact: id => { if (V.win) closeDraft(); V.from = V.view === 'lead' ? V.id : null; go('contact', id); }, back: to => to === 'lead' ? go('lead', V.from) : go('list'), clear: () => { V.q = ''; draw(); },
    comdel: id => { keep(); const x = lead(V.id); x.comments = x.comments.filter(c => c.id !== id); draw(); toastUndo('Komentarz usunięty'); },
    editnext: () => { const x = lead(V.id); window.O1W.open({ title: 'Następny krok', icon: 'arrow-r', size: 'sm', ok: 'Zapisz', body: window.O1W.kit.form([window.O1W.kit.row('Co', window.O1W.kit.inp('next', x.next)), window.O1W.kit.row('Kiedy', `<input class="input" type="date" name="at" value="${x.nextAt}" aria-label="Kiedy">`)]), onOk: (v, el) => { if (!v.next) return 'Wpisz następny krok.'; keep(); x.next = v.next; x.nextAt = el.querySelector('[name="at"]').value; draw(); toastUndo('Zapisano: następny krok'); } }); },
    ascomment: () => { const t = H.cap(M.cards[0].said) + '.'; if (V.draft) { V.draft.comment = [V.draft.comment, t].filter(Boolean).join(' '); V.draft.by.comment = M.cards[0].said; M.cards = []; drawDock(); drawDraft(['comment']); } else comment(t); },
    setvalue: v => { keep(); const x = lead(V.id); x.value = +v; x.freshValue = true; M.cards = []; draw(); toastUndo('Zapisano: wartość'); },
    savecontact: () => { const c = M.cards[0]; keep(); pers(c.id)[c.field] = c.value; pers(c.id).freshPhone = c.field === 'phone'; M.cards = []; draw(); toastUndo(`Zapisano w Kontaktach: ${pers(c.id).name}`); }
  };
  document.addEventListener('click', e => { const t = e.target.closest && e.target.closest('[data-a]'); if (!t || t.disabled) return; const f = A[t.dataset.a]; if (f) { e.preventDefault(); f(t.dataset.v, t); } });
  document.addEventListener('keydown', e => {
    if ((e.key === 'Enter' || e.key === ' ') && e.target.matches && e.target.matches('.s1-row')) { e.preventDefault(); e.target.click(); }
    if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'm') { e.preventDefault(); if (M.on) stop(); else start(); }
  });
  document.addEventListener('keydown', e => { if (e.key !== 'Escape' || !(M.on || V.win)) return; e.preventDefault(); e.stopImmediatePropagation(); if (M.on) stop(); else closeDraft(); }, true);
  document.addEventListener('submit', e => {
    if (e.target.matches('.s1-addcom')) { e.preventDefault(); const t = e.target.com.value.trim(); if (t) comment(t); }
    if (e.target.matches('.s3-type')) { e.preventDefault(); const t = e.target.line.value.trim(); if (t) speak(t, true); }
  });
  bar.addEventListener('input', e => { if (e.target.name !== 'find') return; const p = e.target.selectionStart; V.q = e.target.value; list(); const i = $('[name="find"]', bar); i.focus(); i.setSelectionRange(p, p); });

  // ----- Start: a scene plays its sentence -----
  const play = { lista: () => {}, mowi: () => { start(); speak(SAY.list[0]); }, firma: () => { start(); speak(SAY.list[2], true); }, nowafirma: () => { start(); speak(SAY.list[1], true); }, gotowy: () => { start(); speak(SAY.list[0], true); }, krok: () => { go('lead', 'port'); start(); speak(SAY.lead[0]); }, kontakt: () => { go('lead', 'port'); start(); speak(SAY.lead[2], true); }, szukaj: () => { start(); speak('Znajdź Meritum. Znajdź Annę Lis.', true); }, zakaz: () => { go('lead', 'bms'); start(); speak(SAY.lead[1], true); }, pole: () => { openDraft(); start('topic'); speak(SAY.field[0]); }, mikrofon: () => { M.denied = true; start(); } };
  window.O1W.init({ S: () => O.M.live }); draw(); (play[sc.scene] || play.lista)();
})();
