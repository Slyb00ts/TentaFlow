// ===== File: links-model.js - connections of applications (window.LNK): what each may use, what it shares with processes, what it shows in others =====
//
// Three registers, all switched on by an administrator; nothing works by default:
//   needs     what an application asks for: a process, an agent or flow, the structure, another application, a document purpose
//   shares    its fields, actions and events that processes may use (the catalogue itself lives in BPM.FIELDS / SERVICES / EVENTS)
//   places    named spots at the objects of an application (company card, company list, project, deal, search) and
//   gives     what other applications put there: a value, a section, an action, a search result
// The owner of the data decides who sees a contribution, for the person who looks (see()); a sum is counted after that check.
// Who approves what is never kept here: it is a setting of a task in the process.
// Stored in localStorage 'pj.links.v2'; cleared by ?reset=1 and "Przywróć układ".
(function () {
  'use strict';
  const O = window.ORG, B = window.BPM, D = window.PJ_DATA, KEY = 'pj.links.v2', clone = O.clone, vals = O.vals;

  const APPS = [
    { id: 'projekty', name: 'Projekty', icon: 'folder', native: true, about: 'Część TentaFlow. Zadania, umowy, SLA i wymagania.' },
    { id: 'kontakty', name: 'Kontakty', icon: 'contact', ver: '1.4', about: 'Firmy i osoby. Jedno źródło dla całej platformy.' },
    { id: 'sprzedaz', name: 'Sprzedaż', icon: 'trending-up', ver: '1.0', next: '1.1', about: 'Szanse i oferty.' },
    { id: 'notatki', name: 'Notatki', icon: 'note', ver: '2.1', about: 'Notatki, foldery i wspólna edycja.' },
    { id: 'rozliczenia', name: 'Rozliczenia', icon: 'wallet', ver: '0.9', about: 'Faktury, koszty i budżety.' }
  ];
  const KINDS = [['proc', 'Procesy BPMN', 'workflow'], ['ai', 'Agenci i flow', 'bot'], ['org', 'Struktura organizacyjna', 'sitemap'], ['app', 'Inne aplikacje', 'plug'], ['doc', 'Dokumenty', 'file-text']];
  const READ = [['', 'bez dostępu'], ['r', 'odczyt']], RW = READ.concat([['w', 'odczyt i zapis']]);
  // ev: events the process may start with; fx: what the application does with a result of the process; since: comes with an update
  const NEEDS = [
    { id: 'kwalifikacja', app: 'sprzedaz', kind: 'proc', name: 'Kwalifikacja szansy', when: 'Rusza, gdy ktoś doda szansę.', must: true, ev: ['szansa', 'proces', 'reczny'], fx: [['wyslana', 'szansa przechodzi do etapu Oferta wysłana'], ['przegrana', 'szansa zostaje przegrana z powodem rezygnacji'], ['rfi', 'szansa zostaje zamknięta po odpowiedzi']] },
    { id: 'zgoda', app: 'sprzedaz', kind: 'proc', name: 'Zgoda na wysłanie oferty', when: 'Rusza, gdy handlowiec przekaże ofertę do zgody.', must: true, ev: ['proces', 'reczny'], fx: [['odblokuj', 'ofertę można wysłać'], ['szkic', 'oferta wraca do szkicu']] },
    { id: 'przekazanie', app: 'sprzedaz', kind: 'proc', name: 'Przekazanie do projektu', when: 'Rusza, gdy szansa zostanie wygrana.', ev: ['wygrana', 'proces', 'reczny'], fx: [['projekt', 'szansa dostaje swój projekt'], ['bezzmian', 'szansa zostaje bez projektu']] },
    { id: 'przegrana', app: 'sprzedaz', kind: 'proc', name: 'Analiza przegranej', when: 'Rusza, gdy szansa zostanie przegrana.', ev: ['proces', 'reczny'], fx: [['wniosek', 'wniosek trafia do karty szansy']], since: '1.1' },
    { id: 'streszczenie', app: 'sprzedaz', kind: 'ai', name: 'Streszczenie zapytania', when: 'Przycisk „Streść” przy dokumentach szansy.', gives: 'dokumenty szansy' },
    { id: 'pdf', app: 'sprzedaz', kind: 'ai', name: 'Oferta do PDF', when: 'Przy wysyłaniu oferty do klienta.', must: true, gives: 'treść oferty' },
    { id: 's-org', app: 'sprzedaz', kind: 'org', name: 'Jednostki, stanowiska i przełożeni', when: 'Dyrektor widzi szanse swoich zespołów.', must: true, levels: READ },
    { id: 's-kontakty', app: 'sprzedaz', kind: 'app', to: 'kontakty', name: 'Firmy i osoby', when: 'Wybór klienta w szansie.', must: true, levels: RW },
    { id: 's-projekty', app: 'sprzedaz', kind: 'app', to: 'projekty', name: 'Projekt z wygranej szansy', when: 'Przycisk „Przekaż do projektu” przy wygranej szansie.', levels: RW },
    { id: 's-oferta', app: 'sprzedaz', kind: 'doc', name: 'Wzór oferty', when: 'Nowa oferta i eksport do Worda.', must: true, def: 'oferta' },
    { id: 'k-org', app: 'kontakty', kind: 'org', name: 'Jednostki i stanowiska', when: 'Wybór opiekuna firmy.', levels: READ },
    { id: 'k-dup', app: 'kontakty', kind: 'ai', name: 'Szukanie duplikatów', when: 'Raz dziennie i po imporcie.', gives: 'nazwy i adresy firm' },
    { id: 'p-zakres', app: 'projekty', kind: 'proc', name: 'Zmiana zakresu', when: 'Rusza, gdy ktoś zgłosi zmianę zakresu.', must: true, ev: ['zakres', 'proces', 'reczny'], fx: [['przyjeta', 'zmiana wchodzi do planu projektu'], ['odrzucona', 'zgłoszenie zostaje zamknięte']] },
    { id: 'p-kontakty', app: 'projekty', kind: 'app', to: 'kontakty', name: 'Klient projektu', when: 'Wybór klienta i osób do kontaktu.', levels: READ },
    { id: 'p-org', app: 'projekty', kind: 'org', name: 'Jednostki, stanowiska i przełożeni', when: 'Eskalacje SLA i wybór zespołu.', must: true, levels: READ },
    { id: 'p-raport', app: 'projekty', kind: 'doc', name: 'Raport z projektu', when: 'Raport SLA i raport postępu.' },
    { id: 'n-skrot', app: 'notatki', kind: 'ai', name: 'Streszczenie notatki', when: 'Przycisk „Streść” w notatce.', gives: 'treść notatki' },
    { id: 'n-projekty', app: 'notatki', kind: 'app', to: 'projekty', name: 'Notatki w projekcie', when: 'Dostęp do notatki według dostępu do projektu.', levels: READ },
    { id: 'r-faktura', app: 'rozliczenia', kind: 'proc', name: 'Akceptacja faktury', when: 'Rusza, gdy faktura kosztowa trafi do systemu.', must: true, ev: ['faktura', 'proces', 'reczny'], fx: [['ksieguj', 'faktura idzie do księgowania'], ['odrzuc', 'faktura wraca do dostawcy']], tpl: ['Akceptacja faktury', 'Faktura kosztowa', 'Sprawdzenie faktury', 'Zatwierdzona', 'Odrzucona'] },
    { id: 'r-projekty', app: 'rozliczenia', kind: 'app', to: 'projekty', name: 'Czas pracy i etapy', when: 'Liczenie kosztu projektu i faktur za etapy.', must: true, levels: READ },
    { id: 'r-sprzedaz', app: 'rozliczenia', kind: 'app', to: 'sprzedaz', name: 'Kwoty przyjętych ofert', when: 'Budżet nowego projektu.', levels: READ },
    { id: 'r-doc', app: 'rozliczenia', kind: 'doc', name: 'Wzór faktury', when: 'Wystawianie faktury.', must: true, def: 'faktura' }
  ];
  const AI = B.SERVICES.filter(s => s.kind === 'agent' || s.kind === 'flow').map(s => ({ id: s.id, name: s.name, icon: s.icon })).concat([{ id: 'agent:duplikaty', name: 'Agent: porównywanie firm', icon: 'bot' }, { id: 'agent:notatka', name: 'Agent: streszczenie tekstu', icon: 'bot' }]);
  const DOCS = [{ id: 'oferta', name: 'Oferta', files: 'DOCX, PDF', tpl: 'solutio-oferta-2026.dotx' }, { id: 'raport', name: 'Raport', files: 'DOCX, PDF, XLSX', tpl: 'solutio-raport.dotx' }, { id: 'prezentacja', name: 'Prezentacja', files: 'PPTX, PDF', tpl: 'solutio-2026.potx' }, { id: 'faktura', name: 'Faktura', files: 'PDF', tpl: 'wygląd firmy' }];

  const PLACES = [
    { id: 'firma.liczby', app: 'kontakty', name: 'Karta firmy: liczby u góry', takes: 'value' }, { id: 'firma.sekcje', app: 'kontakty', name: 'Karta firmy: sekcje', takes: 'section' }, { id: 'firma.czynnosci', app: 'kontakty', name: 'Karta firmy: przyciski', takes: 'action' }, { id: 'firmy.kolumny', app: 'kontakty', name: 'Lista firm: kolumny', takes: 'value' },
    { id: 'projekt.liczby', app: 'projekty', name: 'Projekt: liczby', takes: 'value' }, { id: 'projekt.sekcje', app: 'projekty', name: 'Projekt: sekcje', takes: 'section' }, { id: 'szansa.sekcje', app: 'sprzedaz', name: 'Karta szansy: sekcje', takes: 'section' }, { id: 'szukaj', app: '', name: 'Wyszukiwarka Ctrl+K', takes: 'search' }
  ];
  const TAKES = { value: ['Liczba', 'hash'], section: ['Sekcja', 'layout-rows'], action: ['Przycisk', 'zap'], search: ['Wynik wyszukiwania', 'search'] };
  const GIVES = [
    { id: 'suma', app: 'sprzedaz', name: 'Suma kontraktów', takes: 'value', at: ['firma.liczby', 'firmy.kolumny'], who: 'Każdy widzi sumę szans, które widzi w Sprzedaży. Sumę całej firmy: tylko osoby z listy niżej.', total: true },
    { id: 'otwarte', app: 'sprzedaz', name: 'Otwarte szanse', takes: 'value', at: ['firma.liczby', 'firmy.kolumny'], who: 'Swoje szanse, szanse swoich zespołów i te, w których ktoś pracuje.' },
    { id: 'szanse', app: 'sprzedaz', name: 'Szanse', takes: 'section', at: ['firma.sekcje'], who: 'Swoje szanse, szanse swoich zespołów i te, w których ktoś pracuje.' },
    { id: 'nowa', app: 'sprzedaz', name: 'Nowa szansa', takes: 'action', at: ['firma.czynnosci'], who: 'Każdy, kto może dodać szansę w Sprzedaży.' },
    { id: 'kwota', app: 'sprzedaz', name: 'Kwota przyjętej oferty', takes: 'value', at: ['projekt.liczby'], who: 'Zależy od wglądu w sprzedaż, który osoba ma w tym projekcie.' },
    { id: 'oferta', app: 'sprzedaz', name: 'Szansa i oferta', takes: 'section', at: ['projekt.sekcje'], who: 'Zależy od wglądu w sprzedaż, który osoba ma w tym projekcie.' },
    { id: 's-szukaj', app: 'sprzedaz', name: 'Szanse', takes: 'search', at: ['szukaj'], who: 'Swoje szanse, szanse swoich zespołów i te, w których ktoś pracuje.' },
    { id: 'sla', app: 'projekty', name: 'Zgłoszenia SLA', takes: 'value', at: ['firma.liczby', 'firmy.kolumny'], who: 'Zgłoszenia z projektów, do których osoba ma dostęp.' },
    { id: 'projekty', app: 'projekty', name: 'Projekty', takes: 'section', at: ['firma.sekcje'], who: 'Projekty, do których osoba ma dostęp.' },
    { id: 'realizacja', app: 'projekty', name: 'Realizacja', takes: 'section', at: ['szansa.sekcje'], who: 'Projekty, do których osoba ma dostęp.' },
    { id: 'notatki', app: 'notatki', name: 'Notatki', takes: 'section', at: ['firma.sekcje', 'projekt.sekcje'], who: 'Notatki udostępnione tej osobie.' },
    { id: 'n-szukaj', app: 'notatki', name: 'Notatki', takes: 'search', at: ['szukaj'], who: 'Notatki udostępnione tej osobie.' },
    { id: 'zalegle', app: 'rozliczenia', name: 'Po terminie płatności', takes: 'value', at: ['firma.liczby', 'firmy.kolumny'], who: 'Osoby z dostępem do Rozliczeń.' },
    { id: 'faktury', app: 'rozliczenia', name: 'Faktury', takes: 'section', at: ['firma.sekcje'], who: 'Osoby z dostępem do Rozliczeń.' }
  ];
  // the level of insight into sales a person has in a project (rights of the project, not of the addon)
  const INSIGHT = [['brak', 'Brak'], ['zakres', 'Zakres'], ['budzet', 'Budżet'], ['pelny', 'Pełny']], insightOf = id => { const m = O.asgsOfPerson(O.M.live, id)[0], p = m && O.M.live.pos[m.pos]; return id === 'mk' || id === 'dh' || id === 'kw' ? 'pelny' : p && /projekt/i.test(p.title) && p.unit === 'realizacja' ? 'budzet' : 'brak'; };

  // ----- State -----
  const slot = (g, p) => g + '@' + p, slots = () => GIVES.reduce((a, g) => a.concat(g.at.map(p => ({ id: slot(g.id, p), g, p: PLACES.filter(x => x.id === p)[0] }))), []);
  function seed() {
    const at = '2026-11-18', by = 'mk', L = (ref, o) => Object.assign({ ref, ver: 'live', fx: {}, at, by }, o), links = {
      kwalifikacja: L('kwalifikacja', { fx: { 'Oferta wysłana': 'wyslana', 'Nie składamy': 'przegrana', 'Odpowiedź wysłana': 'rfi' } }), zgoda: L('zgoda-oferta', { fx: { Zgoda: 'odblokuj', Zwrot: 'szkic' } }), przekazanie: L('przekazanie', { fx: { 'Projekt przyjęty': 'projekt' } }), pdf: L('flow:pdf'), 's-org': L('r'), 's-kontakty': L('w'), 's-oferta': L('oferta'),
      'k-org': L('r'), 'p-zakres': L('zmiana-zakresu', { fx: { 'Zmiana przyjęta': 'przyjeta', 'Bez zmian': 'odrzucona' } }), 'p-kontakty': L('r'), 'p-org': L('r'), 'p-raport': L('raport'), 'n-skrot': L('agent:notatka'), 'n-projekty': L('r') };
    const on = {}; slots().forEach(s => { on[s.id] = ['rozliczenia'].indexOf(s.g.app) < 0 && s.id !== 'notatki@projekt.sekcje'; });
    const order = {}; PLACES.forEach(p => { order[p.id] = slots().filter(s => s.p === p).map(s => s.id); });
    return { apps: { projekty: { on: true, ver: '' }, kontakty: { on: true, ver: '1.4' }, sprzedaz: { on: true, ver: '1.0' }, notatki: { on: true, ver: '2.1' } }, links, on, order, off: [], total: ['p:mk', 'p:em', 'p:dh'], mine: {}, log: [{ at: '2026-11-18T09:40', by: 'mk', app: 'sprzedaz', text: 'Zainstalowana wersja 1.0' }, { at: '2026-11-18T09:52', by: 'mk', app: 'sprzedaz', text: 'Kwalifikacja szansy: Kwalifikacja szansy' }, { at: '2026-11-18T09:53', by: 'mk', app: 'sprzedaz', text: 'Zgoda na wysłanie oferty: Zgoda na wysłanie oferty' }] };
  }
  let M; try { M = JSON.parse(localStorage.getItem(KEY)); } catch (e) { M = null; } if (!M || !M.apps) M = seed();
  const save = () => { try { localStorage.setItem(KEY, JSON.stringify(M)); } catch (e) { /* private mode: the state lasts for the page */ } };
  let heard = null; window.addEventListener('storage', e => { if (e.key !== KEY || !e.newValue) return; try { const n = JSON.parse(e.newValue); if (n && n.apps) { M = n; if (heard) heard(); } } catch (x) { /* a broken write of another tab is ignored */ } });

  // ----- Applications and needs -----
  const app = id => APPS.filter(a => a.id === id)[0], here = id => !!M.apps[id], on = id => here(id) && M.apps[id].on, need = id => NEEDS.filter(n => n.id === id)[0];
  const needsOf = id => NEEDS.filter(n => n.app === id && (!n.since || (M.apps[id] && M.apps[id].ver >= n.since))), fresh = id => NEEDS.filter(n => n.app === id && n.since && M.apps[id] && M.apps[id].ver < n.since);
  // d = the process, p = the version chosen for the connection (by default the published one)
  const canUse = (n, d, p) => !(p || d.live) ? 'nieopublikowany' : n.ev.indexOf((B.nodes(p || d.live).filter(x => x.type === 'start')[0] || {}).event) < 0 ? 'zaczyna się inaczej' : '';
  // outside the editor a process has the name of its published version, or of the version chosen here; a draft is nobody else's business yet
  const procName = d => d.live ? d.live.name : B.isOwner() ? d.draft.name : 'nieopublikowany szkic';
  const refName = (n, ref) => !ref ? '' : n.kind === 'proc' ? (B.M.defs[ref] ? ((M.links[n.id] && M.links[n.id].ref === ref && defOf(M.links[n.id])) || { name: procName(B.M.defs[ref]) }).name : 'usunięty proces') : n.kind === 'ai' ? (AI.filter(x => x.id === ref)[0] || {}).name : n.kind === 'doc' ? (DOCS.filter(x => x.id === ref)[0] || {}).name : (n.levels.filter(x => x[0] === ref)[0] || [])[1];
  const defOf = l => { const d = l && B.M.defs[l.ref]; if (!d) return null; if (l.ver === 'live') return d.live; const v = d.versions.filter(x => x.n === l.ver)[0]; return v ? v.def : null; };
  // why a connection does not work: [{tone, text, fix}]; bad = does not run, warn = runs, but somebody should look
  function problems(n) {
    const l = M.links[n.id], out = [], bad = (text, fix) => out.push({ tone: 'bad', text, fix }), warn = (text, fix) => out.push({ tone: 'warn', text, fix });
    if (!l || !l.ref) { if (n.must) bad(n.kind === 'org' || n.kind === 'app' ? 'Aplikacja nie ma tego dostępu.' : 'Nic nie jest przypisane.', 'pick'); return out; }
    if (n.to && !on(n.to)) bad(`${app(n.to).name}: ${here(n.to) ? 'aplikacja jest wyłączona' : 'aplikacja nie jest zainstalowana'}.`, 'app:' + n.to);
    if (n.kind !== 'proc') return out;
    const d = B.M.defs[l.ref]; if (!d) { bad('Proces został usunięty.', 'pick'); return out; }
    if (!d.live) { bad('Proces nie jest jeszcze opublikowany.', 'proc'); return out; }
    const p = defOf(l); if (!p) { bad(`Nie ma już wersji ${l.ver}.`, 'ver'); return out; } if (canUse(n, d, p)) bad('Proces zaczyna się od innego zdarzenia.', canUse(n, d) || l.ver === 'live' ? 'proc' : 'ver');
    if (l.ver !== 'live' && l.ver < B.version(l.ref)) warn(`Jest nowsza wersja ${B.version(l.ref)}.`, 'ver');
    endsOf(p).filter(e => l.fx[e] === undefined).forEach(e => warn(`Nie ustawiono, co dalej po wyniku „${e}”.`, 'fx')); offWhy(p).filter(x => x.app !== n.app).forEach(x => bad(x.text, 'proc')); return out;
  }
  const endsOf = p => B.nodes(p).filter(n => n.type === 'end').map(n => n.name);
  const state = n => { const p = problems(n), l = M.links[n.id]; return p.some(x => x.tone === 'bad') ? 'bad' : p.length ? 'warn' : l && l.ref ? 'ok' : 'none'; };
  const todo = id => needsOf(id).filter(n => state(n) === 'bad').length;
  const usersOf = proc => NEEDS.filter(n => n.kind === 'proc' && here(n.app) && M.links[n.id] && M.links[n.id].ref === proc);

  // ----- Shared with processes -----
  const appId = name => (APPS.filter(a => a.name === name)[0] || {}).id;
  const owner = id => { if (id.indexOf('group:') === 0) return appId((B.GROUPS.filter(g => 'group:' + g.id === id)[0] || {}).app); const f = B.FIELDS.filter(x => x.id === id)[0]; if (f) return appId(B.GROUPS.filter(g => g.id === f.group)[0].app); const s = B.SERVICES.filter(x => x.id === id)[0]; if (s) return appId(s.app); const e = B.EVENTS.filter(x => x[0] === id)[0]; return e && e[1].indexOf(': ') > 0 ? appId(e[1].split(': ')[0]) : undefined; };
  const off = id => M.off.indexOf(id) >= 0 || (owner(id) !== undefined && !on(owner(id)));
  // every field, action and event one step needs
  const touches = n => {
    if (n.type === 'start') return [n.event]; if (n.type === 'xor') return n.by === 'field' ? [n.field] : []; if (n.type === 'service') return [n.ref].concat(...B.SERVICES.filter(s => s.id === n.ref).map(s => s.reads.concat(s.writes))); if (n.type !== 'task') return [];
    const rs = n.who.split ? n.who.steps.map(s => s.rule) : [n.who.rule]; return n.form.map(x => x.f).concat(n.sees.map(g => 'group:' + g), n.form.filter(x => x.mode === 'if').map(x => x.cf), vals(n.seesIf || {}).filter(w => /^field:./.test(w.src)).map(w => w.src.slice(6)), n.who.split ? [n.who.amount] : [], rs.filter(r => r.how === 'field').map(r => r.field), rs.some(r => (r.how === 'head' || r.how === 'role') && r.unitFrom === 'case') ? ['pion'] : [], n.due && n.due.kind === 'field' ? [n.due.field] : []);
  };
  const itemName = id => { const x = B.FIELDS.concat(B.SERVICES).filter(q => q.id === id)[0], e = B.EVENTS.filter(q => q[0] === id)[0]; return x ? x.name : e ? e[1] : id; };
  // what a process needs and cannot have: one line for each application that is off, one for each thing switched off by itself
  function offWhy(p) {
    const out = [], seen = {}; B.nodes(p).forEach(n => touches(n).forEach(id => { const a = owner(id), dead = a !== undefined && !on(a), k = dead ? 'app:' + a : id; if (seen[k] || !off(id)) return; seen[k] = 1;
      out.push({ id: n.id, app: dead ? a : undefined, text: dead ? `Krok „${n.name}” korzysta z aplikacji ${app(a).name}, a ta ${here(a) ? 'jest wyłączona' : 'nie jest zainstalowana'}.` : `Krok „${n.name}” korzysta z czegoś, co nie jest już udostępniane: ${itemName(id)}.` }); })); return out;
  }
  // definitions that matter now: the draft, the published one, versions fixed in a connection and versions of the cases in progress
  const defsOf = d => { const vs = vals(M.links).filter(l => l.ref === d.id && l.ver !== 'live').map(l => l.ver).concat(B.M.cases.filter(c => c.proc === d.id).map(c => c.ver)); return [d.draft, d.live].concat(d.versions.filter(v => vs.indexOf(v.n) >= 0).map(v => v.def)).filter(Boolean); };
  const stepsWith = (d, test, drafts) => defsOf(d).slice(drafts || !d.live ? 0 : 1).reduce((a, p) => a.concat(B.nodes(p).filter(n => touches(n).some(test))), []).map(n => n.name).filter((x, i, a) => a.indexOf(x) === i);
  const usedIn = id => vals(B.M.defs).map(d => ({ d, steps: stepsWith(d, x => x === id, true) })).filter(x => x.steps.length), usedOf = a => vals(B.M.defs).map(d => ({ d, steps: stepsWith(d, x => owner(x) === a) })).filter(x => x.steps.length);

  // ----- Contributions -----
  const TODAY = O.TODAY, S = () => O.asOf(TODAY), deals = me => { const s = S(), mine = O.asgsOfPerson(s, me).map(a => a.pos), under = {}; mine.forEach(p => O.below(s, p).forEach(x => { const h = O.holder(s, x); if (h) under[h] = 1; })); return D.deals.filter(d => d.owner === me || under[d.owner] || d.team.some(t => t[0] === me)); };
  const hasApp = (me, id) => { const p = D.person(me); return !!p && (id === 'projekty' || (p.apps || []).indexOf(id) >= 0); };
  const total = me => M.total.some(x => x === 'p:' + me || (x.slice(0, 2) === 'u:' && O.M.live.units[x.slice(2)] && O.holder(S(), O.M.live.units[x.slice(2)].head) === me));
  const projects = me => D.projects.filter(p => D.effectiveAccess(p.id).some(a => a.person === me)), OPEN = ['lead', 'kwalifikacja', 'oferta', 'commit'], sum = l => l.reduce((a, d) => a + d.value, 0);
  // what one person gets in one place for one object, or null: then the place does not appear at all. partial = only the part they may see.
  // why = one line for the administrator; ids = objects behind it, so a preview can cover what the administrator has no right to see
  function see(g, me, ref, o) {
    o = o || {}; if (!on(g.app) || !hasApp(me, g.app)) return null; const co = String(ref).replace('company:', '');
    if (g.id === 'suma' || g.id === 'otwarte' || g.id === 'szanse') { const mine = deals(me).filter(d => d.company === 'company:' + co), all = D.deals.filter(d => d.company === 'company:' + co), won = d => d.stage === 'wygrana', open = d => OPEN.indexOf(d.stage) >= 0;
      if (g.id === 'suma') { const t = total(me), l = (t ? all : mine).filter(won); return t || l.length ? { v: sum(l), amount: true, partial: !t, ids: l.map(d => d.id), full: t, why: t ? 'Jest na liście osób, które widzą sumę całej firmy.' : `Widzi w Sprzedaży wygrane szanse tej firmy: ${l.length}.` } : null; }
      const l = mine.filter(g.id === 'otwarte' ? open : () => true); return l.length ? { v: l.length, rows: l, partial: false, ids: l.map(d => d.id), why: `Widzi w Sprzedaży szanse tej firmy: ${l.length}.` } : null; }
    if (g.id === 'nowa') return { why: 'Ma aplikację Sprzedaż i może dodawać szanse.' };
    if (g.id === 'sla') { const pr = projects(me).filter(p => p.clientId === co).map(p => p.id), l = D.tickets.filter(t => t.client === co && pr.indexOf(t.project) >= 0); return pr.length ? { v: l.length, ids: [], why: `Ma dostęp do projektów tej firmy: ${pr.length}.` } : null; }
    if (g.id === 'projekty') { const l = projects(me).filter(p => p.clientId === co); return l.length ? { rows: l, ids: [], why: `Ma dostęp do projektów tej firmy: ${l.length}.` } : null; }
    if (g.id === 'kwota' || g.id === 'oferta') { const lv = o.insight || insightOf(me), t = 'Wgląd w sprzedaż w tym projekcie: ' + INSIGHT.filter(x => x[0] === lv)[0][1] + '.'; if (lv === 'brak' || (g.id === 'kwota' && lv === 'zakres')) return null; return { level: lv, v: 380000, amount: true, ids: [], why: t }; }
    if (g.id === 'realizacja') { const l = projects(me).filter(p => p.id === 'wd'); return l.length ? { rows: l, ids: [], why: 'Ma dostęp do projektu z tej szansy.' } : null; }
    if (g.id === 's-szukaj') { const l = deals(me).filter(d => window.PJ.fold(d.title).indexOf(window.PJ.fold(ref)) >= 0); return l.length ? { rows: l, ids: l.map(d => d.id), why: `Widzi w Sprzedaży pasujące szanse: ${l.length}.` } : null; }
    if (g.id === 'notatki') { const l = NOTES.filter(n => (n.co === co || n.project === ref) && n.who.indexOf(me) >= 0); return l.length ? { rows: l, ids: [], notes: true, why: `Ma udostępnione notatki: ${l.length}.` } : null; }
    if (g.id === 'n-szukaj') { const l = NOTES.filter(n => window.PJ.fold(n.name).indexOf(window.PJ.fold(ref)) >= 0 && n.who.indexOf(me) >= 0); return l.length ? { rows: l, ids: [], notes: true, why: `Ma udostępnione pasujące notatki: ${l.length}.` } : null; }
    if (g.id === 'zalegle') return { v: INVOICES.filter(i => i.co === co && i.late).reduce((a, i) => a + i.v, 0), amount: true, ids: [], why: 'Ma aplikację Rozliczenia.' };
    if (g.id === 'faktury') { const l = INVOICES.filter(i => i.co === co); return l.length ? { rows: l, ids: [], why: 'Ma aplikację Rozliczenia.' } : null; }
    return null;
  }
  // What an administrator gets when looking through the eyes of another person. If they may see everything that person sees in this place,
  // they get the same view. If not, neither an amount, a number, an order nor the fact that something is there may tell them about it:
  // the answer is the same for every object, plus the rows both of them may see
  const level = id => INSIGHT.findIndex(x => x[0] === id), within = (a, b) => a.every(x => b.indexOf(x) >= 0), notesOf = me => NOTES.filter(n => n.who.indexOf(me) >= 0);
  function covers(g, me, admin, o) {
    if (me === admin) return true; if (!hasApp(admin, g.app)) return false;
    if (g.id === 'suma') return total(me) ? total(admin) : within(deals(me), deals(admin)); if (['otwarte', 'szanse', 's-szukaj'].indexOf(g.id) >= 0) return within(deals(me), deals(admin));
    if (['sla', 'projekty', 'realizacja'].indexOf(g.id) >= 0) return within(projects(me), projects(admin)); if (g.id === 'kwota' || g.id === 'oferta') return level((o && o.insight) || insightOf(me)) <= level(insightOf(admin));
    return g.app !== 'notatki' || within(notesOf(me), notesOf(admin));
  }
  function peek(g, me, admin, ref, o) {
    if (!on(g.app) || !hasApp(me, g.app)) return null; if (covers(g, me, admin, o)) return see(g, me, ref, o); const why = 'Zakryte: ta osoba ma tu szersze prawa niż Ty.';
    if (g.id === 'kwota' || g.id === 'oferta') { const r = see(g, me, ref, o); return r && { covered: true, amount: r.amount, why }; } if (g.takes === 'value') return { covered: true, partial: !!g.total && !total(me), why };
    const a = see(g, me, ref, o), b = see(g, admin, ref, o); return { rows: a && b ? a.rows.filter(x => b.rows.indexOf(x) >= 0) : [], notes: g.app === 'notatki', rest: true, why };
  }

  // ----- Taking a change back: only what this change did, and only while nobody has changed the same thing since -----
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b), LISTS = ['off', 'total'], PARTS = ['apps', 'links', 'on', 'order', 'mine'];
  // each change leaves a stamp on what it touched, so a thing changed and changed back by somebody else is not taken for untouched
  const mark = (m, k) => { m.touch = m.touch || {}; m.turn = (m.turn || 0) + 1; m.touch[k] = m.turn; return m.turn; }, keysOf = p => p.parts.map(c => c.k + ':' + c.id).concat(...p.lists.map(c => c.add.concat(c.del).map(x => c.k + ':' + x)));
  function patch(was, now) {
    const p = { parts: [], lists: [] }; PARTS.forEach(k => Object.keys(Object.assign({}, was[k], now[k])).forEach(id => { if (!same(was[k][id], now[k][id])) p.parts.push({ k, id, from: clone(was[k][id] === undefined ? null : was[k][id]), had: was[k][id] !== undefined, to: JSON.stringify(now[k][id]) }); }));
    LISTS.forEach(k => { const add = now[k].filter(x => was[k].indexOf(x) < 0), del = was[k].filter(x => now[k].indexOf(x) < 0); if (add.length || del.length) p.lists.push({ k, add, del }); }); p.marks = keysOf(p).map(k => [k, mark(now, k)]); return p;
  }
  // returns why it cannot be done, or nothing when it is done
  function revert(p) {
    if (p.marks.some(m => M.touch[m[0]] !== m[1]) || p.parts.some(c => JSON.stringify(M[c.k][c.id]) !== c.to)) return 'Ktoś zmienił to w międzyczasie. Nic nie zostało cofnięte.';
    const need = p.lists.filter(c => c.k === 'off').reduce((a, c) => a.concat(c.del), []).filter(id => usedIn(id).length)[0]; if (need) return `Nie można cofnąć: korzysta z tego już proces „${procName(usedIn(need)[0].d)}”.`;
    p.parts.forEach(c => { if (c.had) M[c.k][c.id] = clone(c.from); else delete M[c.k][c.id]; }); p.lists.forEach(c => { M[c.k] = M[c.k].filter(x => c.add.indexOf(x) < 0).concat(c.del.filter(x => M[c.k].indexOf(x) < 0)); }); keysOf(p).forEach(k => mark(M, k)); return '';
  }
  const NOTES = [{ name: 'Szpital: ustalenia z wizji lokalnej', co: 'szpital', who: ['kw', 'mk', 'lb', 'ms', 'ib', 'dh', 'ak'], at: '2026-11-24' }, { name: 'Energetyka: spotkanie o odnowieniu', co: 'energetyka', who: ['kw', 'mk', 'ak', 'ib'], at: '2026-11-30' }, { name: 'Wdrożenie DCIM: lista otwartych spraw', project: 'wd', who: ['ak', 'mk', 'jw', 'rk', 'kw'], at: '2026-12-02' }];
  const INVOICES = [{ no: 'FV/2026/11/014', co: 'energetyka', v: 55000, late: false, at: '2026-11-14' }, { no: 'FV/2026/10/031', co: 'szpital', v: 18450, late: true, at: '2026-10-31' }, { no: 'FV/2026/11/022', co: 'wodociagi', v: 12300, late: false, at: '2026-11-20' }];
  // contributions of a place in the order set for it, for a person also without what they hid
  const inPlace = (pid, me) => { const own = me && M.mine[me] || {}, hid = own.hidden || [], ord = (own.order || {})[pid] || M.order[pid]; return ord.map(id => slots().filter(s => s.id === id)[0]).filter(s => s && M.on[s.id] && on(s.g.app) && (!s.p.app || on(s.p.app)) && hid.indexOf(s.id) < 0); };

  // a process proposed by an application: the person who approves is left empty on purpose, that is a decision of the company
  function template(n) {
    const t = n.tpl, p = B.blank(t[0], app(n.app).name), who = B.who(B.rule('head', { unitFrom: 'fixed' })); p.about = n.when; p.lanes = [{ id: 'l1', name: 'Decyzja', h: 200 }];
    p.nodes = { s: { id: 's', type: 'start', name: t[1], x: 62, y: 62, event: 'proces' }, z1: { id: 'z1', type: 'task', name: t[2], x: 187, y: 47, info: 'Sprawdź kwotę, zamówienie i termin płatności.', sees: [], form: [], who, due: B.due(2, 'd'), out: [{ id: 'tak', label: 'Zatwierdzam', tone: 'ok', note: false }, { id: 'nie', label: 'Odrzucam', tone: 'bad', note: true }] }, g: { id: 'g', type: 'xor', name: 'Decyzja', x: 388, y: 58, by: 'out', field: 'z1' }, k1: { id: 'k1', type: 'end', name: t[3], x: 532, y: 62 }, k2: { id: 'k2', type: 'end', name: t[4], x: 392, y: 140 } };
    const e = (id, from, to, o) => Object.assign({ id, from, to, name: '', val: '', def: false }, o); p.edges = { e1: e('e1', 's', 'z1'), e2: e('e2', 'z1', 'g'), e3: e('e3', 'g', 'k1', { name: 'zatwierdzona', val: 'tak' }), e4: e('e4', 'g', 'k2', { name: 'odrzucona', val: 'nie', def: true }) };
    let i = 1; while (B.M.defs['proces-' + i]) i++; p.id = 'proces-' + i; B.M.defs[p.id] = { id: p.id, draft: p, live: null, versions: [] }; B.save(); return p.id;
  }

  B.off = off; B.offWhy = offWhy; // the process editor offers and accepts only what is shared
  window.LNK = { get M() { return M; }, set M(x) { M = x; }, save, seed, APPS, KINDS, NEEDS, AI, DOCS, PLACES, TAKES, GIVES, INSIGHT, insightOf, slots, app, here, on, need, needsOf, fresh, canUse, refName, defOf, problems, endsOf, offWhy, procName, state, todo, usersOf, owner, appId, off, usedIn, usedOf, projects, patch, revert, peek, covers, deals, hasApp, total, see, inPlace, template,
    onOther: fn => { heard = fn; }, ADMINS: ['mk', 'em'], isAdmin: () => ['mk', 'em'].indexOf(D.me) >= 0 };
})();
