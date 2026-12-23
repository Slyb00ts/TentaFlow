// ===== File: newdeal.js - what every screen of Sprzedaż does with a deal: "Nowa szansa", where its case stands, a change of stage, a loss =====
// A new deal starts its qualification at once. PJ.caseBox shows the step of the open case; PJ.moveDeal and PJ.loseDeal go through the case,
// so a stage never says something else than the process. Each of them gives the screen a text and one function that takes everything back.
// The message of the client may be pasted: company, person, kind, deadline and subject are read from it and only suggested in the fields.
(function () {
  'use strict';
  const PJ = window.PJ, D = PJ.D, esc = PJ.esc, icon = PJ.icon, CS = window.CASE, F = D.fmt;
  const SAMPLE = 'Dzień dobry,\nPort Gdańsk planuje system nadzoru nad klimatyzacją w dwóch serwerowniach. W załączeniu zapytanie ofertowe. Oferty prosimy składać do 29.01.2027. Szacowany budżet to 210 000 zł.\nPozdrawiam, Marta Lis';
  const stem = t => PJ.fold(t).split(/[^a-z0-9]+/).filter(w => w.length > 3).map(w => w.slice(0, 5));
  function read(t) {
    const f = PJ.fold(t), ws = stem(t), out = {}, hit = c => { const own = stem(c.short || c.name); return own.length && own.every(w => ws.indexOf(w) >= 0); }, c = D.companies.filter(hit)[0]; if (c) out.firma = c.id;
    const m = t.match(/(\d{1,2})\.(\d{1,2})\.(20\d\d)/); if (m) out.termin = `${m[3]}-${m[2].padStart(2, '0')}-${m[1].padStart(2, '0')}`; const k = t.match(/(\d{1,3}(?:[ \u00a0]\d{3})+|\d{4,})\s*(?:zł|pln)/i); if (k) out.wartosc = +k[1].replace(/\D/g, '');
    out.rodzaj = /\brfi\b|rozeznani|informacyjn/.test(f) ? 'RFI' : /\bwkr\b/.test(f) ? 'WKR' : /\brfp\b|ofert|przetarg/.test(f) ? 'RFP' : 'inne'; const s = t.match(/(?:planuje|potrzebuje(?:my)?|szukamy|dotyczy|zapytanie o)\s+([^.\n]{6,90})/i); if (s) { const x = s[1].trim(); out.temat = x[0].toUpperCase() + x.slice(1); }
    const p = t.match(/(?:pozdrawiam|z poważaniem),?\s+([A-ZŁŚŻŹĆ][^\s,]+\s+[A-ZŁŚŻŹĆ][^\s,.]+)/i); if (p) out.kontakt = p[1]; return out;
  }
  // o: {company, text, done(deal, case)}
  PJ.newDeal = function (o) {
    o = o || {}; const id = 'nd-' + Math.random().toString(36).slice(2, 7), names = { firma: 'Firma', temat: 'Temat', rodzaj: 'Rodzaj', termin: 'Termin klienta', wartosc: 'Wartość', kontakt: 'Osoba' }, me = D.me, seller = (D.person(me).apps || []).indexOf('sprzedaz') >= 0;
    if (!seller) { PJ.toast('Szansę dodaje osoba, która ma dostęp do Sprzedaży.', { tone: 'warn' }); return null; }
    const lab = (k, t) => `<label for="${id}-${k}">${t}</label>`, w = PJ.window({ title: 'Nowa szansa', icon: 'trending-up', body:
      `<label class="nd-l" for="${id}-txt">Wiadomość od klienta</label><textarea class="textarea nd-txt" id="${id}-txt" rows="4" placeholder="Wklej treść maila, a pola wypełnią się same" autofocus>${esc(o.text || '')}</textarea><div class="nd-acts"><button class="btn btn-sm" type="button" data-nd="read">${icon('sparkles')}Wypełnij z wiadomości</button><button class="pj-link" type="button" data-nd="sample">Wstaw przykład</button><span class="pj-muted" data-nd-info></span></div>
      <div class="pj-form">${lab('firma', 'Firma')}<div><select class="select" id="${id}-firma"><option value="">wybierz firmę</option>${D.companies.slice().sort((a, b) => a.name.localeCompare(b.name, 'pl')).map(c => `<option value="${c.id}"${String(o.company || '').replace('company:', '') === c.id ? ' selected' : ''}>${esc(c.name)}</option>`).join('')}<option value="+">nowa firma…</option></select><input class="input nd-new" id="${id}-nowa" placeholder="Nazwa nowej firmy" aria-label="Nazwa nowej firmy" hidden></div>${lab('temat', 'Temat')}<input class="input" id="${id}-temat" placeholder="np. Moduł BMS 2027" autocomplete="off">${lab('rodzaj', 'Rodzaj')}<select class="select" id="${id}-rodzaj">${['RFP', 'RFI', 'WKR', 'inne'].map(x => `<option>${x}</option>`).join('')}</select>${lab('termin', 'Termin klienta')}<input class="input" type="date" id="${id}-termin">${lab('wartosc', 'Wartość (zł)')}<input class="input" type="number" min="0" step="1000" id="${id}-wartosc" placeholder="szacunkowo">${lab('kontakt', 'Osoba u klienta')}<input class="input" id="${id}-kontakt" autocomplete="off"></div><div class="nd-err" role="alert" hidden></div>`,
      foot: `<span class="pj-spacer"></span><button class="btn btn-secondary" type="button" data-window-close>Anuluj</button><button class="btn btn-primary" type="button" data-ok>Dodaj szansę</button>` }), $ = k => w.el.querySelector(`#${id}-${k}`), err = t => { const e = w.el.querySelector('.nd-err'); e.hidden = !t; e.innerHTML = t ? icon('alert') + `<span>${esc(t)}</span>` : ''; };
    const swap = () => { $('nowa').hidden = $('firma').value !== '+'; };
    const fill = () => { const t = $('txt').value.trim(); if (!t) { err('Najpierw wklej wiadomość.'); return; } err(''); const v = read(t), got = Object.keys(v).filter(k => k !== 'rodzaj' || v[k] !== 'inne'); Object.keys(v).forEach(k => { $(k).value = v[k]; }); swap(); const miss = ['firma', 'temat', 'termin'].filter(k => !v[k]); w.el.querySelector('[data-nd-info]').textContent = got.length ? 'Sprawdź pola' + (miss.length ? `. Nie znaleziono: ${miss.map(k => names[k].toLowerCase()).join(', ')}` : '') : 'Nic nie znaleziono, wypełnij pola ręcznie'; };
    w.el.addEventListener('change', e => { if (e.target === $('firma')) { swap(); if (!$('nowa').hidden) $('nowa').focus(); } }); w.el.addEventListener('input', () => err(''));
    w.el.addEventListener('click', e => {
      const b = e.target.closest('[data-nd]'); if (b) { if (b.dataset.nd === 'sample') $('txt').value = SAMPLE; fill(); return; } if (!e.target.closest('[data-ok]')) return;
      const firm = $('firma').value, name = $('nowa').value.trim(), temat = $('temat').value.trim(); if (!firm || (firm === '+' && !name)) { err(firm ? 'Wpisz nazwę nowej firmy.' : 'Wybierz firmę.'); return; } if (!temat) { err('Wpisz temat.'); return; } if ($('termin').value && $('termin').value < D.NOW.slice(0, 10)) { err('Termin klienta już minął.'); return; }
      const co = firm === '+' ? D.addCompany({ id: 'firma-' + (D.companies.length + 1), name, short: name, nip: '', country: 'PL', isNew: true }) : D.company(firm), val = +$('wartosc').value || 0; let n = D.deals.length + 1; while (D.deal('nowa-' + n)) n++;
      const d = D.addDeal({ id: 'nowa-' + n, kind: 'deal', title: co.short + ' - ' + temat, company: 'company:' + co.id, project: null, stage: 'lead', value: val, probability: 10, weighted: Math.round(val / 10), close: $('termin').value || '2027-03-31', owner: me, since: D.NOW.slice(0, 10), source: 'zapytanie', team: [[me, 'Handlowiec']], people: [], offers: [], next: null });
      const c = CS.forDeal(d, { firma: co.name, temat, rodzaj: $('rodzaj').value, termin: $('termin').value, wartosc: val || '', opis: $('txt').value.trim().split('\n').filter(x => x && !/^(dzień dobry|pozdrawiam|z poważaniem)/i.test(x)).join(' '), kontakt: $('kontakt').value.trim() });
      w.close(); if (o.done) o.done(d, c); else PJ.toast('Szansa dodana: ' + d.title, c ? { action: { label: 'Zarejestruj zapytanie', run: () => { location.href = 's01-kwalifikacja.html?sprawa=' + c.id + '&jako=' + me; } } } : {});
    });
    return w;
  };
  // takes back a deal added a moment ago, with its case
  PJ.dropDeal = d => { const c = CS.ofDeal(d.id); if (c) { const k = CS.all(); [c, CS.childOf(c)].filter(Boolean).forEach(x => k.splice(k.indexOf(x), 1)); CS.save(); } D.removeDeal(d.id); };

  // ----- Where the deal stands -----
  const caseUrl = c => CS.url(c), offerUrl = o => 'p31-oferty.html?oferta=' + o.id + '&jako=' + D.me;
  const box = (tone, ic, title, text, acts) => `<div class="pj-box ${tone}"><div class="pj-box-title">${icon(ic)}${esc(title)}</div>${text ? `<div class="pj-box-text">${esc(text)}</div>` : ''}${acts ? `<div class="pj-box-acts">${acts}</div>` : ''}</div>`;
  const go = (href, ic, label) => `<a data-same-tab class="btn btn-sm" href="${href}">${icon(ic)}${esc(label)}</a>`;
  PJ.caseBox = id => {
    const d = D.deal(id), c = CS.openOf(id), x = c && CS.now(c), o = CS.offerOf({ deal: id }), name = p => window.ORG.pname(p); if (!d || !PJ.sales.isOpen(d)) return '';
    if (c) { const mine = CS.tasksOf(D.me).some(t => t.c === (x && x.c)), late = x && x.due && x.due < D.NOW; return box(late || !x || !x.who ? 'is-warn' : '', mine ? 'check-square' : 'workflow', x ? x.n.name + (x.who ? ': ' + (mine ? 'Twoje zadanie' : name(x.who)) : '') : 'Sprawa stoi', x ? (x.due ? (late ? 'Po terminie: ' : 'Termin: ') + F.dt(x.due) + '.' : '') + (x.who ? '' : ' Brakuje osoby do tego zadania.') : 'Żadna droga procesu nie pasuje do danych.', go(caseUrl(c), 'workflow', mine ? 'Zrób zadanie' : 'Otwórz sprawę') + (o && x && CS.consent(id) ? go(offerUrl(o), 'file-text', 'Oferta ' + o.version) : '')); }
    if (o && o.state === 'zgoda na wysłanie') return box('', 'check-circle', `Oferta ${o.version} ma zgodę`, 'Można ją wysłać do klienta.', go(offerUrl(o), 'send', 'Przejdź do wysłania'));
    if (o && o.state === 'wysłana') return box('', 'send', `Klient ma ofertę ${o.version} od ${F.date(o.date)}`, '', go(offerUrl(o), 'file-text', 'Zapisz odpowiedź klienta'));
    if (o && o.state === 'robocza') return box('', 'edit', `Oferta ${o.version} jest wersją roboczą`, '', go(offerUrl(o), 'file-text', 'Otwórz ofertę'));
    if (o || CS.ofDeal(id)) return ''; return box('is-warn', 'workflow', 'Zapytanie nie jest jeszcze w kwalifikacji', 'Bez niej nikt nie dobierze rozwiązania i nie powstanie oferta.', `<button class="btn btn-sm btn-primary" type="button" data-case-start="${id}">${icon('workflow')}Rozpocznij kwalifikację</button>`);
  };
  // a won deal: who prepares or accepts its handover, or the project it became
  PJ.handBox = id => {
    const d = D.deal(id); if (!d || d.stage !== 'wygrana') return ''; const p = d.project && D.project(d.project), c = CS.handOf(id), x = c && CS.now(c);
    if (p) return box('', 'folder', 'Projekt: ' + p.name, '', go('p02-projekty.html?projekt=' + p.id, 'folder', 'Otwórz projekt') + (c ? go(CS.url(c), 'rocket', 'Przekazanie') : ''));
    if (c) { const mine = CS.tasksOf(D.me).some(t => t.c === c), back = CS.handStep(c) === 'prep' && c.ho.lacks.some(l => !l.old && !l.answer); return box(x && x.due && x.due < D.NOW || back ? 'is-warn' : '', 'rocket', back ? 'Kierownik projektu zgłosił braki' : (x ? x.n.name : 'Przekazanie') + (x && x.who ? ': ' + (mine ? 'Twoje zadanie' : window.ORG.pname(x.who)) : ''), x && x.due ? 'Termin: ' + F.dt(x.due) + '.' : '', go(CS.url(c), 'rocket', mine ? 'Zrób zadanie' : 'Otwórz przekazanie')); }
    return box('', 'rocket', 'Szansa nie ma jeszcze projektu', '', `<button class="btn btn-sm btn-primary" type="button" data-hand-start="${id}">${icon('rocket')}Przekaż do projektu</button>`);
  };
  // opens the handover of a won deal, starting it when it is not there yet
  PJ.openHand = id => { const c = CS.handOf(id) || CS.toHandover(id); if (c) location.href = CS.url(c); else PJ.toast('Żaden proces nie jest podłączony do przekazania. Ustawia się to w Połączeniach.', { tone: 'warn' }); };
  document.addEventListener('click', e => { const b = e.target.closest && e.target.closest('[data-hand-start]'); if (b) PJ.openHand(b.dataset.handStart); });
  document.addEventListener('click', e => { const b = e.target.closest && e.target.closest('[data-case-start]'); if (!b) return; const c = CS.forDeal(D.deal(b.dataset.caseStart)); if (c) location.href = caseUrl(c); else PJ.toast('Żaden proces nie jest podłączony do kwalifikacji.', { tone: 'warn' }); });

  // ----- Stage and loss; done(text, undo) -----
  PJ.moveDeal = (id, to, done) => {
    const d = D.deal(id), o = CS.offerOf({ deal: id }), from = PJ.sales.stage(d.stage).label, label = PJ.sales.stage(to).label; if (d.stage === to) return; if (to === 'przegrana') { PJ.loseDeal(id, done); return; }
    const why = CS.stageBlock(id, to); if (why) { const c = CS.openOf(id); PJ.toast(why, Object.assign({ tone: 'warn', icon: 'lock' }, c ? { action: { label: 'Otwórz sprawę', run: () => { location.href = caseUrl(c); } } } : {})); return; }
    const undo = CS.snap(id); if (o && o.state === 'wysłana' && (to === 'commit' || to === 'wygrana')) CS.answer(o, true);
    D.patchDeal(id, Object.assign({ stage: to, since: D.NOW.slice(0, 10), lostWhy: null, lostAt: null }, to === 'wygrana' ? { probability: 100, close: D.NOW.slice(0, 10), next: null } : { probability: { lead: 10, kwalifikacja: 30, oferta: 60, commit: 90 }[to] })); CS.save();
    const h = to === 'wygrana' ? CS.toHandover(id) : null, n = h && CS.now(h); done(`Etap: ${from} → ${label}. ${d.title}` + (o && to === 'wygrana' ? `. Oferta ${o.version} przyjęta przez klienta.` : '') + (n && n.who ? ` Przekazanie do projektu: ${window.ORG.pname(n.who)}.` : ''), undo);
  };
  const LOST = ['Cena', 'Wybór konkurencji', 'Brak budżetu u klienta', 'Projekt wstrzymany przez klienta', 'Inny'];
  PJ.loseDeal = (id, done) => {
    const d = D.deal(id), c = CS.openOf(id), w = PJ.window({ title: 'Oznacz szansę jako przegraną', icon: 'x-circle', size: 'sm', body: `<p>${c ? 'Otwarte zadania w sprawie znikną. ' : ''}Dokumenty i historia zostają.</p><div class="pj-form"><label for="nd-why">Powód</label><select class="select" id="nd-why">${LOST.map(x => `<option>${x}</option>`).join('')}</select><label for="nd-note">Komentarz</label><input class="input" id="nd-note" placeholder="np. wygrał dostawca z niższą ceną"></div>`,
      foot: `<button class="btn btn-ghost" type="button" data-window-close>Anuluj</button><button class="btn btn-danger" type="button" data-ok>${icon('x-circle')}Oznacz jako przegraną</button>` });
    w.el.querySelector('[data-ok]').addEventListener('click', () => { const note = w.el.querySelector('#nd-note').value.trim(), why = w.el.querySelector('#nd-why').value + (note ? ': ' + note : ''), undo = CS.snap(id), o = CS.offerOf({ deal: id }); w.close(); CS.lose(id, why); if (o && o.state === 'wysłana') { o.state = 'odrzucona'; D.putOffer(o); } D.patchDeal(id, { close: D.NOW.slice(0, 10) }); done(`Przegrana: ${d.title}. Powód: ${why}`, undo); });
  };
})();
