// ===== File: bpm-model.js - processes of the mockups (window.BPM): definitions, the rule "who", checks, versions, running cases =====
//
// A human task has four settings and nothing about them lives anywhere else:
//   who   a rule read against the organisation structure (ORG.resolve), optionally split by an amount; when everybody decides
//         (many: 'all'), agree says how one result comes out of their answers: worst (one objection is enough) or most
//   sees  groups of business fields (sections of the form) shown to the person; seesIf: one of them only when something is true:
//         a field has a value ('field:x') or the case went through a step ('step:x')
//   form  fields to fill in: must | may | if (a condition) | read
//   due   how long, reminder, escalation
// rest on the process says the same for people who may see the case but have no task in it now, apart for the author and the others:
// hide, when, acts (buttons) and edit: fields they may go on changing, whatever step the case is at.
// Fields belong to the application that owns them (FIELDS, from the connections of the addon); a process may add its own.
// Beside the eight everyday steps there are the ones a BPMN file may bring: calculation, manual work, messages, signals, links,
// "several ways", "whichever comes first", a sub-process (in: its own steps) and events on the edge of a step (bound: host, kind).
// adv on a step: check of the result, time limit, retries, repetition, data in and out - expressions of the platform (CEL).
// A definition is edited as a draft; publishing makes a version. A running case keeps the version it started on.
// Stored in localStorage 'pj.bpm.v6'; cleared by ?reset=1 and "Przywróć układ".
(function () {
  'use strict';
  const O = window.ORG, D = window.PJ_DATA, KEY = 'pj.bpm.v6', clone = O.clone, vals = O.vals, NOW = '2026-12-03T10:30';

  // ----- Catalogue: what the applications share with processes -----
  const GROUPS = [
    { id: 'biezaca', name: 'Bieżąca praca', icon: 'activity', app: 'Sprzedaż', live: true },
    { id: 'zapytanie', name: 'Zapytanie klienta', icon: 'inbox', app: 'Sprzedaż' }, { id: 'dokumenty', name: 'Dokumenty sprawy', icon: 'folder', app: 'Sprzedaż' }, { id: 'klasyfikacja', name: 'Klasyfikacja', icon: 'git-branch', app: 'Sprzedaż' },
    { id: 'rozwiazanie', name: 'Rozwiązanie', icon: 'layers', app: 'Sprzedaż' }, { id: 'warsztaty', name: 'Warsztaty i MVP', icon: 'sparkles', app: 'Sprzedaż' }, { id: 'oferta', name: 'Oferta', icon: 'file-text', app: 'Sprzedaż' }, { id: 'marza', name: 'Koszty i marża', icon: 'wallet', app: 'Sprzedaż', note: 'poufne' },
    { id: 'przekazanie', name: 'Przekazanie do projektu', icon: 'rocket', app: 'Sprzedaż' }, { id: 'wymagania', name: 'Wymagania', icon: 'check-square', app: 'Projekty' }, { id: 'klient', name: 'Karta firmy i kontakty', icon: 'building', app: 'Kontakty' },
    { id: 'faktura', name: 'Faktura kosztowa', icon: 'receipt', app: 'Rozliczenia' }
  ];
  const f = (id, group, name, type, o) => Object.assign({ id, group, name, type }, o);
  const FIELDS = [
    f('krok', 'biezaca', 'Następny krok', 'text'), f('krokdata', 'biezaca', 'Kiedy', 'date'), f('komentarze', 'biezaca', 'Komentarze', 'notes'),
    f('firma', 'zapytanie', 'Firma', 'company'), f('temat', 'zapytanie', 'Temat', 'text'), f('rodzaj', 'zapytanie', 'Rodzaj zapytania', 'choice', { opts: ['RFI', 'RFP', 'WKR', 'inne'] }), f('termin', 'zapytanie', 'Termin klienta', 'date'),
    f('wartosc', 'zapytanie', 'Wartość szacowana', 'amount'), f('opis', 'zapytanie', 'Czego klient potrzebuje', 'long'),
    f('pliki', 'dokumenty', 'Dokumenty klienta', 'files'), f('streszczenie', 'dokumenty', 'Streszczenie dokumentów', 'long'),
    f('sciezka', 'klasyfikacja', 'Ścieżka', 'choice', { opts: ['Wiemy na czym i mamy to', 'Wiemy na czym, nie mamy', 'Nie wiemy na czym', 'Rekomendacja: nie składać'] }), f('pion', 'klasyfikacja', 'Pion prowadzący', 'unit'), f('eksperci', 'klasyfikacja', 'Eksperci', 'people'), f('powod', 'klasyfikacja', 'Powód rezygnacji', 'long'),
    f('soft', 'rozwiazanie', 'Oprogramowanie', 'long'), f('sprzet', 'rozwiazanie', 'Sprzęt', 'long'), f('partner', 'rozwiazanie', 'Partner', 'text'), f('sposob', 'rozwiazanie', 'Kupić, partner czy zrobić', 'choice', { opts: ['kupić', 'partner', 'zrobić'] }), f('wykonalne', 'rozwiazanie', 'Wykonalność', 'choice', { opts: ['wykonalne', 'wykonalne z warunkami', 'niewykonalne'] }),
    f('praca', 'rozwiazanie', 'Pracochłonność (dni)', 'number'), f('ryzyka', 'rozwiazanie', 'Ryzyka', 'long'), f('mvp', 'rozwiazanie', 'Warsztaty albo MVP', 'choice', { opts: ['nie', 'warsztaty', 'MVP'] }), f('zespolmvp', 'rozwiazanie', 'Kto robi warsztaty lub MVP', 'people'), f('projektmvp', 'warsztaty', 'Projekt MVP', 'text'), f('wynikmvp', 'warsztaty', 'Wynik warsztatów lub MVP', 'long'),
    f('czesct', 'oferta', 'Część techniczna', 'files'), f('czesch', 'oferta', 'Część handlowa', 'files'), f('kwota', 'oferta', 'Kwota oferty', 'amount'), f('wspol', 'oferta', 'Współautorzy', 'people'),
    f('koszt', 'marza', 'Koszt', 'amount'), f('marza', 'marza', 'Marża (%)', 'number'), f('przyg', 'marza', 'Godziny przygotowania', 'number', { add: true }), f('wydatki', 'marza', 'Wydatki na przygotowanie', 'amount', { add: true }), f('kosztmvp', 'marza', 'Koszt warsztatów i MVP', 'amount', { add: true }),
    f('projekt', 'przekazanie', 'Projekt', 'text'), f('pm', 'przekazanie', 'Kierownik projektu', 'people'), f('przechodzi', 'przekazanie', 'Co przechodzi', 'long'), f('slowo', 'przekazanie', 'Wiadomość dla kierownika', 'long'),
    f('wymog', 'wymagania', 'Wymagania z dokumentów', 'long'), f('kontakt', 'klient', 'Osoba kontaktowa', 'text'),
    f('fkdostawca', 'faktura', 'Dostawca', 'text'), f('fknumer', 'faktura', 'Numer faktury', 'text'), f('fkkwota', 'faktura', 'Kwota netto faktury', 'amount'), f('fktermin', 'faktura', 'Termin płatności', 'date'), f('fkopis', 'faktura', 'Za co', 'long'),
    f('fkpodzial', 'faktura', 'Podział kosztu', 'long'), f('fkrodzaj', 'faktura', 'Kogo obciąża', 'choice', { opts: ['projekt', 'koszt firmy'] }), f('fkpm', 'faktura', 'Kierownicy projektów z podziału', 'people')
  ];
  // buttons of the form of an application that a process may hide while it runs
  const FORM_ACTS = [{ id: 'scope', name: 'Klient zmienił zakres', icon: 'diff', app: 'Sprzedaż' }, { id: 'stop', name: 'Zakończ bez oferty', icon: 'x-circle', app: 'Sprzedaż' }];
  const SERVICES = [
    { id: 'agent:streszczenie', hint: 'Czyta pliki klienta i wypisuje najważniejsze rzeczy i wymagania', kind: 'agent', icon: 'bot', name: 'Agent: streszczenie dokumentów', app: 'Agenci', reads: ['pliki'], writes: ['streszczenie', 'wymog'] },
    { id: 'agent:porownanie', hint: 'Szuka dostawców i zestawia ich w tabeli', kind: 'agent', icon: 'bot', name: 'Agent: porównanie dostawców', app: 'Agenci', reads: ['opis', 'wymog'], writes: ['partner'] },
    { id: 'flow:pdf', hint: 'Składa część techniczną i handlową w jeden dokument', kind: 'flow', icon: 'workflow', name: 'Flow: oferta do PDF', app: 'Flow Builder', reads: ['czesct', 'czesch'], writes: [] },
    { id: 'tool:wyslij', hint: 'Wysyła gotową ofertę na adres kontaktu', kind: 'tool', icon: 'send', name: 'Sprzedaż: wyślij ofertę do klienta', app: 'Sprzedaż', reads: ['czesct', 'czesch', 'kontakt'], writes: [] },
    { id: 'tool:odblokuj', hint: 'Pozwala wysłać ofertę, która czekała na zgodę', kind: 'tool', icon: 'key', name: 'Sprzedaż: odblokuj ofertę', app: 'Sprzedaż', reads: [], writes: [] },
    { id: 'tool:projekt', hint: 'Zakłada projekt na próbę, zanim powstanie oferta', kind: 'tool', icon: 'folder', name: 'Projekty: utwórz projekt MVP', app: 'Projekty', reads: ['temat', 'pion', 'zespolmvp'], writes: ['projektmvp'] },
    { id: 'llm:odpowiedz', hint: 'Pisze, streszcza albo wybiera według polecenia', kind: 'llm', icon: 'sparkles', name: 'Model językowy (LLM)', app: 'TentaFlow', reads: [], writes: [] }, { id: 'llm:dane', hint: 'Usuwa z tekstu dane osobowe, zanim trafi dalej', kind: 'llm', icon: 'shield', name: 'Filtr danych osobowych', app: 'TentaFlow', reads: [], writes: [] }, { id: 'llm:wektory', hint: 'Zamienia tekst na wektory do wyszukiwania', kind: 'llm', icon: 'database', name: 'Embeddingi', app: 'TentaFlow', reads: [], writes: [] },
    { id: 'tool:org', hint: 'Znajduje w strukturze osobę na stanowisku albo przełożonego', kind: 'tool', icon: 'sitemap', name: 'Struktura: znajdź osobę', app: 'TentaFlow', reads: [], writes: [] }, { id: 'tool:powiadom', hint: 'Wysyła wiadomość do wskazanych osób', kind: 'tool', icon: 'bell', name: 'Powiadomienie: Skrzynka i e-mail', app: 'TentaFlow', reads: [], writes: [] }, { id: 'tool:przypomnij', hint: 'Przypomina o zadaniu, które czeka', kind: 'tool', icon: 'bell', name: 'Powiadomienie: przypomnienie', app: 'TentaFlow', reads: [], writes: [] }, { id: 'tool:eskaluj', hint: 'Przekazuje zadanie przełożonemu w strukturze', kind: 'tool', icon: 'arrow-up', name: 'Struktura: przekaż wyżej', app: 'TentaFlow', reads: [], writes: [] },
    { id: 'tool:stan', hint: 'Zmienia stan oferty, na przykład na wysłana', kind: 'tool', icon: 'file-text', name: 'Sprzedaż: zmień stan oferty', app: 'Sprzedaż', reads: [], writes: [] },
    { id: 'tool:przekaz', hint: 'Tworzy projekt z wygranej szansy razem z dokumentami', kind: 'tool', icon: 'rocket', name: 'Projekty: utwórz projekt z szansy', app: 'Projekty', reads: ['projekt', 'pm', 'przechodzi'], writes: [] }
  ];
  const EVENTS = [['reczny', 'ktoś uruchamia proces ręcznie'], ['szansa', 'Sprzedaż: dodano szansę'], ['wygrana', 'Sprzedaż: szansa wygrana'], ['proces', 'uruchamia go inny proces'], ['zakres', 'Projekty: zmiana zakresu'], ['faktura', 'Rozliczenia: przyszła faktura kosztowa'], ['czas', 'o wyznaczonej porze'], ['wiadomosc', 'przyszła wiadomość']];
  // what comes with the event that starts a process, and what an application works out from a field a person fills in
  const EVENT_GIVES = { faktura: ['fkdostawca', 'fknumer', 'fkkwota', 'fktermin', 'fkopis'], szansa: ['firma', 'temat'], wygrana: ['firma', 'temat'] }, FROM_FIELD = { fkpodzial: ['fkrodzaj', 'fkpm'] };
  const KINDS = { start: ['Start', 'play'], end: ['Koniec', 'stop'], task: ['Zadanie człowieka', 'user'], service: ['Zadanie automatyczne', 'zap'], xor: ['Decyzja', 'git-branch'], and: ['Równolegle', 'plus'], timer: ['Czekaj', 'clock'], call: ['Wywołaj proces', 'workflow'],
    script: ['Obliczenie', 'code'], manual: ['Praca poza aplikacją', 'clipboard'], send: ['Wyślij wiadomość', 'mail'], receive: ['Czekaj na wiadomość', 'inbox'], sub: ['Podproces', 'layers'], or: ['Kilka z dróg', 'circle'], race: ['Co pierwsze', 'hourglass'],
    throw: ['Wyślij sygnał', 'audio'], catch: ['Czekaj na sygnał', 'audio'], goto: ['Przejdź do', 'forward'], land: ['Ciąg dalszy', 'enter'], bound: ['Na krawędzi kroku', 'clock'] };
  const BOUND = { timer: ['Termin', 'clock'], message: ['Wiadomość', 'mail'], error: ['Błąd', 'alert'], esc: ['Eskalacja', 'arrow-up'] }, END = { '': ['Koniec', 'stop'], error: ['Koniec z błędem', 'alert'], stop: ['Zatrzymaj wszystko', 'x-circle'] };
  // the name and the icon of a kind of step, with the variant it is in
  const kindOf = n => n.type === 'bound' ? ['Na krawędzi: ' + BOUND[n.kind][0].toLowerCase(), BOUND[n.kind][1]] : n.type === 'end' && n.kind ? END[n.kind] : n.type === 'start' && n.event === 'czas' ? ['Start o wyznaczonej porze', 'clock'] : n.type === 'start' && n.event === 'wiadomosc' ? ['Start po wiadomości', 'mail'] : (n.type === 'throw' || n.type === 'catch') && n.kind === 'message' ? [n.type === 'throw' ? 'Wyślij wiadomość' : 'Czekaj na wiadomość', 'mail'] : KINDS[n.type];
  const GATES = ['xor', 'or', 'race', 'and'], isGate = n => GATES.indexOf(n.type) >= 0, CARDS = ['task', 'service', 'call', 'script', 'manual', 'send', 'receive', 'sub'], noIn = n => n.type === 'start' || n.type === 'land' || n.type === 'bound', noOut = n => n.type === 'end' || n.type === 'goto';
  const SIZE = { start: [36, 36], end: [36, 36], timer: [36, 36], xor: [44, 44], and: [44, 44], task: [126, 66], service: [126, 60], call: [126, 60], script: [126, 60], manual: [126, 60], send: [126, 60], receive: [126, 60], sub: [126, 60], or: [44, 44], race: [44, 44], throw: [36, 36], catch: [36, 36], goto: [36, 36], land: [36, 36], bound: [26, 26] };

  // ----- Seed -----
  const head = (unitFrom, unit) => ({ how: 'head', unitFrom, unit: unit || '', type: '', role: '', person: '' });
  const rule = (how, o) => Object.assign({ how, unitFrom: 'fixed', unit: '', type: '', role: '', person: '', field: '' }, o);
  const who = (r, o) => Object.assign({ split: false, rule: r, steps: [], amount: 'kwota', many: 'first', notAuthor: false }, o);
  const due = (n, unit, o) => Object.assign({ kind: 'after', n, unit, field: 'termin', before: 2, remind: 1, escalate: 2, to: 'boss' }, o);
  const must = (...l) => l.map(x => ({ f: x, mode: 'must' })), may = (...l) => l.map(x => ({ f: x, mode: 'may' })), when = (x, cf, v) => ({ f: x, mode: 'if', cf, cv: v });
  const DONE = [{ id: 'gotowe', label: 'Gotowe', tone: 'ok', note: false }];
  function build(p, lanes, nodes, edges) {
    p.lanes = lanes.map((l, i) => ({ id: 'l' + (i + 1), name: l[0], h: l[1] })); p.nodes = {}; p.edges = {}; p.fields = p.fields || [];
    nodes.forEach(n => { const s = SIZE[n[1]]; p.nodes[n[0]] = Object.assign({ id: n[0], type: n[1], name: n[2], x: n[3] - s[0] / 2, y: n[4] - s[1] / 2 }, n[1] === 'task' ? { info: '', sees: [], form: [], out: clone(DONE), who: who(rule('starter')), due: due(2, 'd') } : {}, n[5]); });
    edges.forEach((e, i) => { p.edges['e' + (i + 1)] = Object.assign({ id: 'e' + (i + 1), from: e[0], to: e[1], name: '', val: '', def: false }, e[2]); });
    return stick(p);
  }
  // events sit on the lower edge of their step (side 't': on the upper one), side by side, so they never cover what the card says
  function stick(p) { const n = {}; vals(p.nodes).forEach(b => { if (b.type !== 'bound') return; const h = p.nodes[b.host]; if (!h) { delete p.nodes[b.id]; vals(p.edges).forEach(e => { if (e.from === b.id || e.to === b.id) delete p.edges[e.id]; }); return; } const s = SIZE[h.type], k = h.id + (b.side || 'b'), i = n[k] = (n[k] || 0) + 1; b.x = h.x + 8 + (i - 1) * 42; b.y = b.side === 't' ? h.y - 21 : h.y + s[1] - 5; }); return p; }
  // a new step of a given kind; the variant follows a colon: 'bound:timer', 'end:error', 'throw:message', 'start:czas'
  function fresh(what) {
    const [type, kind] = what.split(':'), names = { task: 'Nowe zadanie', service: 'Nowy automat', xor: 'Pytanie?', or: 'Które drogi?', race: 'Co pierwsze?', and: '', timer: 'Czekaj', call: 'Inny proces', end: kind === 'error' ? 'Błąd' : kind === 'stop' ? 'Przerwane' : 'Koniec', start: 'Start', script: 'Obliczenie', manual: 'Praca poza aplikacją', send: 'Wyślij wiadomość', receive: 'Czekaj na wiadomość', sub: 'Podproces', throw: kind === 'message' ? 'Wiadomość' : 'Sygnał', catch: kind === 'message' ? 'Wiadomość' : 'Sygnał', goto: 'Dalej tam', land: 'Dalej tu', bound: { timer: '1 dzień roboczy', message: 'Przyszła wiadomość', error: 'Błąd', esc: 'Eskalacja' }[kind] };
    return Object.assign({ type, name: names[type] }, type === 'task' ? { info: '', sees: [], form: [], out: clone(DONE), who: who(rule('head', { unitFrom: 'fixed' })), due: due(2, 'd') } : type === 'service' ? { ref: '', onErr: 'admin' } : type === 'xor' || type === 'or' ? { by: 'field', field: '' } : type === 'timer' ? { n: 1, unit: 'd' } : type === 'call' ? { proc: '' } : type === 'start' ? Object.assign({ event: kind || 'reczny' }, kind === 'czas' ? { at: 'codziennie', hour: '08:00' } : kind ? { msg: '' } : {}) : type === 'end' ? { kind: kind || '' } : type === 'script' ? { expr: '' } : type === 'manual' ? { info: '' } : type === 'send' || type === 'receive' ? { msg: '' } : type === 'throw' || type === 'catch' ? { kind: kind || 'signal', msg: '' } : type === 'goto' || type === 'land' ? { link: '' } : type === 'bound' ? Object.assign({ kind, stop: kind === 'error', msg: '' }, kind === 'timer' ? { n: 1, unit: 'd' } : {}) : type === 'sub' ? { inner: inner() } : {});
  }
  const inner = () => build({ fields: [] }, [['Podproces', 170]], [['s', 'start', 'Start', 80, 80, { event: 'proces' }], ['z1', 'manual', 'Nowy krok', 220, 80, { info: '' }], ['k', 'end', 'Koniec', 360, 80, { kind: '' }]], [['s', 'z1'], ['z1', 'k']]);
  function seed() {
    const kwal = build({ id: 'kwalifikacja', name: 'Kwalifikacja szansy', about: 'Od zapytania klienta do wysłanej oferty', app: 'Sprzedaż', rest: { author: { hide: [], when: { rozwiazanie: { src: 'step:techniczna', val: 'done' }, warsztaty: { src: 'step:mvp', val: 'done' } }, edit: [{ f: 'krok' }, { f: 'krokdata' }, { f: 'kontakt' }, { f: 'wartosc', w: { src: 'step:techniczna', val: '!done' } }], acts: { stop: { src: 'step:techniczna', val: '!done' } } }, others: { hide: ['marza'], when: { rozwiazanie: { src: 'step:techniczna', val: 'done' }, warsztaty: { src: 'step:mvp', val: 'done' } }, edit: [], acts: { stop: 'off' } } } },
      [['Sprzedaż', 250], ['Dyrektor handlowy', 110], ['Pion Q&R&D', 210], ['Eksperci', 190], ['Dyrektor pionu prowadzącego', 124]], [
        ['s', 'start', 'Nowa szansa', 78, 60, { event: 'szansa' }],
        ['rejestracja', 'task', 'Rejestracja zapytania', 190, 60, { info: 'Wpisz zapytanie i dołącz wszystko, co przysłał klient.', who: who(rule('starter')), sees: ['zapytanie', 'dokumenty', 'klient'], form: must('firma', 'temat', 'rodzaj', 'termin', 'opis', 'pliki').concat(may('wartosc', 'kontakt')), due: due(1, 'd') }],
        ['skrot', 'service', 'Streszczenie dokumentów', 190, 440, { ref: 'agent:streszczenie', onErr: 'skip' }],
        ['klasyfikacja', 'task', 'Klasyfikacja', 345, 440, { info: 'Ustal, czy wiemy na czym to zrobić, i wybierz pion, który poprowadzi sprawę.', who: who(head('fixed', 'qrd')), sees: ['biezaca', 'zapytanie', 'dokumenty', 'wymagania', 'klient'], form: must('sciezka').concat([when('pion', 'sciezka', '!Rekomendacja: nie składać'), when('eksperci', 'sciezka', '!Rekomendacja: nie składać'), when('powod', 'sciezka', 'Rekomendacja: nie składać')]), due: due(2, 'd') }],
        ['g1', 'xor', 'Która ścieżka?', 470, 440, { by: 'field', field: 'sciezka' }],
        ['wykonalnosc', 'task', 'Sprawdzenie wykonalności', 620, 440, { info: 'Sprawdź, czy da się to zrobić i na czym.', who: who(rule('role', { role: 'architekt', unit: 'qrd' })), sees: ['biezaca', 'zapytanie', 'dokumenty', 'wymagania'], form: must('wykonalne', 'ryzyka'), due: due(3, 'd') }],
        ['porownanie', 'task', 'Kupić, partner czy zrobić', 790, 520, { info: 'Porównaj trzy drogi i wybierz jedną.', who: who(rule('role', { role: 'analityk', unit: 'qrd' })), sees: ['biezaca', 'zapytanie', 'dokumenty', 'wymagania', 'rozwiazanie'], form: must('sposob').concat([when('partner', 'sposob', 'partner')], may('ryzyka')), due: due(3, 'd') }],
        ['dobor', 'task', 'Dobór rozwiązania', 620, 630, { info: 'Każdy ekspert opisuje swoją część: oprogramowanie, sprzęt, pracę i ryzyka.', who: who(rule('field', { field: 'eksperci' }), { many: 'all' }), sees: ['biezaca', 'zapytanie', 'dokumenty', 'klasyfikacja', 'rozwiazanie', 'wymagania'], form: may('soft', 'sprzet', 'partner').concat(must('praca', 'mvp'), [when('zespolmvp', 'mvp', '!nie')], may('ryzyka')), due: due(5, 'd') }],
        ['g2', 'xor', 'Warsztaty albo MVP?', 775, 630, { by: 'field', field: 'mvp' }],
        ['projmvp', 'service', 'Założenie projektu MVP', 935, 712, { ref: 'tool:projekt', onErr: 'admin' }],
        ['mvp', 'task', 'Warsztaty albo MVP', 1090, 630, { info: 'Przeprowadź i opisz, co z tego wynika dla rozwiązania.', who: who(rule('field', { field: 'zespolmvp' }), { many: 'all' }), sees: ['biezaca', 'zapytanie', 'dokumenty', 'rozwiazanie', 'warsztaty', 'wymagania'], form: must('wynikmvp').concat(may('przyg', 'kosztmvp')), due: due(10, 'd') }],
        ['techniczna', 'task', 'Decyzja techniczna', 775, 822, { info: 'Potwierdź, że to rozwiązanie da się dostarczyć. Zgoda odblokowuje ofertę.', who: who(head('case'), { notAuthor: true }), sees: ['biezaca', 'zapytanie', 'dokumenty', 'klasyfikacja', 'rozwiazanie', 'warsztaty', 'wymagania'], seesIf: { warsztaty: { src: 'step:mvp', val: 'done' } }, form: [{ f: 'praca', mode: 'read' }, { f: 'ryzyka', mode: 'read' }], out: [{ id: 'zgoda', label: 'Zgoda', tone: 'ok', note: false }, { id: 'zwrot', label: 'Do poprawy', tone: 'warn', note: true }, { id: 'rezygnacja', label: 'Nie składać', tone: 'bad', note: true }], due: due(2, 'd', { escalate: 1 }) }],
        ['g3', 'xor', 'Co dalej?', 935, 822, { by: 'out', field: 'techniczna' }],
        ['rezygnacja', 'task', 'Decyzja o rezygnacji', 620, 305, { info: 'Zdecyduj, czy naprawdę nie składamy oferty.', who: who(head('fixed', 'sprzedaz'), { notAuthor: true }), sees: ['zapytanie', 'dokumenty', 'klasyfikacja', 'klient'], form: [{ f: 'powod', mode: 'read' }], out: [{ id: 'nie', label: 'Nie składamy', tone: 'bad', note: true }, { id: 'tak', label: 'Składamy mimo to', tone: 'ok', note: true }], due: due(1, 'd') }],
        ['g4', 'xor', 'Rezygnujemy?', 345, 305, { by: 'out', field: 'rezygnacja' }], ['k1', 'end', 'Nie składamy', 200, 305],
        ['g5', 'xor', 'Rodzaj zapytania', 745, 180, { by: 'field', field: 'rodzaj' }],
        ['info', 'task', 'Odpowiedź informacyjna', 620, 180, { info: 'RFI kończy się odpowiedzią bez wiążącej ceny.', sees: ['zapytanie', 'dokumenty', 'rozwiazanie'], form: must('czesct'), due: due(2, 'd') }], ['k2', 'end', 'Odpowiedź wysłana', 480, 180],
        ['oferta', 'task', 'Przygotowanie oferty', 905, 180, { info: 'Złóż część techniczną i handlową w jedną ofertę.', who: who(rule('starter')), sees: ['biezaca', 'zapytanie', 'dokumenty', 'rozwiazanie', 'warsztaty', 'oferta', 'marza', 'wymagania', 'klient'], seesIf: { warsztaty: { src: 'step:mvp', val: 'done' } }, form: must('czesct', 'czesch', 'kwota', 'koszt').concat(may('wspol', 'przyg', 'wydatki')), due: due(0, 'd', { kind: 'field', field: 'termin', before: 3 }) }],
        ['zgoda', 'call', 'Zgoda na wysłanie', 1058, 180, { proc: 'zgoda-oferta' }], ['g6', 'xor', 'Jest zgoda?', 1200, 180, { by: 'out', field: 'zgoda' }],
        ['wysylka', 'service', 'Wysłanie oferty', 1058, 60, { ref: 'tool:wyslij', onErr: 'admin' }], ['k3', 'end', 'Oferta wysłana', 925, 60]
      ], [
        ['s', 'rejestracja'], ['rejestracja', 'skrot'], ['skrot', 'klasyfikacja'], ['klasyfikacja', 'g1'],
        ['g1', 'dobor', { name: 'mamy to', val: 'Wiemy na czym i mamy to' }], ['g1', 'porownanie', { name: 'nie mamy', val: 'Wiemy na czym, nie mamy' }], ['g1', 'wykonalnosc', { name: 'nie wiemy', val: 'Nie wiemy na czym', def: true }], ['g1', 'rezygnacja', { name: 'nie składać', val: 'Rekomendacja: nie składać' }],
        ['wykonalnosc', 'porownanie'], ['porownanie', 'dobor'], ['dobor', 'g2'], ['g2', 'mvp', { name: 'warsztaty', val: 'warsztaty' }], ['g2', 'projmvp', { name: 'MVP', val: 'MVP' }], ['projmvp', 'mvp'], ['mvp', 'dobor'], ['g2', 'techniczna', { name: 'nie trzeba', val: 'nie', def: true }], ['techniczna', 'g3'],
        ['g3', 'g5', { name: 'zgoda', val: 'zgoda' }], ['g3', 'dobor', { name: 'do poprawy', val: 'zwrot', def: true }], ['g3', 'rezygnacja', { name: 'nie składać', val: 'rezygnacja' }],
        ['rezygnacja', 'g4'], ['g4', 'k1', { name: 'tak', val: 'nie', def: true }], ['g4', 'klasyfikacja', { name: 'nie', val: 'tak' }],
        ['g5', 'info', { name: 'RFI', val: 'RFI' }], ['info', 'k2'], ['g5', 'oferta', { name: 'pozostałe', def: true }], ['oferta', 'zgoda'], ['zgoda', 'g6'], ['g6', 'wysylka', { name: 'tak', val: 'Zgoda' }], ['g6', 'oferta', { name: 'do poprawy', val: 'Zwrot', def: true }], ['wysylka', 'k3']
      ]);
    const zgoda = build({ id: 'zgoda-oferta', name: 'Zgoda na wysłanie oferty', about: 'Kto zgadza się na ofertę, zależy od kwoty', app: 'Sprzedaż' }, [['Zatwierdzający', 170], ['Skutek', 130]], [
      ['s', 'start', 'Oferta gotowa', 80, 85, { event: 'proces' }],
      ['decyzja', 'task', 'Zgoda na wysłanie', 240, 85, { info: 'Sprawdź kwotę, marżę i warunki. Zatwierdzasz dokładnie tę wersję oferty.', who: who(rule('boss'), { split: true, notAuthor: true, steps: [{ upTo: 100000, rule: rule('boss') }, { upTo: 500000, rule: head('fixed', 'sprzedaz') }, { upTo: null, rule: head('fixed', 'solutio') }] }), sees: ['zapytanie', 'rozwiazanie', 'oferta', 'marza', 'klient'], form: [{ f: 'kwota', mode: 'read' }, { f: 'marza', mode: 'read' }], out: [{ id: 'tak', label: 'Zgoda', tone: 'ok', note: false }, { id: 'nie', label: 'Do poprawy', tone: 'warn', note: true }], due: due(1, 'd', { escalate: 2 }) }],
      ['g', 'xor', 'Decyzja', 400, 85, { by: 'out', field: 'decyzja' }], ['odblokuj', 'service', 'Odblokowanie wysyłki', 540, 235, { ref: 'tool:odblokuj', onErr: 'admin' }], ['k1', 'end', 'Zgoda', 690, 235], ['k2', 'end', 'Zwrot', 540, 85]
    ], [['s', 'decyzja'], ['decyzja', 'g'], ['g', 'odblokuj', { name: 'zgoda', val: 'tak' }], ['g', 'k2', { name: 'do poprawy', val: 'nie', def: true }], ['odblokuj', 'k1']]);
    const zakres = build({ id: 'zmiana-zakresu', name: 'Zmiana zakresu projektu', about: 'Zgłoszenie zmiany i decyzja, kto za nią płaci', app: 'Projekty' }, [['Projekt', 140], ['Decyzja', 140]], [
      ['s', 'start', 'Zgłoszona zmiana', 80, 70, { event: 'zakres' }], ['opis', 'task', 'Wycena zmiany', 230, 70, { info: 'Opisz zmianę i podaj, ile dodatkowej pracy oznacza.', who: who(rule('role', { role: 'pm', unit: 'realizacja' })), sees: ['wymagania', 'rozwiazanie'], form: must('opis', 'praca'), due: due(2, 'd') }],
      ['ok', 'task', 'Zgoda na zmianę', 230, 210, { info: 'Zdecyduj, czy wchodzi do zakresu.', who: who(head('case'), { notAuthor: true }), sees: ['wymagania', 'rozwiazanie', 'oferta'], form: [{ f: 'praca', mode: 'read' }], out: [{ id: 'tak', label: 'Zgoda', tone: 'ok' }, { id: 'nie', label: 'Odmowa', tone: 'bad', note: true }], due: due(3, 'd') }], ['g', 'xor', 'Decyzja', 380, 210, { by: 'out', field: 'ok' }], ['k1', 'end', 'Zmiana przyjęta', 520, 210], ['k2', 'end', 'Bez zmian', 380, 70]
    ], [['s', 'opis'], ['opis', 'ok'], ['ok', 'g'], ['g', 'k1', { name: 'zgoda', val: 'tak' }], ['g', 'k2', { name: 'odmowa', val: 'nie', def: true }]]);
    const oddaj = build({ id: 'przekazanie', name: 'Przekazanie do projektu', about: 'Od wygranej szansy do projektu z kierownikiem', app: 'Sprzedaż' }, [['Handlowiec', 140], ['Kierownik projektu', 140]], [
      ['s', 'start', 'Szansa wygrana', 80, 70, { event: 'wygrana' }],
      ['przygotuj', 'task', 'Przygotowanie przekazania', 230, 70, { info: 'Wybierz projekt i kierownika, sprawdź, co przechodzi.', who: who(rule('starter')), sees: ['zapytanie', 'dokumenty', 'rozwiazanie', 'oferta', 'wymagania', 'klient', 'przekazanie'], form: must('projekt', 'pm', 'przechodzi').concat(may('slowo')), due: due(2, 'd') }],
      ['przyjecie', 'task', 'Przyjęcie projektu', 230, 210, { info: 'Sprawdź, czy masz wszystko, żeby zacząć. Jeśli nie, zwróć z listą braków.', who: who(rule('field', { field: 'pm' })), sees: ['dokumenty', 'wymagania', 'klient', 'przekazanie'], form: [{ f: 'projekt', mode: 'read' }, { f: 'przechodzi', mode: 'read' }], out: [{ id: 'tak', label: 'Przyjmuję projekt', tone: 'ok', note: false }, { id: 'nie', label: 'Zwracam z brakami', tone: 'warn', note: true }], due: due(2, 'd', { escalate: 1 }) }],
      ['g', 'xor', 'Przyjęty?', 400, 210, { by: 'out', field: 'przyjecie' }], ['utworz', 'service', 'Utworzenie projektu', 545, 210, { ref: 'tool:przekaz', onErr: 'admin' }], ['k1', 'end', 'Projekt przyjęty', 700, 210]
    ], [['s', 'przygotuj'], ['przygotuj', 'przyjecie'], ['przyjecie', 'g'], ['g', 'utworz', { name: 'tak', val: 'tak' }], ['g', 'przygotuj', { name: 'braki', val: 'nie', def: true }], ['utworz', 'k1']]);
    // made in the editor that was here before: reminders and escalation are steps, conditions are expressions
    const svc = (ref, ins, outs, check) => ({ ref, onErr: 'admin', adv: Object.assign({ limit: 300, in: ins || [], out: outs || [] }, check ? { check: 'expr', expr: check } : {}) }), tak = { info: '', who: who(rule('starter')), due: { kind: 'none', n: 1, unit: 'd', field: 'termin', before: 2, remind: 0, escalate: '', to: 'boss' } };
    const budzet = build({ id: 'akceptacja-budzetu', old: true, name: 'Akceptacja budżetu', about: 'Kalkulacja oferty, zgoda na kwotę i decyzja klienta', app: 'Sprzedaż', vars: '{"value": 0, "margin": 0, "approverLevel": "kierownik", "approverId": "", "decision": ""}' }, [['Handlowiec', 190], ['Automat', 300], ['Zatwierdzający', 220], ['Sprzedaż (system)', 200]], [
      ['s', 'start', 'Oferta do akceptacji', 74, 64, { event: 'reczny' }], ['m1', 'xor', '', 172, 64, { by: 'expr', field: '' }], ['w1', 'land', 'Nowa wersja', 172, 150, { link: 'nowa-wersja' }],
      ['kalk', 'task', 'Kalkulacja oferty', 300, 64, Object.assign({}, tak, { adv: { out: [['offerVersion', 'outputs.version']] } })], ['wniosek', 'task', 'Wniosek o akceptację', 480, 64, Object.assign({}, tak, { adv: { out: [['value', 'outputs.value'], ['margin', 'outputs.margin']] } })],
      ['prog', 'script', 'Próg roli', 480, 400, { expr: "(vars.margin < 0.25 || vars.value > 250000.0) ? 'dyrektor' : 'kierownik'", adv: { out: [['approverLevel', 'outputs.approverLevel']] } }], ['m2', 'xor', '', 622, 400, { by: 'expr', field: '' }], ['w2', 'land', 'Inny zatwierdzający', 622, 300, { link: 'inny-zatwierdzajacy' }],
      ['kto', 'service', 'Zatwierdzający ze struktury', 760, 400, svc('tool:org', [['authorId', 'vars.authorId'], ['level', 'vars.approverLevel']], [['approverId', 'outputs.approverId']], "outputs.approverId != ''")], ['powiadom', 'service', 'Powiadomienie', 760, 580, svc('tool:powiadom', [['approverId', 'vars.approverId']], [], "outputs.status == 'sent'")],
      ['decyzja', 'task', 'Akceptacja budżetu', 990, 580, { info: 'Sprawdź kwotę i marżę oferty.', sees: ['oferta', 'marza'], who: who(rule('person', { person: 'mk' })), due: tak.due, adv: { out: [['decision', 'outputs.decision'], ['decisionNote', 'outputs.note'], ['approvedBy', 'outputs.approverId']] } }],
      ['t1', 'bound', '1 dzień bez decyzji', 0, 0, { host: 'decyzja', kind: 'timer', side: 't', stop: false, n: 1, unit: 'd', msg: '' }], ['t2', 'bound', '3 dni bez decyzji', 0, 0, { host: 'decyzja', kind: 'timer', side: 't', stop: false, n: 3, unit: 'd', msg: '' }],
      ['przyp', 'service', 'Przypomnienie', 940, 260, svc('tool:przypomnij', [['approverId', 'vars.approverId']])], ['kp', 'end', 'Przypomniane', 1100, 260, { kind: '' }], ['esk', 'service', 'Eskalacja', 1160, 400, svc('tool:eskaluj', [['approverId', 'vars.approverId']])], ['ke', 'end', 'Przekazane', 1310, 400, { kind: '' }],
      ['sod', 'script', 'Rozdział obowiązków', 1180, 580, { expr: 'vars.approvedBy != vars.authorId' }], ['g', 'xor', 'Decyzja', 1330, 580, { by: 'expr', field: '' }],
      ['z1', 'goto', 'Nowa wersja', 1510, 580, { link: 'nowa-wersja' }], ['z2', 'goto', 'Inny zatwierdzający', 1510, 646, { link: 'inny-zatwierdzajacy' }],
      ['tak', 'service', 'Oferta zatwierdzona', 1610, 760, svc('tool:stan')], ['nie', 'service', 'Oferta odrzucona', 1610, 860, svc('tool:stan')], ['k2', 'end', 'Odrzucona', 1770, 860, { kind: '' }],
      ['wyslij', 'task', 'Wysyłka do klienta', 1770, 64, tak], ['klient', 'task', 'Decyzja klienta', 1930, 64, Object.assign({}, tak, { adv: { out: [['clientDecision', 'outputs.decision']] } })], ['k1', 'end', 'Oferta rozstrzygnięta', 2070, 64, { kind: '' }]
    ], [['s', 'm1'], ['w1', 'm1'], ['m1', 'kalk'], ['kalk', 'wniosek'], ['wniosek', 'prog'], ['prog', 'm2'], ['w2', 'm2'], ['m2', 'kto'], ['kto', 'powiadom'], ['powiadom', 'decyzja'], ['t1', 'przyp'], ['przyp', 'kp'], ['t2', 'esk'], ['esk', 'ke'], ['decyzja', 'sod'], ['sod', 'g'],
      ['g', 'z1', { name: 'zmiany', expr: "vars.decision == 'zmiany'" }], ['g', 'z2', { name: 'inna osoba', expr: "vars.decision == 'inny zatwierdzający'" }], ['g', 'tak', { name: 'zatwierdzona', expr: "vars.decision == 'zatwierdzona'" }], ['g', 'nie', { name: 'odrzucona', expr: "vars.decision == 'odrzucona'" }], ['tak', 'wyslij'], ['wyslij', 'klient'], ['klient', 'k1'], ['nie', 'k2']]);
    const P = {}; [kwal, zgoda, zakres, oddaj, budzet].forEach((p, i) => { const v = i + 1; P[p.id] = { id: p.id, draft: p, live: clone(p), versions: [{ n: 1, date: '2026-10-05', who: 'mk', note: 'Pierwsza wersja', def: clone(p) }] }; if (i === 0) { const old = P[p.id].versions[0].def; old.nodes.techniczna.who = who(head('fixed', 'qrd')); old.nodes.techniczna.due = due(5, 'd'); P[p.id].versions.push({ n: 2, date: '2026-11-16', who: 'mk', note: 'Decyzję techniczną podejmuje dyrektor pionu prowadzącego', def: clone(p) }); } return v; });
    const c = (id, proc, ver, title, author, at, since, o) => Object.assign({ id, proc, ver, title, author, at, since, day: '', person: null, vals: {}, log: [] }, o);
    return { defs: P, cases: [
      c('c-urzad', 'kwalifikacja', 2, 'UM Nadmorze - BMS budynków urzędu', 'fa', 'klasyfikacja', '2026-12-01T09:20', { deal: 'urzad-bms', vals: { firma: 'Urząd Miasta Nadmorze', temat: 'BMS budynków urzędu', rodzaj: 'RFP', termin: '2027-01-15', wartosc: 175000 }, log: [['2026-11-30T14:00', 'fa', 'Rejestracja zapytania'], ['2026-11-30T14:02', null, 'Streszczenie dokumentów']] }),
      c('c-ciep', 'kwalifikacja', 2, 'Ciepłownia Toruń - monitoring BMS', 'nw', 'techniczna', '2026-12-02T12:00', { deal: 'ciep-bms', vals: { firma: 'Ciepłownia Toruń', temat: 'Monitoring BMS', rodzaj: 'RFP', pion: 'biznes', praca: 34, ryzyka: 'Stare sterowniki bez Modbus', termin: '2027-01-29' }, log: [['2026-11-28T10:00', 'nw', 'Rejestracja zapytania'], ['2026-12-01T16:00', 'lb', 'Klasyfikacja: Wiemy na czym i mamy to'], ['2026-12-02T12:00', 'tk', 'Dobór rozwiązania']] }),
      c('c-term', 'zgoda-oferta', 1, 'Term-Bud - przegląd instalacji', 'ml', 'decyzja', '2026-12-02T13:40', { vals: { firma: 'Term-Bud', temat: 'Przegląd instalacji', rodzaj: 'WKR', kwota: 48000, koszt: 31000, marza: 35.4, termin: '2026-12-11' }, log: [['2026-12-02T13:40', 'ml', 'Oferta v1 przekazana do zgody']] })
    ], closed: [] };
  }
  let M; const load = () => { try { M = JSON.parse(localStorage.getItem(KEY)); } catch (e) { M = null; } if (!M || !M.defs) M = seed(); };
  const save = () => { try { localStorage.setItem(KEY, JSON.stringify(M)); } catch (e) { /* private mode: the state lasts for the page */ } };
  load();
  // another tab saved: this one takes the new state and tells the screen, so a later save here does not bring the old one back
  let heard = null;
  window.addEventListener('storage', e => { if (e.key !== KEY || !e.newValue) return; let n; try { n = JSON.parse(e.newValue); } catch (x) { return; } if (!n || !n.defs) return; const was = M; M = n; if (heard) heard(was); });

  // ----- Reading a definition -----
  const nodes = p => vals(p.nodes), edges = p => vals(p.edges), outE = (p, id) => edges(p).filter(e => e.from === id), inE = (p, id) => edges(p).filter(e => e.to === id);
  // a sub-process uses the fields of the process it is in
  const fields = p => FIELDS.concat(((p._root || p).fields || []).map(x => Object.assign({ group: '', own: true }, x))), field = (p, id) => fields(p).filter(x => x.id === id)[0] || null;
  const ends = id => M.defs[id] ? nodes(M.defs[id].live || M.defs[id].draft).filter(n => n.type === 'end').map(n => n.name) : [];
  // results a decision can be split by: the buttons of a task, the ends of a called process
  const outsOf = (p, n) => !n ? [] : n.type === 'task' ? n.out.map(x => [x.id, x.label]) : n.type === 'call' ? ends(n.proc).map(x => [x, x]) : [];
  const splitOpts = (p, n) => n.by === 'out' ? outsOf(p, p.nodes[n.field]) : ((field(p, n.field) || {}).opts || []).map(x => [x, x]);
  const live = id => M.defs[id].live, defOf = c => { const v = M.defs[c.proc] && M.defs[c.proc].versions.filter(x => x.n === c.ver)[0]; return v ? v.def : null; };
  const version = id => { const l = M.defs[id].versions; return l.length ? l[l.length - 1].n : 0; };

  // ----- Who -----
  // ctx: {author, vals, day, away}. Returns {list, person, trace, rule, step}
  function ruleText(p, S, r) { return r.how === 'starter' ? 'autor sprawy' : r.how === 'field' ? 'osoby wskazane w polu „' + ((field(p, r.field) || {}).name || '?') + '”' : O.ruleText(S, r).replace('jednostka wskazana w sprawie', 'pion prowadzący ze sprawy'); }
  function stepOf(w, v) { if (!has(v) || isNaN(+v)) return null; const n = +v; for (const s of w.steps) if (s.upTo === null || n <= s.upTo) return s; return w.steps[w.steps.length - 1]; }
  function resolve(p, n, ctx) {
    const S = O.asOf(ctx.day || O.TODAY), w = n.who, step = w.split ? stepOf(w, ctx.vals[w.amount]) : null, r = step ? step.rule : w.rule, day = ctx.day || O.TODAY, skip = ctx.away || [];
    const gone = id => skip.indexOf(id) >= 0 || O.isAway(id, day); let list = [], trace = [];
    if (w.split && !step) return { list: [], person: null, trace: [{ ok: false, text: `Brak kwoty w polu „${(field(p, w.amount) || {}).name || '?'}”, nie wiadomo, który próg wybrać` }], rule: r, step, gaps: [] };
    const gaps = []; if (r.how === 'starter' || r.how === 'field') {
      const l = r.how === 'starter' ? [ctx.author] : [].concat(ctx.vals[r.field] || []);
      if (!l.length) trace.push({ ok: false, text: 'W sprawie nie wskazano nikogo w polu „' + ((field(p, r.field) || {}).name || '?') + '”' });
      l.forEach(id => {
        if (r.how === 'field' && w.notAuthor && id === ctx.author) { trace.push({ ok: false, who: id, text: O.pname(id) + ' to autor sprawy' }); return; }
        if (!gone(id)) { list.push(id); trace.push({ ok: true, who: id, text: (r.how === 'starter' ? 'Autor sprawy: ' : 'Wskazana osoba: ') + O.pname(id) }); return; }
        trace.push({ ok: false, who: id, text: O.pname(id) + ' ma nieobecność' }); const mp = O.mainPos(S, id), x = mp && O.standIn(S, mp, day, 'approvals');
        if (x && skip.indexOf(x) < 0) { list.push(x); trace.push({ ok: true, who: x, text: 'Zastępstwo: ' + O.pname(x) }); } else gaps.push(id);
      });
    } else { const x = O.resolve(S, r, { author: ctx.author, caseUnit: ctx.vals.pion, day, away: skip, allowAuthor: !w.notAuthor }); trace = x.trace; list = x.list.length ? x.list : x.person ? [x.person] : []; if (x.list.length) trace.forEach(t => { if (!t.ok && t.who && gone(t.who)) gaps.push(t.who); }); }
    // nobody decides about their own case, whichever way the rule or a cover led to them
    if (w.notAuthor && list.indexOf(ctx.author) >= 0) { list = list.filter(id => id !== ctx.author); trace = trace.map(t => t.ok && t.who === ctx.author ? { ok: false, who: t.who, text: O.pname(t.who) + ' to autor sprawy' } : t); }
    // gaps: people the rule means who are away and have no cover; when everybody has a part to do, their place waits
    return { list: list.filter((x, i, a) => a.indexOf(x) === i), person: list[0] || null, trace, rule: r, step, gaps };
  }
  // when nobody answers in time: the superior of the person, or the process administrator
  const bossOf = (person, day, scope) => O.resolve(O.asOf(day || O.TODAY), { how: 'boss' }, { author: person, day, scope }).person;
  function escalate(n, person, day, author) { if (n.due.to !== 'boss') return null; const seen = {}; let x = person; while (x && !seen[x]) { seen[x] = 1; x = bossOf(x, day, 'escalations'); if (x && !(n.who.notAuthor && x === author)) return x; } return null; }
  // when the superior chooses who does it: the first superior of these people who is not one of them; otherwise the owner of processes.
  // nobody left = the task waits in the queue without a person
  const chooser = (list, day, skip) => { const no = list.concat(skip || []); return list.length ? list.map(id => bossOf(id, day, 'approvals')).concat(window.BPM.owner()).filter(id => id && no.indexOf(id) < 0)[0] || null : null; };
  // Who has a task of a case right now. t is the token: t.who = the person it was given to (null = nobody could take it), t.team = the group,
  // fixed once at the start of a task in which everybody does their part (null in it = a place waiting for a person)
  const NOBODY = { ok: false, text: 'Nad tymi osobami nie ma nikogo, kto mógłby wskazać wykonawcę' };
  function taskPeople(p, n, t, ctx) {
    if (n.who.many === 'all') { if (!t.team) { const r = resolve(p, n, ctx); t.team = r.list.concat(r.gaps.map(() => null)); if (!t.team.length) t.team = [null]; t.trace = r.trace; } const l = t.team.filter(id => !id || t.done.indexOf(id) < 0); return { list: t.team, trace: t.trace || [], person: t.team[0], left: l.filter(Boolean).concat(l.filter(id => !id)) }; }
    const given = t.who !== undefined, w = given ? { list: t.who ? [t.who] : [], trace: t.trace || [], person: t.who } : resolve(p, n, ctx);
    if (n.who.many === 'pick' && !given && w.list.length) { w.chooser = chooser(w.list, ctx.day, (ctx.away || []).concat(n.who.notAuthor ? ctx.author : [])); if (!w.chooser) { w.list = []; w.trace = w.trace.concat(NOBODY); } }
    return Object.assign(w, { left: w.list.slice() });
  }
  // gives the task, or one place in the group, to somebody else; nobody = the queue of tasks without a person
  function hand(n, t, from, to) { if (n.who.many !== 'all') t.who = to || null; else { const i = t.team.indexOf(from); t.team[i < 0 ? t.team.indexOf(null) : i] = to || null; } if (!to) t.trace = [{ ok: false, text: (from ? O.pname(from) : 'Ta osoba') + ' nie może tego zrobić i nie ma zastępstwa' }]; }
  // one result out of the answers of several people; the order in which they answered never matters
  const RANK = { ok: 0, warn: 1, bad: 2 }, sharp = (n, id) => { const i = n.out.findIndex(o => o.id === id); return i < 0 ? -1 : (RANK[n.out[i].tone] || 0) * 100 + i; };
  function verdict(n, outs) {
    const l = vals(outs), c = {}; l.forEach(x => { c[x] = (c[x] || 0) + 1; }); const top = Math.max(...vals(c));
    return (n.who.agree === 'most' ? Object.keys(c).filter(x => c[x] === top) : Object.keys(c)).sort((a, b) => sharp(n, b) - sharp(n, a))[0];
  }

  // ----- Deadlines: working time Mon-Fri 8-16 with Polish holidays -----
  const work = (iso, n, unit) => D.time.addWork(iso, n * (unit === 'h' ? 60 : 480), 'pl-8-16');
  function dueOf(n, v, since) {
    const d = n.due; if (!d || d.kind === 'none') return null;
    if (d.kind === 'after') return work(since || NOW, d.n, d.unit);
    if (!v[d.field]) return null; let day = v[d.field], left = d.before; while (left > 0) { day = O.addDays(day, -1); if (D.time.isWorkday(day)) left--; } return day + 'T16:00';
  }
  const unitWord = (n, u) => u === 'm' ? n + ' min' : u === 'k' ? n + (n === 1 ? ' dzień' : ' dni') : u === 'h' ? n + (n === 1 ? ' godzina' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? ' godziny' : ' godzin') : n + (n === 1 ? ' dzień roboczy' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? ' dni robocze' : ' dni roboczych');
  const dueText = (p, n) => { const d = n.due; return !d || d.kind === 'none' ? 'bez terminu' : d.kind === 'after' ? unitWord(d.n, d.unit) : unitWord(d.before, 'd') + ' przed: ' + ((field(p, d.field) || {}).name || '?'); };

  // ----- Conditions -----
  const has = v => !(v === undefined || v === null || v === '' || (Array.isArray(v) && !v.length));
  const match = (v, want) => want[0] === '!' ? has(v) && String(v) !== want.slice(1) : String(v) === want;
  const active = (x, v) => x.mode !== 'if' || match(v[x.cf], x.cv || '');
  // the form of the application: whether a condition holds, what a task shows, what people without a task see and may press
  const holds = (w, v, done) => { if (!w) return true; const [k, id] = w.src.split(':'); return k === 'step' ? ((done || []).indexOf(id) >= 0) === (w.val !== '!done') : !!id && !!w.val && match(v[id], w.val); };
  const shown = (n, v, done) => n.sees.filter(g => holds((n.seesIf || {})[g], v, done));
  const REST = [['author', 'Autor sprawy'], ['others', 'Pozostali']], restOf = (p, me) => Object.assign({ hide: [], when: {}, edit: [], acts: {} }, (p.rest || {})[me]), restShown = (p, me, v, done) => { const r = restOf(p, me); return GROUPS.map(g => g.id).filter(g => r.hide.indexOf(g) < 0 && holds(r.when[g], v, done)); };
  const editable = (p, me, v, done) => restOf(p, me).edit.filter(x => holds(x.w, v, done)).map(x => x.f);
  const actOn = (p, me, id, v, done) => { const a = restOf(p, me).acts[id]; return a !== 'off' && holds(a, v, done); };
  const whenText = (p, w) => { const [k, id] = w.src.split(':'), x = k === 'step' ? p.nodes[id] : field(p, id); return !x || !w.val ? 'warunek niedokończony' : k === 'step' ? `${w.val === '!done' ? 'przed krokiem' : 'po kroku'} „${x.name}”` : `${x.name}${w.val[0] === '!' ? ' inne niż' : ':'} ${w.val.replace(/^!/, '')}`; };
  // groups a process works with at all
  const groupsOf = p => { const l = nodes(p).filter(n => n.type === 'task').reduce((a, n) => a.concat(n.sees, n.form.map(x => (field(p, x.f) || {}).group)), []); return GROUPS.filter(g => l.indexOf(g.id) >= 0 || (g.live && g.app === p.app) || REST.some(w => restOf(p, w[0]).edit.some(x => (field(p, x.f) || {}).group === g.id))); };
  // steps a case may come to when it goes the way of one value of a field; without = as if this step were not there.
  // A value that only leads back to its own decision (workshops, then the same question again) holds for the first time round.
  function reach(p, fid, value, without) {
    const at = n => n.type === 'xor' && n.by === 'field' && n.field === fid, fit = n => { const es = outE(p, n.id), l = es.filter(e => !e.def && e.val && match(value, e.val)); return l.length ? l : es.filter(e => e.def); };
    const on = (id, ways) => ways(p.nodes[id]).map(e => e.to).concat(nodes(p).filter(b => b.type === 'bound' && b.host === id).map(b => b.id), p.nodes[id].type === 'goto' ? landOf(p, p.nodes[id]).map(b => b.id) : []), all = n => outE(p, n.id);
    const ends2 = g => { const q = fit(g).map(e => e.to), seen = {}; while (q.length) { const id = q.pop(); if (seen[id]) continue; seen[id] = 1; if (p.nodes[id].type === 'end') return true; q.push(...on(id, n => at(n) ? fit(n) : all(n))); } return false; }, round = nodes(p).filter(at).filter(g => !ends2(g)).length > 0;
    const out = {}, seen = {}, q = nodes(p).filter(n => n.type === 'start').map(n => [n.id, false]); while (q.length) { const [id, been] = q.pop(), k = id + been; if (seen[k] || id === without) continue; seen[k] = out[id] = 1; const n = p.nodes[id], g = fid && at(n); on(id, () => g && !(been && round) ? fit(n) : all(n)).forEach(x => q.push([x, been || !!g])); } return out;
  }
  const missing = (p, n, v) => n.form.filter(x => (x.mode === 'must' || (x.mode === 'if' && active(x, v))) && !has(v[x.f])).map(x => field(p, x.f)).filter(Boolean);
  const pick = (p, n, v, res) => { const out = outE(p, n.id), want = n.by === 'out' ? res[n.field] : v[n.field]; return out.filter(e => e.val && has(want) && match(want, e.val))[0] || out.filter(e => e.def)[0] || null; };

  // ----- Checks before publishing -----
  function problems(p, part) {
    const S = O.M.live, out = [], add = (tone, id, text, fix) => out.push({ tone, id, text, fix }), nm = n => '„' + (n.name || kindOf(n)[0]) + '”';
    const starts = nodes(p).filter(n => n.type === 'start'); if (!starts.length) add('bad', null, 'Brakuje startu.', 'start'); if (starts.length > 1) add('bad', starts[1].id, 'Proces ma więcej niż jeden start.');
    if (!nodes(p).some(n => n.type === 'end')) add('bad', null, 'Brakuje końca.', 'end');
    const seen = {}; const go = id => { if (seen[id]) return; seen[id] = 1; outE(p, id).forEach(e => go(e.to)); nodes(p).forEach(b => { if (b.type === 'bound' && b.host === id) go(b.id); }); if (p.nodes[id].type === 'goto') landOf(p, p.nodes[id]).forEach(b => go(b.id)); }; starts.forEach(n => go(n.id));
    const badRule = r => r.how === 'field' ? (field(p, r.field) ? '' : 'nie wskazano pola z osobami') : r.how === 'person' ? (r.person ? '' : 'nie wskazano osoby') : r.how === 'role' && !S.roles[r.role] ? 'nie wskazano roli' : (r.how === 'head' || r.how === 'role') && r.unitFrom === 'fixed' && !S.units[r.unit] ? 'jednostki z reguły nie ma w strukturze' : '';
    const top = p._root || p, badWhen = w => { const [k, id] = w.src.split(':'); return !id || !w.val || !(k === 'step' ? top.nodes[id] : field(p, id)); };
    if (!part) REST.forEach(([me, who2]) => {
      const r = restOf(p, me), t = `${who2} bez zadania: `; Object.keys(r.when).concat(Object.keys(r.acts).filter(a => r.acts[a] !== 'off')).forEach(k => { if (badWhen(r.when[k] || r.acts[k])) add('bad', null, `${t}„${(GROUPS.concat(FORM_ACTS).filter(x => x.id === k)[0] || {}).name}” ma niedokończony warunek.`, 'formatka:' + me); });
      r.edit.forEach(x => { const f = field(p, x.f); if (!f) add('bad', null, `${t}pole „${x.f}” już nie istnieje.`, 'formatka:' + me); else if (x.w && badWhen(x.w)) add('bad', null, `${t}pole „${f.name}” ma niedokończony warunek.`, 'formatka:' + me); else if (r.hide.indexOf(f.group) >= 0) add('bad', null, `${t}pole „${f.name}” można zmieniać, ale jego sekcja jest ukryta.`, 'formatka:' + me); });
    });
    nodes(p).forEach(n => {
      if (n.type !== 'start' && !seen[n.id]) add('bad', n.id, n.type === 'land' ? `Do miejsca ${nm(n)} nic nie przechodzi.` : `Do kroku ${nm(n)} nic nie prowadzi.`);
      if (!noOut(n) && !outE(p, n.id).length) add('bad', n.id, `Krok ${nm(n)} nie ma dalszego ciągu.`);
      if (!isGate(n) && outE(p, n.id).length > 1) add('bad', n.id, `Z kroku ${nm(n)} wychodzi kilka strzałek. Wstaw decyzję albo rozdzielenie równoległe.`);
      if (n.type === 'task') {
        (n.who.split ? n.who.steps.map(s => s.rule) : [n.who.rule]).forEach(r => { const b = badRule(r); if (b) add('bad', n.id, `${nm(n)}: ${b}.`, 'kto'); else if (r.how === 'person') add('warn', n.id, `${nm(n)}: wpisana jest konkretna osoba (${O.pname(r.person)}). Po jej odejściu trzeba zmienić proces.`, 'kto'); });
        if (n.who.split) n.who.steps.forEach((s, i, a) => { if (s.upTo !== null && (!(s.upTo > 0) || (i && s.upTo <= a[i - 1].upTo))) add('bad', n.id, `${nm(n)}: progi kwotowe muszą rosnąć.`, 'kto'); });
        if (n.who.notAuthor && (n.who.split ? n.who.steps.map(s => s.rule) : [n.who.rule]).some(r => r.how === 'starter')) add('bad', n.id, `${nm(n)}: robi to autor sprawy, a jednocześnie autor jest wykluczony.`, 'kto');
        if (!n.out.length) add('bad', n.id, `${nm(n)}: brakuje przycisku kończącego zadanie.`, 'form');
        n.form.forEach(x => { if (!field(p, x.f)) add('bad', n.id, `${nm(n)}: pole „${x.f}” już nie istnieje.`, 'form'); });
        Object.keys(n.seesIf || {}).forEach(g => { if (n.sees.indexOf(g) >= 0 && badWhen(n.seesIf[g])) add('bad', n.id, `${nm(n)}: sekcja „${GROUPS.filter(x => x.id === g)[0].name}” ma niedokończony warunek.`, 'widzi'); });
        const nx = outE(p, n.id)[0], g = nx && p.nodes[nx.to]; if (n.out.length > 1 && !nodes(p).some(q => (q.type === 'xor' || q.type === 'or') && q.by === 'out' && q.field === n.id)) add('warn', n.id, `${nm(n)} ma kilka przycisków, ale żadna decyzja z nich nie korzysta.`, g && g.type === 'xor' ? 'gate:' + g.id : 'form');
      }
      if (n.type === 'service' && !SERVICES.some(s => s.id === n.ref)) add('bad', n.id, `${nm(n)}: nie wybrano, co ma się wykonać.`);
      if (n.type === 'call' && !(M.defs[n.proc] && M.defs[n.proc].live)) add('bad', n.id, `${nm(n)}: nie wybrano opublikowanego procesu.`);
      if (n.type === 'script' && !n.expr) add('bad', n.id, `${nm(n)}: nie wpisano, co policzyć.`);
      if (n.type === 'start' && n.event === 'wiadomosc' && !n.msg) add('bad', n.id, `${nm(n)}: nie wpisano, która wiadomość uruchamia proces.`);
      if ((['send', 'receive', 'throw', 'catch'].indexOf(n.type) >= 0 || (n.type === 'bound' && n.kind !== 'timer' && n.kind !== 'error')) && !n.msg) add('bad', n.id, `${nm(n)}: nie wpisano nazwy ${n.kind === 'signal' ? 'sygnału' : n.kind === 'esc' ? 'eskalacji' : 'wiadomości'}.`);
      if (n.type === 'goto' && !landOf(p, n).length) add('bad', n.id, `${nm(n)}: nie wybrano, dokąd przejść.`);
      if (n.type === 'race') outE(p, n.id).forEach(e => { if (['timer', 'catch', 'receive'].indexOf(p.nodes[e.to].type) < 0) add('bad', n.id, `${nm(n)}: droga do „${p.nodes[e.to].name}” musi zaczynać się od czekania na coś.`); });
      if (n.type === 'sub') { const l = problems(Object.defineProperty(n.inner, '_root', { value: p._root || p, configurable: true, writable: true }), true); ['bad', 'warn'].forEach(t => { const k = l.filter(x => x.tone === t); if (k.length) add(t, n.id, `${nm(n)}, w środku: ${k[0].text}${k.length > 1 ? ` I jeszcze ${k.length - 1}.` : ''}`); }); }
      if ((n.type === 'xor' || n.type === 'or') && n.by === 'expr' && outE(p, n.id).length > 1) outE(p, n.id).forEach(e => { if (!e.expr && !e.def) add('bad', n.id, `${nm(n)}: strzałka do „${p.nodes[e.to].name}” nie ma wyrażenia.`); });
      if ((n.type === 'xor' || n.type === 'or') && n.by !== 'expr' && outE(p, n.id).length > 1) {
        const o = splitOpts(p, n), es = outE(p, n.id); if (!n.field || (n.by === 'out' ? !p.nodes[n.field] : !field(p, n.field))) add('bad', n.id, `${nm(n)}: nie wskazano, od czego zależy droga.`);
        else { es.forEach(e => { if (!e.val && !e.def) add('bad', n.id, `${nm(n)}: strzałka do „${p.nodes[e.to].name}” nie ma warunku.`); else if (e.val && o.length && !o.some(x => x[0] === e.val.replace(/^!/, ''))) add('bad', n.id, `${nm(n)}: warunek „${e.val.replace(/^!/, '')}” już nie istnieje.`); });
          const none = o.filter(x => !es.some(e => e.def || (e.val && match(x[0], e.val)))); if (none.length) add('bad', n.id, `${nm(n)}: brak drogi dla: ${none.map(x => x[1]).join(', ')}.`); }
      }
    });
    if (part) return out;
    window.BPM.offWhy(p).forEach(x => add('bad', x.id, x.text)); stuckJoins(p).forEach(id => add('warn', id, `${nm(p.nodes[id])}: może czekać bez końca, bo nie zawsze ruszają wszystkie drogi, które tu dochodzą.`));
    // a field nobody fills in before it is needed
    const uses = nodes(p).filter(n => n.type === 'task').reduce((a, n) => a.concat((n.who.split ? n.who.steps.map(s => s.rule).concat({ how: 'field', field: n.who.amount }) : [n.who.rule]).map(r => [n, r.how === 'field' ? r.field : (r.how === 'head' || r.how === 'role') && r.unitFrom === 'case' ? 'pion' : null])), []).filter(x => x[1]);
    const trig = starts[0] && starts[0].event, given = (EVENT_GIVES[trig] || []).concat(...nodes(p).filter(t => t.type === 'task').map(t => t.form.filter(x => x.mode !== 'read').map(x => FROM_FIELD[x.f] || [])).reduce((a, l) => a.concat(l), []));
    if (trig !== 'proces' && trig !== 'zakres') uses.forEach(([n, id]) => { if (given.indexOf(id) < 0 && !nodes(p).some(t => t.type === 'task' && t.form.some(x => x.f === id && x.mode !== 'read'))) add('bad', n.id, `${nm(n)}: „${(field(p, id) || {}).name || id}” decyduje, kto dostanie zadanie, ale nikt tego pola nie uzupełnia.`, 'kto'); });
    return out;
  }

  // Walks through every way a case may go and returns the joins at which it can stop for good
  const landOf = (p, n) => n.link ? nodes(p).filter(x => x.type === 'land' && x.link === n.link) : [];
  function stuckJoins(p) {
    if (!nodes(p).some(n => n.type === 'and' && inE(p, n.id).length > 1)) return []; const start = nodes(p).filter(n => n.type === 'start')[0], bad = {}, seen = {}; if (!start) return [];
    const enter2 = (s, id, deep) => { const n = p.nodes[id]; if (!n || deep > 30) return []; if (n.type === 'end') return [s]; if (n.type === 'goto') return landOf(p, n).reduce((a, x) => a.concat(outE(p, x.id).reduce((b, e) => b.concat(enter2(s, e.to, deep + 1)), [])), []); if (n.type === 'xor' || n.type === 'or' || n.type === 'race') return outE(p, id).reduce((a, e) => a.concat(enter2(s, e.to, deep + 1)), []);
      if (n.type === 'and') { const j = Object.assign({}, s.j), c = (j[id] || 0) + 1; if (c < inE(p, id).length) { j[id] = c; return [{ t: s.t, j }]; } delete j[id]; return outE(p, id).reduce((l, e) => l.reduce((a, q) => a.concat(enter2(q, e.to, deep + 1)), []), [{ t: s.t, j }]); } return [{ t: s.t.concat(id).sort(), j: s.j }]; };
    const queue = [{ t: [start.id], j: {} }]; let left = 4000; while (queue.length && left--) { const s = queue.pop(), k = JSON.stringify([s.t, Object.keys(s.j).sort().map(x => [x, s.j[x]])]); if (seen[k]) continue; seen[k] = 1; if (!s.t.length) { Object.keys(s.j).forEach(id => { bad[id] = 1; }); continue; } const e = outE(p, s.t[0])[0]; if (e) enter2({ t: s.t.slice(1), j: s.j }, e.to, 0).forEach(q => queue.push(q)); }
    return Object.keys(bad);
  }

  // ----- What changed, in words -----
  function diff(p, a, b) {
    const out = [], S = O.M.live, w = (q, n) => n.who.split ? 'progi: ' + n.who.steps.map(s => (s.upTo === null ? 'powyżej' : 'do ' + D.fmt.int(s.upTo) + ' zł') + ' ' + ruleText(q, S, s.rule)).join(', ') : ruleText(q, S, n.who.rule), j = JSON.stringify;
    if (a.name !== b.name) out.push({ text: `Nazwa procesu: ${a.name} → ${b.name}` });
    nodes(b).forEach(n => { const o = a.nodes[n.id]; if (!o) { out.push({ id: n.id, tone: 'ok', text: `Nowy krok: ${n.name || kindOf(n)[0]}` }); return; }
      if (o.name !== n.name) out.push({ id: n.id, text: `Nazwa kroku: ${o.name} → ${n.name}` });
      if (n.type === 'task') { const t = '„' + n.name + '”, '; if (j(o.who) !== j(n.who)) out.push({ id: n.id, text: w(a, o) === w(b, n) ? `${t}kto: zmienione zasady wyboru osoby` : `${t}kto: ${w(a, o)} → ${w(b, n)}` }); if (j(o.sees) !== j(n.sees) || j(o.seesIf || {}) !== j(n.seesIf || {})) out.push({ id: n.id, text: `${t}zmienione, co widzi` }); if (j(o.form) !== j(n.form) || j(o.out) !== j(n.out)) out.push({ id: n.id, text: `${t}zmieniony formularz` }); if (j(o.due) !== j(n.due)) out.push({ id: n.id, text: dueText(a, o) === dueText(b, n) ? `${t}zmienione przypomnienie albo eskalacja` : `${t}termin: ${dueText(a, o)} → ${dueText(b, n)}` }); if (o.info !== n.info) out.push({ id: n.id, text: `${t}zmieniona instrukcja` }); }
      else { const c = x => j(Object.assign({}, x, { x: 0, y: 0, name: '' })); if (c(o) !== c(n)) out.push({ id: n.id, text: `Zmienione ustawienia: ${n.name || kindOf(n)[0]}` }); } });
    nodes(a).forEach(n => { if (!b.nodes[n.id]) out.push({ tone: 'bad', text: `Usunięty krok: ${n.name || kindOf(n)[0]}` }); });
    const ek = q => { const m = {}; edges(q).forEach(e => { m[e.from + '>' + e.to] = e; }); return m; }, ea = ek(a), eb = ek(b), ends2 = (q, e) => `${(q.nodes[e.from] || {}).name || '?'} → ${(q.nodes[e.to] || {}).name || '?'}`;
    Object.keys(eb).forEach(k => { if (!ea[k]) out.push({ id: eb[k].from, tone: 'ok', text: 'Nowa strzałka: ' + ends2(b, eb[k]) }); else if (ea[k].val !== eb[k].val || ea[k].def !== eb[k].def || ea[k].name !== eb[k].name) out.push({ id: eb[k].from, text: 'Zmieniony warunek: ' + ends2(b, eb[k]) }); }); Object.keys(ea).forEach(k => { if (!eb[k] && b.nodes[ea[k].from] && b.nodes[ea[k].to]) out.push({ tone: 'bad', text: 'Usunięta strzałka: ' + ends2(a, ea[k]) }); });
    if (j((a.fields || [])) !== j((b.fields || []))) out.push({ text: 'Zmienione pola własne procesu' }); REST.forEach(([me, t]) => { if (j(restOf(a, me)) !== j(restOf(b, me))) out.push({ text: `${t} bez zadania: zmienione, co widzi i może zmieniać` }); }); if (j(a.lanes) !== j(b.lanes)) out.push({ text: 'Zmienione tory' });
    return out;
  }
  function publish(id, note, who2) { const d = M.defs[id]; d.live = clone(d.draft); d.versions.push({ n: version(id) + 1, date: O.TODAY, who: who2, note, def: clone(d.draft) }); save(); }
  // What an older process keeps as separate steps although the task has a setting for it: a reminder and an escalation drawn as timers
  // on the edge of the task, and buttons hidden in an expression. Returns what can be moved; apply(p) does it.
  function legacy(p) {
    const out = []; nodes(p).filter(n => n.type === 'task').forEach(n => {
      const chain = nodes(p).filter(b => b.type === 'bound' && b.host === n.id && b.kind === 'timer' && !b.stop && b.unit === 'd').map(b => { const s = outE(p, b.id).map(e => p.nodes[e.to])[0], k = s && outE(p, s.id).map(e => p.nodes[e.to])[0]; return s && s.type === 'service' && k && k.type === 'end' ? { b, s, k } : null; }).filter(Boolean), rem = chain.filter(x => /przypomnij/.test(x.s.ref))[0], up2 = chain.filter(x => /eskaluj/.test(x.s.ref))[0];
      if (rem || up2) { const base = rem ? rem.b.n + 1 : Math.max(1, up2.b.n - 1), d = { kind: 'after', n: base, unit: 'd', remind: rem ? 1 : 0, escalate: up2 ? Math.max(0, up2.b.n - base) : '' };
        out.push({ id: n.id, title: `„${n.name}”: ${[rem && 'przypomnienie', up2 && 'eskalacja'].filter(Boolean).join(' i ')}`, was: `${[rem, up2].filter(Boolean).length * 3} elementów na diagramie`, now: `Do kiedy: ${unitWord(d.n, 'd')}${rem ? ', przypomnienie dzień wcześniej' : ''}${up2 ? ', potem przekaż wyżej' : ''}`, apply: q => { Object.assign(q.nodes[n.id].due, d); [rem, up2].filter(Boolean).forEach(x => [x.b.id, x.s.id, x.k.id].forEach(id => { delete q.nodes[id]; edges(q).forEach(e => { if (e.from === id || e.to === id) delete q.edges[e.id]; }); })); } }); }
      const v = ((n.adv || {}).out || []).filter(x => /^outputs\.decision$/.test(x[1]))[0], g = v && nodes(p).filter(x => x.type === 'xor' && x.by === 'expr' && outE(p, x.id).length > 1 && outE(p, x.id).every(e => (e.expr || '').indexOf('vars.' + v[0] + ' ==') === 0))[0];
      if (g) { const ways = outE(p, g.id).map(e => [e.id, (/'([^']+)'/.exec(e.expr) || [])[1] || e.name]), tone = t => /odrzuc|odmow|nie /.test(t) ? 'bad' : /zgod|zatwierdzona|tak/.test(t) ? 'ok' : 'warn'; out.push({ id: n.id, title: `„${n.name}”: przyciski`, was: 'wyrażenia na strzałkach decyzji', now: 'Co uzupełnia: ' + ways.map(w => w[1]).join(', '), apply: q => { q.nodes[n.id].out = ways.slice().sort((a, b) => 'ok warn bad'.indexOf(tone(a[1])) - 'ok warn bad'.indexOf(tone(b[1]))).map(w => ({ id: 'p' + w[0], label: w[1][0].toUpperCase() + w[1].slice(1), tone: tone(w[1]), note: tone(w[1]) !== 'ok' })); q.nodes[g.id].by = 'out'; q.nodes[g.id].field = n.id; ways.forEach(w => { q.edges[w[0]].val = 'p' + w[0]; delete q.edges[w[0]].expr; }); } }); }
    }); return out;
  }
  const changed = id => { const d = M.defs[id], strip = p => JSON.stringify(p); return !d.live || strip(d.live) !== strip(d.draft); };
  // the ready process an application brings with it; the owner of processes may change it like any other
  function invoiceProcess() {
    return build({ id: 'akceptacja-faktury', name: 'Akceptacja faktury', about: 'Podział kosztu, potwierdzenie w projektach i zgoda na zapłatę', app: 'Rozliczenia' }, [['Księgowość', 140], ['Projekty', 140], ['Zatwierdzający', 140]], [
      ['s', 'start', 'Przyszła faktura', 80, 70, { event: 'faktura' }],
      ['opis', 'task', 'Podział kosztu', 220, 70, { info: 'Sprawdź, co odczytaliśmy z faktury, i wskaż, kogo obciąża.', who: who(rule('role', { role: 'ksiegowa', unit: 'finanse' })), sees: ['faktura'], form: must('fkpodzial').concat(may('fkopis')), due: due(1, 'd') }],
      ['g0', 'xor', 'Są projekty?', 370, 70, { by: 'field', field: 'fkrodzaj' }],
      ['potw', 'task', 'Potwierdzenie kosztu', 370, 210, { info: 'Potwierdź, że to koszt Twojego projektu.', who: who(rule('field', { field: 'fkpm' }), { many: 'all' }), sees: ['faktura'], form: [{ f: 'fkkwota', mode: 'read' }], out: [{ id: 'tak', label: 'To nasz koszt', tone: 'ok', note: false }, { id: 'nie', label: 'Podział do poprawy', tone: 'warn', note: true }], due: due(2, 'd') }],
      ['g1', 'xor', 'Potwierdzony?', 520, 210, { by: 'out', field: 'potw' }],
      ['zgoda', 'task', 'Zgoda na zapłatę', 520, 350, { info: 'Sprawdź kwotę i podział.', who: who(head('fixed', 'finanse'), { split: true, amount: 'fkkwota', steps: [{ upTo: 10000, rule: head('fixed', 'finanse') }, { upTo: null, rule: head('fixed', 'solutio') }] }), sees: ['faktura'], form: [{ f: 'fkkwota', mode: 'read' }], out: [{ id: 'tak', label: 'Zgoda na zapłatę', tone: 'ok', note: false }, { id: 'nie', label: 'Odrzucam', tone: 'bad', note: true }], due: due(2, 'd') }],
      ['g2', 'xor', 'Decyzja', 670, 350, { by: 'out', field: 'zgoda' }], ['k1', 'end', 'Do zapłaty', 800, 350], ['k2', 'end', 'Odrzucona', 670, 210]
    ], [['s', 'opis'], ['opis', 'g0'], ['g0', 'potw', { name: 'tak', val: 'projekt' }], ['g0', 'zgoda', { name: 'nie', val: 'koszt firmy', def: true }], ['potw', 'g1'], ['g1', 'zgoda', { name: 'tak', val: 'tak' }], ['g1', 'opis', { name: 'do poprawy', val: 'nie', def: true }], ['zgoda', 'g2'], ['g2', 'k1', { name: 'zgoda', val: 'tak' }], ['g2', 'k2', { name: 'odrzucona', val: 'nie', def: true }]]);
  }
  function blank(name, app) { return build({ id: '', name, about: '', app }, [['Kto wykonuje', 160], ['Kto zatwierdza', 160]], [['s', 'start', 'Start', 80, 80, { event: 'reczny' }], ['z1', 'task', 'Nowe zadanie', 230, 80, { who: who(rule('head', { unitFrom: 'fixed' })) }], ['k', 'end', 'Koniec', 380, 80]], [['s', 'z1'], ['z1', 'k']]); }

  // ----- Running a case: a token stands on a node until somebody finishes it -----
  // R: {p, author, vals, res, tokens: [{id, node, since, done: [person]}], log, day, ended}
  function startRun(p, c) { const s = nodes(p).filter(n => n.type === 'start')[0], R = { p, author: c.author, vals: clone(c.vals), res: {}, tokens: [], log: [], now: NOW, joins: {}, parts: {}, ended: [], n: 0 }; if (s) { R.log.push({ at: R.now, node: s.id, text: s.name || 'Start' }); follow(R, s.id); } return R; }
  function enter(R, id) {
    const n = R.p.nodes[id]; if (!n || ++R.guard > 60) return;
    if (n.type === 'end') { R.ended.push(n.name); R.log.push({ at: R.now, node: id, tone: n.kind === 'error' ? 'bad' : undefined, text: 'Koniec: ' + n.name }); if (n.kind === 'stop') { R.tokens = []; R.joins = {}; } return; }
    if (n.type === 'goto') { R.log.push({ at: R.now, node: id, text: 'Dalej: ' + n.name }); landOf(R.p, n).slice(0, 1).forEach(x => { R.log.push({ at: R.now, node: x.id, text: x.name }); follow(R, x.id); }); return; }
    if (n.type === 'or' && inE(R.p, id).length > 1) { R.joins[id] = (R.joins[id] || 0) + 1; return; }
    if ((n.type === 'race' || n.type === 'or' || (n.type === 'xor' && n.by === 'expr')) && outE(R.p, id).length > 1) { R.tokens.push({ id: 't' + ++R.n, node: id, since: R.now, done: [], ask: n.type === 'or' ? 'many' : 'one' }); return; }
    if (n.type === 'xor' || n.type === 'or' || n.type === 'race') { const e = outE(R.p, id).length === 1 ? outE(R.p, id)[0] : pick(R.p, n, R.vals, R.res); if (!e) { R.tokens.push({ id: 't' + ++R.n, node: id, since: R.now, stuck: true, done: [] }); R.log.push({ at: R.now, node: id, tone: 'bad', text: `${n.name}: żadna droga nie pasuje, sprawa czeka na administratora` }); return; } if (e.name || n.name) R.log.push({ at: R.now, node: id, edge: e.id, text: `${n.name || 'Decyzja'} ${e.name}`.trim() }); R.edge = e.id; enter(R, e.to); return; }
    if (n.type === 'and') { const need = inE(R.p, id).length; R.joins[id] = (R.joins[id] || 0) + 1; if (R.joins[id] < need) return; R.joins[id] = 0; follow(R, id); return; }
    R.tokens.push({ id: 't' + ++R.n, node: id, since: R.now, done: [] });
  }
  function follow(R, id) { const o = outE(R.p, id); if (!o.length) R.log.push({ at: R.now, node: id, tone: 'bad', text: `${R.p.nodes[id].name}: brak dalszej drogi` }); (R.p.nodes[id].type === 'and' ? o : o.slice(0, 1)).forEach(e => enter(R, e.to)); settle(R); }
  // a gate that joins "several ways" goes on when nothing on its way can still come
  function settle(R) { if (R.busy) return; R.busy = true; const can = (from, to) => { const seen = {}, q = [from]; while (q.length) { const id = q.pop(); if (id === to) return true; if (seen[id]) continue; seen[id] = 1; outE(R.p, id).forEach(e => q.push(e.to)); if (R.p.nodes[id].type === 'goto') landOf(R.p, R.p.nodes[id]).forEach(x => q.push(x.id)); } return false; };
    let go = true; while (go) { go = false; Object.keys(R.joins).forEach(id => { if (R.p.nodes[id].type !== 'or' || !(R.joins[id] > 0) || R.tokens.some(t => can(t.node, id))) return; R.joins[id] = 0; go = true; outE(R.p, id).slice(0, 1).forEach(e => enter(R, e.to)); }); } delete R.busy; }
  // the person trying the process out says which way it goes, what came first, or that an event on the edge of a step happened
  function choose(R, tid, ids) { const t = R.tokens.filter(x => x.id === tid)[0]; if (!t) return; R.guard = 0; const n = R.p.nodes[t.node]; R.tokens = R.tokens.filter(x => x !== t); ids.map(id => R.p.edges[id]).forEach(e => { R.log.push({ at: R.now, node: n.id, edge: e.id, text: `${n.name || kindOf(n)[0]} ${e.name || R.p.nodes[e.to].name}`.trim() }); if (n.type === 'race') { R.log.push({ at: R.now, node: e.to, text: R.p.nodes[e.to].name }); follow(R, e.to); } else enter(R, e.to); }); settle(R); }
  function fire(R, tid, bid) { const t = R.tokens.filter(x => x.id === tid)[0], b = R.p.nodes[bid]; if (!t || !b) return; R.guard = 0; t.fired = (t.fired || []).concat(bid); R.log.push({ at: R.now, node: bid, tone: 'warn', text: `${R.p.nodes[t.node].name}: ${b.name}` }); if (b.stop) R.tokens = R.tokens.filter(x => x !== t); follow(R, bid); }
  // What the person entered goes to the case: a field marked "add" grows (hours, expenses); answers of several people are put together:
  // numbers add up, texts and files are collected with names, from a list the answer furthest on it wins
  function entry(R, n, v) { const e = {}; n.form.forEach(x => { if (x.mode !== 'read' && active(x, v)) e[x.f] = v[x.f]; }); return e; }
  function put(R, e) { Object.keys(e).forEach(id => { const f = field(R.p, id); if (f && f.add) { if (has(e[id])) R.vals[id] = (+R.vals[id] || 0) + +e[id]; } else R.vals[id] = e[id]; }); }
  function together(R, parts) {
    const out = {}, who2 = Object.keys(parts); who2.forEach(w => Object.keys(parts[w]).forEach(id => { out[id] = null; })); Object.keys(out).forEach(id => { const f = field(R.p, id) || {}, l = who2.filter(w => has(parts[w][id])).map(w => [w, parts[w][id]]), v = l.map(x => x[1]);
      out[id] = !l.length ? '' : f.type === 'number' || f.type === 'amount' ? v.reduce((a, x) => a + +x, 0) : f.type === 'people' || f.type === 'files' ? [].concat(...v).filter((x, i, a) => a.indexOf(x) === i) : f.type === 'choice' ? v.sort((a, b) => f.opts.indexOf(b) - f.opts.indexOf(a))[0] : f.type === 'date' ? v.sort()[v.length - 1] : v.every(x => x === v[0]) ? v[0] : l.map(x => O.pname(x[0]) + ': ' + x[1]).join('\n'); }); return out;
  }
  const waiting = R => Object.keys(R.joins).filter(id => R.joins[id] > 0);
  function finish(R, tid, out, person, note, v) {
    const t = R.tokens.filter(x => x.id === tid)[0]; if (!t) return; const n = R.p.nodes[t.node]; R.guard = 0;
    if (n.type === 'task') { const o = n.out.filter(x => x.id === out)[0], all = n.who.many === 'all' ? t.team || (r => r.list.concat(r.gaps.map(() => null)))(resolve(R.p, n, { author: R.author, vals: R.vals, day: R.now.slice(0, 10) })) : [], e = v ? entry(R, n, v) : {}; t.done.push(person); t.parts = t.parts || {}; t.parts[person] = e; t.outs = t.outs || {}; t.outs[person] = out; R.log.push({ at: R.now, node: n.id, who: person, text: n.name + (n.out.length > 1 && o ? ': ' + o.label : ''), note }); if (all.some(x => t.done.indexOf(x) < 0) && !(n.who.agree !== 'most' && o && o.tone === 'bad')) return; if (n.who.many === 'all') { R.parts[n.id] = t.parts; put(R, together(R, t.parts)); if (n.out.length > 1) { out = verdict(n, t.outs); if (t.done.length > 1) R.log.push({ at: R.now, node: n.id, text: `${n.name}, wspólny wynik: ${n.out.filter(x => x.id === out)[0].label}` }); } } else put(R, e); R.res[n.id] = out; }
    else { R.log.push({ at: R.now, node: n.id, text: n.name + (out ? ': ' + out : '') }); if (n.type === 'call') R.res[n.id] = out; }
    R.tokens = R.tokens.filter(x => x !== t); follow(R, n.id);
  }

  window.BPM = { get M() { return M; }, save, clone, vals, NOW, GROUPS, FIELDS, FORM_ACTS, SERVICES, EVENTS, KINDS, SIZE, BOUND, END, CARDS, kindOf, isGate, noIn, noOut, landOf, fresh, stick, legacy, choose, fire, build, nodes, edges, outE, inE, fields, field, ends, outsOf, splitOpts, live, defOf, version, ruleText, stepOf, resolve, escalate, dueOf, dueText, unitWord, has, match, active, holds, shown, REST, restOf, restShown, editable, actOn, whenText, groupsOf, reach, missing, problems, diff, publish, changed, blank, invoiceProcess, startRun, finish, waiting, chooser, taskPeople, hand, verdict, bossOf, rule, who, due, DONE,
    off: () => false, offWhy: () => [], onOther: fn => { heard = fn; },
    owner: () => D.people.filter(p => p.functions.indexOf('Właściciel procesów') >= 0)[0].id,
    isOwner: () => ((D.person(D.me) || {}).functions || []).indexOf('Właściciel procesów') >= 0 };
})();
