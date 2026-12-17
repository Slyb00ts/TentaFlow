// ===== File: data.js - sample data for the Notatki mockups: people, folders, tags, notes, link index, seeded generators =====
// Exposes one global: window.NT_DATA. Pure data and pure functions, no DOM access, safe to load from file://.
//
//   NT_DATA.today, .me                          logged-in user id ('ak') and the mockup "today"
//   NT_DATA.people / groups / projects / folders / tags
//   NT_DATA.notes                               34 hand-written entries followed by 2 400 generated ones
//   NT_DATA.note(id) / person(id) / project(id) / folder(id)
//   NT_DATA.contentOf(id)                       note body as HTML (8 notes are written by hand, the rest is derived)
//   NT_DATA.setContent(id, html)                replaces a body and rebuilds the link index
//   NT_DATA.registerNote(note, {listed})        adds a note with defaults filled in; {listed: false} keeps it out of lists,
//                                               counts, the palette and other notes' backlinks (note(id) still finds it)
//   NT_DATA.outgoing(id) / incoming(id)         ids of linked notes, derived from wiki-links
//   NT_DATA.mentionsOf(id)                      ids of people mentioned in the body
//   NT_DATA.inScope(note, scope) / count(scope) scope = 'view:all|pinned|recent|shared|trash', 'folder:<id>', 'tag:<id>', 'project:<id>'
//   NT_DATA.folderPath(id)                      ['Praca', 'Spotkania']; [] for a note without a folder (folder: '')
//   NT_DATA.touch()                             call after changing notes or folders in place (drops the cached scopes)
//   NT_DATA.fmtInt(n) / fmtDate(modified)       '2 431' / '12:41' for today, otherwise '2026-11-28'
//   NT_DATA.makeGraph({nodes, edges, seed})     deterministic graph for N04 (typed nodes, clusters, Uint32Array edges)
(function () {
  'use strict';

  var TODAY = '2026-12-02';
  var NBSP = ' ';

  // ----- Seeded generator (mulberry32): the same list on every load -----
  function prng(seed) {
    var a = seed >>> 0;
    return function () {
      a = (a + 0x6D2B79F5) >>> 0;
      var t = a;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  function hash(str) {
    var h = 2166136261;
    for (var i = 0; i < str.length; i++) { h ^= str.charCodeAt(i); h = Math.imul(h, 16777619); }
    return h >>> 0;
  }
  function pad(n) { return n < 10 ? '0' + n : '' + n; }
  function isoDay(ms) {
    var d = new Date(ms);
    return d.getUTCFullYear() + '-' + pad(d.getUTCMonth() + 1) + '-' + pad(d.getUTCDate());
  }
  var TODAY_MS = Date.UTC(2026, 11, 2);
  var DAY = 86400000;

  // ----- People, groups, projects -----
  var people = [
    { id: 'ak', name: 'Anna Kowalska', first: 'Anna', initials: 'AK', role: 'Architektka rozwiązań', tone: 'brand' },
    { id: 'pj', name: 'Piotr Jarocki', first: 'Piotr', initials: 'PJ', role: 'Kierownik wdrożeń', tone: 'person' },
    { id: 'mz', name: 'Marta Zielińska', first: 'Marta', initials: 'MZ', role: 'Inżynierka danych', tone: 'topic' },
    { id: 'tw', name: 'Tomasz Wrona', first: 'Tomasz', initials: 'TW', role: 'Opiekun klienta', tone: 'org' },
    { id: 'kw', name: 'Karolina Wójcik', first: 'Karolina', initials: 'KW', role: 'Programistka', tone: 'tag' }
  ];
  var groups = [
    { id: 'g-platforma', name: 'Zespół Platformy AI', members: 8 },
    { id: 'g-zarzad', name: 'Zarząd', members: 4 },
    { id: 'g-sprzedaz', name: 'Dział Sprzedaży', members: 11 }
  ];
  var projects = [
    { id: 'prj-12', code: 'PRJ-12', name: 'Platforma AI - przetarg', role: 'Redaktor' },
    { id: 'prj-7', code: 'PRJ-7', name: 'Wdrożenie Euvic', role: 'Właściciel' },
    { id: 'prj-15', code: 'PRJ-15', name: 'TentaGraf', role: 'Obserwator' }
  ];
  var folders = [
    { id: 'praca', name: 'Praca', parent: null },
    { id: 'praca/spotkania', name: 'Spotkania', parent: 'praca' },
    { id: 'praca/architektura', name: 'Architektura', parent: 'praca' },
    { id: 'praca/przetargi', name: 'Przetargi', parent: 'praca' },
    { id: 'dziennik', name: 'Dziennik', parent: null },
    { id: 'pomysly', name: 'Pomysły', parent: null },
    { id: 'osobiste', name: 'Osobiste', parent: null }
  ];
  var tags = ['spotkanie', 'decyzja', 'rag', 'tentagraf', 'vllm', 'przetarg', 'pomysł', 'do-zrobienia'].map(function (t) { return { id: t }; });

  // ----- Hand-written notes: metadata -----
  // shared: recipients of a note owned by Anna; sharedWithMe: a note owned by somebody else.
  // A share needs no acceptance (decision D6): a recipient has the note in "Udostępnione mi", search and graph at once.
  // present: who else has the note open right now, [{id, state: 'reading' | 'typing'}] (a live co-editing scenario replaces it).
  var notes = [
    { id: 'n-euvic', title: 'Spotkanie z Euvic - 28.11', folder: 'praca/spotkania', tags: ['spotkanie', 'decyzja', 'vllm'], created: '2026-11-28 10:02', modified: '2026-12-02 12:41', pinned: true, project: 'prj-7', version: 14, hasImage: true,
      shared: [{ kind: 'group', id: 'g-platforma', role: 'read' }, { kind: 'person', id: 'pj', role: 'edit' }, { kind: 'person', id: 'mz', role: 'read' }],
      present: [{ id: 'mz', state: 'reading' }],
      aliases: ['spotkaniu z Euvic', 'spotkania z Euvic', 'spotkanie z Euvic'],
      excerpt: 'Drugie spotkanie wdrożeniowe z zespołem Euvic. Pilot rusza 9.12 na 40 użytkownikach, dane nie opuszczają klastra klienta, okno serwisowe we wtorki.' },
    { id: 'n-arch', title: 'Architektura wspólnej wiedzy: notatki i projekty', folder: 'praca/architektura', tags: ['rag', 'tentagraf', 'decyzja'], created: '2026-11-12 09:30', modified: '2026-12-01 16:20', pinned: true, version: 23, hasImage: true,
      shared: [{ kind: 'person', id: 'pj', role: 'edit' }, { kind: 'person', id: 'mz', role: 'edit' }],
      aliases: ['architekturze wspólnej wiedzy', 'architektura wspólnej wiedzy'],
      excerpt: 'Jedna warstwa wiedzy dla notatek i projektów. Notatki zostają w swojej bazie, pliki projektów w swojej, a wyszukiwanie składa wynik z obu w chwili zapytania.' },
    { id: 'n-vllm', title: 'Wdrożenie vLLM na klastrze Spark', folder: 'praca/architektura', tags: ['vllm', 'do-zrobienia'], created: '2026-11-20 13:15', modified: '2026-12-02 09:14', project: 'prj-7', version: 9, hasImage: true,
      shared: [{ kind: 'person', id: 'mz', role: 'edit' }],
      aliases: ['wdrożeniu vLLM', 'wdrożenia vLLM'],
      excerpt: 'Notatka robocza z uruchomienia silnika inferencji na dwóch węzłach klastra Spark. Środowisko testowe działa, czekamy na wyniki testów obciążeniowych.' },
    { id: 'n-tentagraf', title: 'TentaGraf - jak łączymy grafy', folder: 'praca/architektura', tags: ['tentagraf', 'rag'], created: '2026-11-05 11:00', modified: '2026-11-30 11:48', project: 'prj-15', version: 17, hasImage: true,
      aliases: ['łączeniu grafów', 'łączenie grafów'],
      excerpt: 'TentaGraf to graf wiedzy budowany z treści: osoby, firmy, tematy i związki między nimi. Jak graf notatek spotyka się z grafem projektu, choć każdy żyje we własnej bazie.' },
    { id: 'n-przetarg', title: 'Przetarg Platforma AI - pytania do OPZ', folder: 'praca/przetargi', tags: ['przetarg', 'do-zrobienia'], created: '2026-11-24 08:45', modified: '2026-12-01 18:05', pinned: true, project: 'prj-12', version: 11, hasImage: true,
      shared: [{ kind: 'project', id: 'prj-12', role: 'read' }, { kind: 'person', id: 'tw', role: 'edit' }],
      aliases: ['pytań do OPZ', 'pytania do OPZ'],
      excerpt: 'Lista pytań do zamawiającego w przetargu na platformę AI. Termin na pytania mija 5 grudnia o 12:00, potem zostaje tylko to, co jest w OPZ.' },
    { id: 'n-dziennik', title: 'Dziennik 2026-12-02', folder: 'dziennik', tags: [], created: '2026-12-02 08:05', modified: '2026-12-02 12:30', version: 4,
      excerpt: 'Środa. Dzień pod znakiem pilota i pytań do przetargu. Po spotkaniu z Euvic zostały trzy otwarte tematy.' },
    { id: 'n-edytor', title: 'Pomysły na edytor', folder: 'pomysly', tags: ['pomysł'], created: '2026-10-18 20:40', modified: '2026-11-29 21:10', version: 8, hasImage: true,
      aliases: ['pomysłów na edytor'],
      excerpt: 'Luźna lista pomysłów na edytor notatek. Zasada nadrzędna: markdown jest pod spodem, nie na wierzchu.' },
    { id: 'n-onboarding', title: 'Onboarding - lista kontrolna', folder: 'praca', tags: ['do-zrobienia'], created: '2026-11-17 10:20', modified: '2026-12-01 09:40', pinned: true, version: 6, hasImage: true,
      shared: [{ kind: 'person', id: 'kw', role: 'edit' }, { kind: 'group', id: 'g-platforma', role: 'read' }],
      aliases: ['listy kontrolnej onboardingu'],
      excerpt: 'Lista dla nowej osoby w Zespole Platformy AI. Aktualnie przechodzi ją Karolina Wójcik, opiekunem jest Anna Kowalska.' },

    // Metadata only: the body is derived from the excerpt, "say" sentences and links.
    { id: 'm-euvic-1411', title: 'Spotkanie z Euvic - 14.11', folder: 'praca/spotkania', tags: ['spotkanie'], created: '2026-11-14 10:00', modified: '2026-11-14 15:32', project: 'prj-7', version: 5, links: ['n-vllm'],
      excerpt: 'Pierwsze spotkanie wdrożeniowe: zakres pilota, dostęp do klastra Spark i lista osób po stronie Euvic. Kolejna rozmowa 28.11.' },
    { id: 'm-status-0112', title: 'Status tygodniowy - 01.12', folder: 'praca/spotkania', tags: ['spotkanie'], created: '2026-12-01 13:00', modified: '2026-12-01 14:10', version: 3, links: ['n-euvic', 'n-vllm', 'n-przetarg'],
      say: ['Po rozmowie z klientem (zob. [[n-euvic]]) przesuwamy testy obciążeniowe na 4.12 i zostawiamy start pilota bez zmian.', 'Pismo z pytaniami z [[n-przetarg]] jest gotowe w 80%, a stan środowiska opisuje [[n-vllm]].'],
      excerpt: 'Trzy tematy tygodnia: testy obciążeniowe przesunięte na 4.12, pytania do OPZ gotowe w 80%, onboarding Karoliny bez blokad.' },
    { id: 'm-retro-47', title: 'Retro sprintu 47 - platforma', folder: 'praca/spotkania', tags: ['spotkanie', 'decyzja'], created: '2026-11-21 14:00', modified: '2026-11-21 16:45', version: 4, links: ['n-vllm'],
      excerpt: 'Co zadziałało: wspólny ingest dla notatek i projektów. Co boli: zbyt długie kolejki indeksowania po dużym imporcie.' },
    { id: 'm-warsztat-rag', title: 'Warsztat RAG z zespołem sprzedaży', folder: 'praca/spotkania', tags: ['spotkanie', 'rag'], created: '2026-11-26 09:00', modified: '2026-11-26 12:20', author: 'mz', sharedWithMe: { role: 'read', at: '2026-11-26' }, version: 7, links: ['n-arch'],
      excerpt: 'Pokaz wyszukiwania z przypisami na materiałach ofertowych. Sprzedaż prosi o filtr po kliencie i o odpowiedzi z numerami stron.' },
    { id: 'm-decyzja-magazyn', title: 'Decyzja: jeden magazyn wiedzy na organizację', folder: 'praca/architektura', tags: ['decyzja', 'rag'], created: '2026-11-10 11:30', modified: '2026-11-12 10:05', version: 6, links: ['n-arch'],
      say: ['Tło i skutki tej decyzji dla całego modelu opisuje [[n-arch]].'],
      excerpt: 'Zamiast osobnych indeksów na użytkownika wybieramy jeden magazyn z maską widoczności. Udostępnienie notatki zmienia maskę, nie kopiuje danych.' },
    { id: 'm-maska', title: 'Maska widoczności przy wyszukiwaniu', folder: 'praca/architektura', tags: ['rag'], created: '2026-11-13 15:10', modified: '2026-11-27 09:50', version: 9, links: ['n-arch', 'm-decyzja-magazyn'],
      say: ['Maska jest częścią modelu z [[n-arch]]: liczymy ją raz na zapytanie, przed rerankerem.'],
      excerpt: 'Każde zapytanie niesie listę notatek, które wolno czytać. Filtr działa przed rerankerem, żeby fragmenty cudzych notatek nie trafiały do kontekstu.' },
    { id: 'm-chunk', title: 'Chunkowanie dokumentów - reguły', folder: 'praca/architektura', tags: ['rag'], created: '2026-10-29 10:10', modified: '2026-11-19 13:25', version: 12, links: ['n-arch'],
      excerpt: 'Fragment zaczyna się od ścieżki nagłówków. Tabela nigdy nie jest cięta w połowie wiersza, lista zadań zostaje w jednym fragmencie.' },
    { id: 'm-silniki', title: 'Porównanie silników inferencji', folder: 'praca/architektura', tags: ['vllm'], created: '2026-11-06 09:20', modified: '2026-11-18 17:40', version: 8, links: ['n-vllm'],
      excerpt: 'Zestawienie przepustowości i zużycia pamięci dla trzech silników na tym samym sprzęcie. Przy ośmiu równoległych sesjach wygrywa vLLM.' },
    { id: 'm-vram', title: 'Limity VRAM i współbieżność', folder: 'praca/architektura', tags: ['vllm', 'do-zrobienia'], created: '2026-11-22 12:00', modified: '2026-12-01 20:15', version: 5, links: ['n-vllm', 'm-silniki'],
      say: ['Pomiar wykonany na środowisku z [[n-vllm]], te same dwa węzły i ten sam limit pamięci.'],
      excerpt: 'Przy limicie 0,90 na kartę zostaje około 2,4 GB zapasu. Powyżej szesnastu sesji czas do pierwszego tokenu rośnie skokowo.' },
    { id: 'm-klucz-encji', title: 'Klucz encji - normalizacja nazw', folder: 'praca/architektura', tags: ['tentagraf'], created: '2026-11-08 14:30', modified: '2026-11-24 11:05', project: 'prj-15', version: 10, links: ['n-tentagraf'],
      excerpt: 'Nazwa firmy sprowadzona do małych liter, bez formy prawnej i znaków interpunkcyjnych. Osoby łączymy po imieniu, nazwisku i organizacji.' },
    { id: 'm-mosty', title: 'Mosty między grafami - przykłady', folder: 'praca/architektura', tags: ['tentagraf'], created: '2026-11-18 10:45', modified: '2026-11-28 18:30', project: 'prj-15', version: 4, links: ['n-tentagraf', 'n-przetarg'],
      say: ['Zasadę opisuje [[n-tentagraf]], a najlepszy przykład z praktyki to pytania zebrane w [[n-przetarg]].'],
      excerpt: 'Trzy przykłady z przetargu: ta sama firma w notatce ze spotkania i w pliku OPZ, osoba kontaktowa w dwóch projektach, wspólny temat SLA.' },
    { id: 'm-opz-r4', title: 'OPZ - streszczenie rozdziału 4', folder: 'praca/przetargi', tags: ['przetarg'], created: '2026-11-25 09:00', modified: '2026-11-25 16:10', project: 'prj-12', version: 3, links: ['n-przetarg'],
      excerpt: 'Rozdział 4 opisuje wymagania niefunkcjonalne: dostępność 99,5%, czas odpowiedzi poniżej 3 s dla 95% zapytań, dane wyłącznie w kraju.' },
    { id: 'm-harmonogram', title: 'Harmonogram oferty - Platforma AI', folder: 'praca/przetargi', tags: ['przetarg', 'do-zrobienia'], created: '2026-11-27 08:30', modified: '2026-12-01 08:55', pinned: true, project: 'prj-12', version: 7, links: ['n-przetarg', 'm-opz-r4'],
      shared: [{ kind: 'project', id: 'prj-12', role: 'read' }],
      excerpt: 'Pytania do zamawiającego do 5.12, wycena do 11.12, przegląd prawny 14.12, złożenie oferty 18.12 do godziny 10:00.' },
    { id: 'm-prawny', title: 'Pytania od działu prawnego', folder: 'praca/przetargi', tags: ['przetarg'], created: '2026-11-29 11:15', modified: '2026-11-29 15:00', author: 'tw', sharedWithMe: { role: 'read', at: '2026-11-29' }, version: 2, links: ['n-przetarg'],
      excerpt: 'Dział prawny pyta o odpowiedzialność za treść odpowiedzi modelu i o to, kto jest administratorem danych w notatkach użytkowników.' },
    { id: 'm-wycena', title: 'Wycena wdrożenia - założenia', folder: 'praca/przetargi', tags: ['przetarg'], created: '2026-11-30 10:00', modified: '2026-12-01 17:20', author: 'pj', sharedWithMe: { role: 'edit', at: '2026-11-30' }, project: 'prj-12', version: 9, links: ['n-przetarg', 'n-vllm'],
      excerpt: 'Założenia do wyceny: dwa węzły GPU, 400 użytkowników, 30 równoległych sesji w szczycie, wsparcie w dni robocze 8-18.' },
    { id: 'm-testy', title: 'Plan testów obciążeniowych', folder: 'praca/architektura', tags: ['vllm', 'do-zrobienia'], created: '2026-12-01 09:10', modified: '2026-12-02 08:20', author: 'pj', sharedWithMe: { role: 'edit', at: '2026-12-01' }, project: 'prj-7', version: 6, links: ['n-vllm', 'n-euvic'],
      say: ['Zakres testów uzgodniliśmy z klientem, zapis jest w [[n-euvic]], sekcja Ustalenia.', 'Środowisko i jego limity: [[n-vllm]].'],
      excerpt: 'Trzy scenariusze: 8, 16 i 32 równoległe sesje po 20 minut. Mierzymy czas do pierwszego tokenu, przepustowość i błędy bramy.' },
    { id: 'm-konferencja', title: 'Notatki z konferencji - grafy wiedzy', folder: 'pomysly', tags: ['tentagraf', 'pomysł'], created: '2026-11-19 18:00', modified: '2026-11-20 08:40', author: 'kw', sharedWithMe: { role: 'read', at: '2026-11-21' }, version: 3, links: ['n-tentagraf'],
      excerpt: 'Najciekawszy wątek: łączenie grafów bez wspólnej bazy, tylko przez klucze encji liczone po obu stronach.' },
    { id: 'm-dziennik-0112', title: 'Dziennik 2026-12-01', folder: 'dziennik', tags: [], created: '2026-12-01 08:00', modified: '2026-12-01 18:40', version: 5, links: ['n-przetarg', 'm-harmonogram'],
      excerpt: 'Rano przegląd pytań do OPZ z Tomaszem. Po południu poprawki w notatce o architekturze i krótka rozmowa z Karoliną o dostępach.' },
    { id: 'm-dziennik-2811', title: 'Dziennik 2026-11-28', folder: 'dziennik', tags: [], created: '2026-11-28 08:10', modified: '2026-11-28 17:55', version: 4, links: ['n-euvic'],
      say: ['Najważniejsze dziś: [[n-euvic]]. Klient potwierdził okno serwisowe i termin pilota.'],
      excerpt: 'Najważniejsze dziś: rozmowa z klientem. Potwierdzone okno serwisowe i termin pilota, do spisania zadania dla zespołu.' },
    { id: 'm-dyktowanie', title: 'Pomysł: dyktowanie komend głosem', folder: 'pomysly', tags: ['pomysł'], created: '2026-11-09 21:30', modified: '2026-11-16 19:05', version: 3, links: ['n-edytor'],
      excerpt: 'Komendy nowy akapit, nagłówek i lista wypowiadane w trakcie dyktowania. Hipoteza na szaro, zatwierdzone zdanie zwykłym tekstem.' },
    { id: 'm-skroty', title: 'Skróty klawiaturowe, które chcę mieć', folder: 'pomysly', tags: ['pomysł'], created: '2026-11-02 22:10', modified: '2026-11-25 07:45', version: 6, links: ['n-edytor'],
      excerpt: 'Paleta pod Ctrl+K, podział na dwie notatki, szybkie przypinanie i przejście do grafu bez odrywania rąk od klawiatury.' },
    { id: 'm-lektury', title: 'Lista lektur - grafy wiedzy', folder: 'osobiste', tags: ['tentagraf'], created: '2026-10-11 19:00', modified: '2026-11-23 20:30', version: 11, links: ['n-tentagraf'],
      excerpt: 'Do przeczytania w grudniu: dwa artykuły o wyszukiwaniu po grafie, jeden o federacji indeksów i rozdział o rozwiązywaniu encji.' },
    { id: 'm-cele', title: 'Cele na Q1 2027', folder: 'osobiste', tags: ['do-zrobienia'], created: '2026-11-23 20:45', modified: '2026-11-30 21:15', pinned: true, version: 4, links: [],
      excerpt: 'Trzy cele: domknąć pilota u klienta, oddać edytor z dyktowaniem, przeprowadzić dwa szkolenia z wyszukiwania dla sprzedaży.' },

    // Trash
    { id: 't-szkic', title: 'Stary szkic oferty', folder: 'praca/przetargi', tags: ['przetarg'], created: '2026-10-02 10:00', modified: '2026-10-20 12:00', trashed: '2026-11-30', version: 2, links: [],
      excerpt: 'Pierwsza wersja szkicu oferty, zastąpiona harmonogramem i listą pytań do zamawiającego.' },
    { id: 't-test', title: 'Notatka testowa', folder: 'osobiste', tags: [], created: '2026-11-30 22:00', modified: '2026-11-30 22:03', trashed: '2026-12-01', version: 1, links: [],
      excerpt: 'Sprawdzenie tabel i listy zadań w edytorze. Do usunięcia.' },
    { id: 't-odwolane', title: 'Spotkanie odwołane - 19.11', folder: 'praca/spotkania', tags: ['spotkanie'], created: '2026-11-19 09:00', modified: '2026-11-19 09:05', trashed: '2026-11-20', version: 1, links: [],
      excerpt: 'Spotkanie przeniesione na 28.11, agenda bez zmian.' }
  ];
  var HAND_COUNT = notes.length;

  // ----- Body building blocks (the dialect of the editor surface) -----
  var byId = {};
  notes.forEach(function (n) { byId[n.id] = n; });
  var personById = {};
  people.forEach(function (p) { personById[p.id] = p; });

  function wl(id, label) { return '<a class="nt-wikilink" data-note="' + id + '">' + (label || byId[id].title) + '</a>'; }
  function at(id, short) { return '<span class="nt-mention" data-person="' + id + '">@' + (short ? personById[id].first : personById[id].name) + '</span>'; }
  function tg(t) { return '<span class="nt-tag" data-tag="' + t + '">#' + t + '</span>'; }
  function tasks(items) {
    return '<ul class="nt-tasks">' + items.map(function (it) { return '<li data-checked="' + (it[0] ? 'true' : 'false') + '">' + it[1] + '</li>'; }).join('') + '</ul>';
  }
  function table(head, rows) {
    return '<div class="nt-table-wrap"><table><thead><tr>' + head.map(function (h) { return '<th>' + h + '</th>'; }).join('') + '</tr></thead><tbody>' +
      rows.map(function (r) { return '<tr>' + r.map(function (c) { return '<td>' + c + '</td>'; }).join('') + '</tr>'; }).join('') + '</tbody></table></div>';
  }
  function callout(kind, title, html) {
    return '<aside class="nt-callout" data-kind="' + kind + '"><div class="nt-callout-title">' + title + '</div><p>' + html + '</p></aside>';
  }
  function quote(text, cite) { return '<blockquote><p>' + text + '</p><cite>' + cite + '</cite></blockquote>'; }
  function figure(svg, caption) {
    return '<figure class="nt-figure" contenteditable="false"><div class="nt-figure-canvas">' + svg + '</div><figcaption>' + caption + '</figcaption></figure>';
  }
  // Images are drawn as inline SVG diagrams styled by notatki.css (.nt-dg-*), so the mockup needs no image files.
  function figFlow(steps, caption) {
    var n = steps.length, gap = 28, w = (640 - gap * (n - 1)) / n, out = '';
    steps.forEach(function (s, i) {
      var x = i * (w + gap);
      out += '<g data-kind="' + (s.k || 'note') + '"><rect class="nt-dg-box" x="' + (x + 1) + '" y="18" width="' + (w - 2) + '" height="84" rx="12"/>' +
        '<circle class="nt-dg-dot" cx="' + (x + 18) + '" cy="36" r="4"/>' +
        '<text class="nt-dg-title" x="' + (x + w / 2) + '" y="62" text-anchor="middle">' + s.t + '</text>' +
        '<text class="nt-dg-sub" x="' + (x + w / 2) + '" y="82" text-anchor="middle">' + (s.s || '') + '</text></g>';
      if (i < n - 1) {
        var ax = x + w + 4;
        out += '<path class="nt-dg-edge" d="M' + ax + ' 60h' + (gap - 10) + '"/><path class="nt-dg-edge" d="M' + (ax + gap - 16) + ' 54l6 6-6 6"/>';
      }
    });
    return figure('<svg class="nt-diagram" viewBox="0 0 640 120" role="img" aria-label="' + caption + '">' + out + '</svg>', caption);
  }
  function figBridge(left, right, shared, caption) {
    var L = [[92, 78], [168, 62], [118, 138], [196, 132]], R = [[448, 62], [524, 78], [444, 132], [522, 140]];
    var out = '<ellipse class="nt-dg-zone" cx="144" cy="106" rx="132" ry="84"/><ellipse class="nt-dg-zone" cx="486" cy="106" rx="132" ry="84"/>' +
      '<text class="nt-dg-zone-label" x="144" y="210" text-anchor="middle">' + left + '</text><text class="nt-dg-zone-label" x="486" y="210" text-anchor="middle">' + right + '</text>';
    out += '<path class="nt-dg-edge" d="M92 78L168 62M168 62L196 132M118 138L196 132M92 78L118 138M448 62L524 78M448 62L444 132M524 78L522 140M444 132L522 140"/>';
    shared.forEach(function (s, i) {
      var y = 106 + (i - (shared.length - 1) / 2) * 56, a = L[i === 0 ? 1 : 3], b = R[i === 0 ? 0 : 2];
      out += '<path class="nt-dg-bridge" d="M' + a[0] + ' ' + a[1] + 'L315 ' + y + 'L' + b[0] + ' ' + b[1] + '"/>' +
        '<circle class="nt-dg-node" data-kind="' + s.k + '" cx="315" cy="' + y + '" r="9"/>' +
        '<text class="nt-dg-sub" x="315" y="' + (y + 26) + '" text-anchor="middle">' + s.t + '</text>';
    });
    L.forEach(function (p) { out += '<circle class="nt-dg-node" data-kind="note" cx="' + p[0] + '" cy="' + p[1] + '" r="7"/>'; });
    R.forEach(function (p) { out += '<circle class="nt-dg-node" data-kind="project" cx="' + p[0] + '" cy="' + p[1] + '" r="7"/>'; });
    return figure('<svg class="nt-diagram" viewBox="0 0 640 222" role="img" aria-label="' + caption + '">' + out + '</svg>', caption);
  }
  function figBars(items, unit, caption) {
    var max = 0, out = '<path class="nt-dg-axis" d="M56 16V160H624"/>';
    items.forEach(function (it) { max = Math.max(max, it.v); });
    items.forEach(function (it, i) {
      var bw = 76, x = 96 + i * 132, h = Math.round(it.v / max * 124), y = 160 - h;
      out += '<rect class="nt-dg-bar' + (it.hot ? ' is-hot' : '') + '" x="' + x + '" y="' + y + '" width="' + bw + '" height="' + h + '" rx="6"/>' +
        '<text class="nt-dg-title" x="' + (x + bw / 2) + '" y="' + (y - 8) + '" text-anchor="middle">' + it.v + ' ' + unit + '</text>' +
        '<text class="nt-dg-sub" x="' + (x + bw / 2) + '" y="182" text-anchor="middle">' + it.l + '</text>';
    });
    return figure('<svg class="nt-diagram" viewBox="0 0 640 196" role="img" aria-label="' + caption + '">' + out + '</svg>', caption);
  }

  // ----- Hand-written bodies (8 notes) -----
  var content = {};

  content['n-euvic'] =
    '<p class="nt-lead">Drugie spotkanie wdrożeniowe z zespołem Euvic. Cel: zamknąć zakres pilota i ustalić, kiedy środowisko na klastrze Spark przechodzi z testów do pracy z prawdziwymi dokumentami.</p>' +
    '<p><strong>Uczestnicy:</strong> ' + at('ak') + ', ' + at('pj') + ', ' + at('mz') + ', po stronie klienta dwie osoby z zespołu infrastruktury i właścicielka biznesowa pilota.</p>' +
    '<h2>Kontekst</h2>' +
    '<p>Od ' + wl('m-euvic-1411', 'poprzedniego spotkania 14.11') + ' klient uruchomił u siebie dwa węzły i sprawdził łączność. Po naszej stronie gotowe jest ' + wl('n-vllm') + ', a sposób łączenia notatek z dokumentami projektu opisuje ' + wl('n-arch') + '. Klient pytał głównie o to, kto co widzi i czy udostępnienie notatki kopiuje dane.</p>' +
    '<h2>Ustalenia</h2>' +
    '<ul><li><strong>Pilot rusza 9.12</strong> na 40 użytkownikach z działu ofert. ' + tg('decyzja') + '</li>' +
    '<li>Dane nie opuszczają klastra klienta; transkrypcja i indeksowanie działają lokalnie.</li>' +
    '<li>Udostępnianie notatek idzie przez grupy z katalogu organizacji, bez ręcznych list.</li>' +
    '<li>Okno serwisowe: wtorki 20:00-22:00, zapowiedź z <mark>dwudniowym wyprzedzeniem</mark>.</li></ul>' +
    '<h2>Harmonogram pilota</h2>' +
    table(['Etap', 'Termin', 'Właściciel', 'Stan'], [
      ['Testy obciążeniowe (8, 16, 32 sesje)', '2026-12-04', at('pj', true), 'W toku'],
      ['Import dokumentów ofertowych', '2026-12-05', at('mz', true), 'Zaplanowane'],
      ['Szkolenie pierwszej grupy', '2026-12-08', at('ak', true), 'Zaplanowane'],
      ['Start pilota', '2026-12-09', 'Euvic i my', 'Potwierdzone'],
      ['Przegląd po dwóch tygodniach', '2026-12-23', at('ak', true), 'Do ustalenia']
    ]) +
    figFlow([{ t: 'Notatki i pliki', s: 'zespół ofert', k: 'note' }, { t: 'Wspólny ingest', s: 'fragmenty i wektory', k: 'topic' }, { t: 'Magazyn wiedzy', s: 'klaster klienta', k: 'project' }, { t: 'Odpowiedź', s: 'z przypisami', k: 'person' }],
      'Droga dokumentu w pilocie: od notatki i pliku do odpowiedzi z przypisami. Wszystkie kroki działają na klastrze klienta.') +
    callout('warn', 'Ryzyko: limit pamięci na kartach', 'Przy 32 równoległych sesjach czas do pierwszego tokenu rośnie skokowo. Jeśli testy z 4.12 to potwierdzą, pilot startuje z limitem 16 sesji, a resztę obsługuje kolejka.') +
    '<h2>Zadania</h2>' +
    tasks([
      [true, 'Wysłać klientowi listę portów i adresów do odblokowania - ' + at('pj')],
      [true, 'Przygotować konto testowe z rolą tylko do odczytu'],
      [false, 'Uzgodnić z działem prawnym zapis o administratorze danych - ' + at('tw')],
      [false, 'Dopisać pytania klienta do ' + wl('n-przetarg') + ', bo powtarzają się w przetargu'],
      [false, 'Przejść z ' + at('kw') + ' ' + wl('n-onboarding') + ' przed szkoleniem']
    ]) +
    quote('Nie chcemy kolejnego miejsca, w którym trzeba pamiętać, komu coś wysłać. Jeśli notatka jest w projekcie, zespół projektu ma ją widzieć od razu.', 'właścicielka biznesowa pilota, Euvic') +
    '<h2>Otwarte pytania</h2>' +
    '<ol><li>Czy grafy wiedzy dwóch zespołów klienta mają się łączyć automatycznie? Odpowiedź zależy od tego, jak działa ' + wl('n-tentagraf') + '.</li>' +
    '<li>Jak długo trzymamy historię wersji notatek w pilocie?</li>' +
    '<li>Kto po stronie klienta zatwierdza nowe grupy odbiorców?</li></ol>' +
    '<h3>Następne spotkanie</h3>' +
    '<p>Wtorek 2026-12-09, 10:00, zdalnie. Agenda: wyniki testów, pierwsze wrażenia użytkowników, lista poprawek.</p>';

  content['n-arch'] =
    '<p class="nt-lead">Jedna warstwa wiedzy dla notatek i projektów. Notatki zostają w swojej bazie, pliki projektów w swojej, a wyszukiwanie i graf składają wynik z obu dopiero w chwili zapytania.</p>' +
    '<h2>Zasady</h2>' +
    '<ul><li>Treść notatki przechodzi ten sam ingest co plik projektu: fragmenty, wektory, indeks słów i graf encji.</li>' +
    '<li>Uprawnienia sprawdza rdzeń przy każdym odczycie. Użytkownik widzi tylko to, co wynika z notatek, które wolno mu czytać.</li>' +
    '<li>Udostępnienie nie kopiuje danych, zmienia maskę widoczności (zob. ' + wl('m-maska') + ').</li>' +
    '<li>Grafy łączy wspólny klucz encji; szczegóły w ' + wl('n-tentagraf') + '.</li></ul>' +
    '<h2>Warstwy</h2>' +
    table(['Warstwa', 'Co przechowuje', 'Kto zarządza'], [
      ['Notatki', 'treść, wersje, załączniki, uprawnienia', 'aplikacja Notatki'],
      ['Magazyn wiedzy', 'fragmenty, wektory, indeks słów', 'rdzeń platformy'],
      ['Graf encji', 'osoby, firmy, tematy i ich powiązania', 'rdzeń platformy'],
      ['Projekty', 'pliki, streszczenia, czaty projektu', 'aplikacja Projekty']
    ]) +
    figBridge('Graf notatek', 'Graf projektu', [{ t: 'Euvic', k: 'org' }, { t: 'okno serwisowe', k: 'topic' }],
      'Dwa grafy zostają w swoich bazach. Łączą je encje o tym samym kluczu: firma, osoba, temat.') +
    callout('info', 'Decyzja z 10.11', 'Jeden magazyn wiedzy na organizację zamiast indeksu na użytkownika. Uzasadnienie i odrzucone warianty: ' + wl('m-decyzja-magazyn') + '.') +
    '<h2>Co to znaczy dla wdrożeń</h2>' +
    '<p>Na ' + wl('n-euvic', 'spotkaniu z Euvic 28.11') + ' klient pytał, czy udostępnienie notatki zespołowi projektu wymaga osobnej synchronizacji. Nie wymaga: wystarczy zmiana maski. Wydajność po stronie modelu opisuje ' + wl('n-vllm') + '.</p>' +
    '<h2>Do sprawdzenia</h2>' +
    tasks([
      [true, 'Pomiar czasu zapytania przy 50 tys. fragmentów'],
      [true, 'Reguły cięcia tabel i list (' + wl('m-chunk') + ')'],
      [false, 'Zachowanie maski po usunięciu użytkownika z grupy - ' + at('mz')],
      [false, 'Przegląd z ' + at('pj') + ' przed pilotem']
    ]) +
    quote('Federacja zamiast kopiowania: żadna aplikacja nie zapisuje do cudzej bazy.', 'zasada przyjęta na przeglądzie architektury');

  content['n-vllm'] =
    '<p class="nt-lead">Notatka robocza z uruchomienia silnika inferencji na dwóch węzłach klastra Spark. Stan na 2 grudnia: środowisko testowe działa, czekamy na wyniki testów obciążeniowych.</p>' +
    '<h2>Konfiguracja</h2>' +
    table(['Parametr', 'Wartość', 'Uwagi'], [
      ['Węzły', '2', 'po jednej karcie na węzeł'],
      ['Limit pamięci na kartę', '0,90', 'zostaje ok. 2,4 GB zapasu'],
      ['Równoległe sesje', '16', 'powyżej działa kolejka'],
      ['Okno kontekstu', '32 tys. tokenów', 'wystarcza dla streszczeń plików']
    ]) +
    '<pre class="nt-code" data-lang="toml"><code>[silnik]\nwezly = 2\nlimit_pamieci = 0.90\nsesje_rownolegle = 16\nkolejka = true</code></pre>' +
    figBars([{ l: '4 sesje', v: 180 }, { l: '8 sesji', v: 210 }, { l: '16 sesji', v: 290 }, { l: '32 sesje', v: 720, hot: true }], 'ms',
      'Czas do pierwszego tokenu przy 4, 8, 16 i 32 równoległych sesjach (pomiar z 1.12).') +
    callout('warn', 'Uwaga przy 32 sesjach', 'Czas do pierwszego tokenu rośnie z 290 do 720 ms. Do pilota ustawiamy limit 16 sesji; szczegóły pomiaru w ' + wl('m-vram') + '.') +
    '<h2>Zadania</h2>' +
    tasks([
      [true, 'Obraz kontenera zbudowany na klastrze klienta'],
      [true, 'Sprawdzenie łączności między węzłami'],
      [false, 'Testy 8, 16 i 32 sesje według ' + wl('m-testy') + ' - ' + at('pj')],
      [false, 'Monitoring temperatury i pamięci podpięty do pulpitu - ' + at('mz')],
      [false, 'Instrukcja restartu dla dyżurnego']
    ]) +
    '<h2>Powiązania z resztą</h2>' +
    '<p>Termin pilota i okno serwisowe uzgodniliśmy na ' + wl('n-euvic', 'spotkaniu z Euvic 28.11') + '. To, jak silnik obsługuje wyszukiwanie w notatkach i projektach, opisuje ' + wl('n-arch') + '. Nowa osoba w zespole znajdzie dostępy w ' + wl('n-onboarding') + '.</p>' +
    quote('Nie stroimy niczego, czego nie zmierzyliśmy dwa razy.', 'Piotr Jarocki, retro sprintu 47');

  content['n-tentagraf'] =
    '<p class="nt-lead">TentaGraf to graf wiedzy budowany z treści: osoby, firmy, tematy i związki między nimi. Ta notatka opisuje, jak graf notatek spotyka się z grafem projektu, choć każdy żyje we własnej bazie.</p>' +
    '<h2>Klucz encji</h2>' +
    '<p>Każda encja dostaje klucz liczony tak samo po obu stronach: rodzaj i znormalizowana nazwa. Dwie bazy, które nigdy się nie widziały, zgadzają się co do tego, że chodzi o tę samą firmę. Reguły normalizacji: ' + wl('m-klucz-encji') + '.</p>' +
    table(['Rodzaj', 'Klucz', 'Przykład'], [
      ['Firma', 'nazwa bez formy prawnej, małe litery', '<code>euvic</code>'],
      ['Osoba', 'imię, nazwisko, organizacja', '<code>piotr jarocki / tentaflow</code>'],
      ['Temat', 'lemat rzeczownika', '<code>umowa sla</code>'],
      ['Projekt', 'identyfikator projektu', '<code>prj-7</code>']
    ]) +
    '<h2>Most</h2>' +
    '<p>Most powstaje, gdy ta sama encja występuje w notatce i w pliku projektu. Nie zapisujemy go nigdzie: indeks złożony budujemy w pamięci na czas zapytania. Przykłady z życia: ' + wl('m-mosty') + '.</p>' +
    figBridge('Graf notatek', 'Graf projektu PRJ-7', [{ t: 'Euvic', k: 'org' }, { t: 'umowa SLA', k: 'topic' }],
      'Most: encja Euvic występuje w notatce ze spotkania i w pliku umowy projektu PRJ-7.') +
    callout('tip', 'Dlaczego nie jedna baza', 'Bo uprawnienia do notatek i do projektów są różne i zmieniają się niezależnie. Federacja pozwala sprawdzać je osobno, przy każdym odczycie. Całość opisuje ' + wl('n-arch') + '.') +
    '<h2>Gdzie to widać</h2>' +
    '<ul><li>W wyszukiwaniu: wynik ze znacznikiem „graf · 2 skoki” i ścieżką przez encję.</li>' +
    '<li>W panelu kontekstu notatki podpiętej do projektu: zakładka Projekt z listą mostów.</li>' +
    '<li>W przetargu: pytania z ' + wl('n-przetarg') + ' łączą się z rozdziałami OPZ przez wspólne tematy.</li></ul>' +
    '<h2>Otwarte</h2>' +
    tasks([
      [true, 'Klucz dla osób z tym samym imieniem i nazwiskiem w dwóch firmach'],
      [false, 'Próg wagi krawędzi, poniżej którego mostu nie pokazujemy'],
      [false, 'Pytanie klienta ze ' + wl('n-euvic', 'spotkania 28.11') + ': czy grafy dwóch zespołów łączą się same - ' + at('ak')]
    ]) +
    quote('Graf ma odpowiadać na pytanie, skąd to wiem, a nie tylko co wiem.', 'notatka z przeglądu TentaGrafu');

  content['n-przetarg'] =
    '<p class="nt-lead">Lista pytań do zamawiającego w przetargu na platformę AI. Termin na pytania mija 5 grudnia o 12:00, potem zostaje tylko to, co jest w OPZ.</p>' +
    callout('warn', 'Termin', 'Pytania wysyłamy jednym pismem do 2026-12-05, 12:00. Kolejność i terminy oferty są w ' + wl('m-harmonogram') + '.') +
    '<h2>Pytania</h2>' +
    table(['Nr', 'Punkt OPZ', 'Pytanie', 'Stan'], [
      ['1', '4.2.1', 'Czy wymóg dostępności 99,5% obejmuje okna serwisowe?', 'Gotowe'],
      ['2', '4.3.4', 'Czy dane mogą być przetwarzane na sprzęcie wykonawcy w kraju?', 'Gotowe'],
      ['3', '5.1.2', 'Ilu użytkowników pracuje równocześnie w szczycie?', 'Do przeglądu'],
      ['4', '5.4', 'Czy zamawiający dopuszcza transkrypcję mowy wyłącznie lokalną?', 'Do przeglądu'],
      ['5', '6.2.3', 'Kto jest administratorem danych w notatkach użytkowników?', 'Czeka na dział prawny']
    ]) +
    '<h2>Skąd te pytania</h2>' +
    '<p>Pytania 1 i 2 wynikają ze streszczenia w ' + wl('m-opz-r4') + '. Pytanie 3 potrzebne jest do wyceny: liczba równoległych sesji decyduje o sprzęcie, patrz ' + wl('n-vllm') + '. Pytanie 5 zgłosił ' + at('tw') + ' po rozmowie z prawnikami.</p>' +
    figFlow([{ t: 'OPZ', s: 'pliki projektu', k: 'project' }, { t: 'Encje i tematy', s: 'wspólny klucz', k: 'topic' }, { t: 'Notatki zespołu', s: 'spotkania, pomiary', k: 'note' }, { t: 'Pytania', s: 'pismo do 5.12', k: 'tag' }],
      'Pytania powstają tam, gdzie temat z OPZ spotyka się z naszą notatką. Połączenia liczy graf.') +
    '<p>To dobry przykład mostu opisanego w ' + wl('n-tentagraf') + ': temat „okno serwisowe” występuje w OPZ i w naszej notatce ze spotkania z Euvic. Model danych tłumaczy ' + wl('n-arch') + '.</p>' +
    '<h2>Zadania</h2>' +
    tasks([
      [true, 'Zebrać pytania od zespołu technicznego'],
      [true, 'Sprawdzić numerację punktów z aktualną wersją OPZ'],
      [false, 'Przegląd językowy pisma - ' + at('tw')],
      [false, 'Odpowiedź działu prawnego do pytania 5'],
      [false, 'Wysyłka przez platformę zakupową do 5.12']
    ]) +
    quote('Pytanie zadane w terminie jest tańsze niż założenie przyjęte w wycenie.', 'Tomasz Wrona');

  content['n-dziennik'] =
    '<p class="nt-lead">Środa. Dzień pod znakiem pilota i pytań do przetargu.</p>' +
    '<h2>Rano</h2>' +
    '<p>Po spotkaniu z Euvic zostały trzy otwarte tematy: limit sesji, zapis o administratorze danych i szkolenie pierwszej grupy. Pierwszy rozstrzygną testy opisane w ' + wl('n-vllm') + '.</p>' +
    '<h2>Do zrobienia dziś</h2>' +
    tasks([
      [true, 'Przejrzeć wyniki nocnego importu'],
      [true, 'Odpisać Tomaszowi w sprawie pisma z pytaniami'],
      [false, 'Dopisać dwa pomysły do ' + wl('n-edytor')],
      [false, '15:00 rozmowa z ' + at('kw') + ' o dostępach (' + wl('n-onboarding') + ')']
    ]) +
    '<h2>Notatki z dnia</h2>' +
    '<ul><li>Import 1 200 plików ofertowych przeszedł w 14 minut, bez błędów.</li>' +
    '<li>' + at('mz') + ' zgłasza, że indeksowanie załączników czeka w kolejce dłużej niż treść notatek.</li>' +
    '<li>Pomysł na jutro: wspólną edycję na żywo pokazać klientowi na przykładzie.</li></ul>' +
    table(['Godzina', 'Co', 'Z kim'], [
      ['09:30', 'Przegląd importu', at('mz', true)],
      ['11:00', 'Pismo z pytaniami', at('tw', true)],
      ['15:00', 'Dostępy i onboarding', at('kw', true)]
    ]) +
    quote('Najpierw zmierz, potem obiecuj termin.', 'zapisane po porannej rozmowie') +
    callout('tip', 'Na jutro', 'Zacząć od wyników testów obciążeniowych, zanim otworzę pocztę.');

  content['n-edytor'] =
    '<p class="nt-lead">Luźna lista pomysłów na edytor notatek. Zasada nadrzędna: markdown jest pod spodem, nie na wierzchu.</p>' +
    '<h2>Pisanie</h2>' +
    '<ul><li>Skróty markdownu działają w trakcie pisania: kratka i spacja robi nagłówek, łącznik i spacja listę.</li>' +
    '<li>Menu pod ukośnikiem wstawia tabelę, obraz, blok wyróżniony i listę zadań bez sięgania po mysz.</li>' +
    '<li>Dwa nawiasy kwadratowe otwierają podpowiedzi notatek; Enter wstawia link.</li>' +
    '<li>Dyktowanie wstawia tekst w miejscu kursora, hipoteza jest szara (' + wl('m-dyktowanie') + ').</li></ul>' +
    '<h2>Ocena pomysłów</h2>' +
    table(['Pomysł', 'Wysiłek', 'Wartość'], [
      ['Pasek kontekstowy nad zaznaczeniem', 'mały', 'duża'],
      ['Tabela z uchwytami wierszy i kolumn', 'średni', 'duża'],
      ['Podział na dwie notatki obok siebie', 'średni', 'średnia'],
      ['Podgląd notatki po najechaniu na link', 'mały', 'duża'],
      ['Tryb skupienia', 'mały', 'średnia']
    ]) +
    figFlow([{ t: 'Piszesz', s: 'bez czekania', k: 'note' }, { t: 'Dziennik lokalny', s: 'każda zmiana', k: 'topic' }, { t: 'Zapis', s: 'po 800 ms ciszy', k: 'project' }, { t: 'Indeks i graf', s: 'w tle', k: 'person' }],
      'Zapis nie blokuje pisania: zmiana trafia do lokalnego dziennika, a zapis i indeksowanie idą w tle.') +
    callout('tip', 'Zasada', 'Nic, co dzieje się tylko na ekranie, nie czeka. Zakładka, panel, filtr listy i paleta reagują w tej samej klatce.') +
    '<h2>Do sprawdzenia z zespołem</h2>' +
    tasks([
      [true, 'Lista skrótów (' + wl('m-skroty') + ')'],
      [false, 'Jak pokazać cudze kursory, żeby nie przeszkadzały w pisaniu'],
      [false, 'Czy wyróżnienie i kolor tekstu zapisujemy zgodnie z ' + wl('n-arch', 'modelem wspólnej wiedzy') + ' - pytanie do ' + at('mz')]
    ]) +
    '<p>Część pomysłów wzięła się z rozmów po wdrożeniach; ostatnio po spotkaniu z Euvic ktoś zapytał o wklejanie tabel prosto z arkusza.</p>' +
    quote('Użytkownik, który nie zna markdownu, nigdy nie musi go zobaczyć.', 'zasada z planu edytora');

  content['n-onboarding'] =
    '<p class="nt-lead">Lista dla nowej osoby w Zespole Platformy AI. Aktualnie przechodzi ją ' + at('kw') + '; opiekunem jest ' + at('ak') + '.</p>' +
    '<h2>Dzień pierwszy</h2>' +
    tasks([
      [true, 'Konto w platformie i przypisanie do grupy Zespół Platformy AI'],
      [true, 'Dostęp do repozytorium i tablicy zadań'],
      [true, 'Przeczytać ' + wl('n-arch')],
      [false, 'Uruchomić środowisko lokalne według instrukcji']
    ]) +
    '<h2>Pierwszy tydzień</h2>' +
    tasks([
      [true, 'Przejść ' + wl('n-vllm') + ' z ' + at('mz')],
      [false, 'Udział w spotkaniu z klientem jako obserwator (' + wl('n-euvic') + ' to dobry przykład notatki)'],
      [false, 'Pierwsza poprawka w edytorze, najlepiej z listy ' + wl('n-edytor')],
      [false, 'Dyżur w parze z ' + at('pj')]
    ]) +
    '<h2>Dostępy</h2>' +
    table(['Dostęp', 'Kto nadaje', 'Stan'], [
      ['Platforma (rola użytkownika)', 'administrator organizacji', 'Nadany'],
      ['Klaster testowy', at('pj', true), 'Nadany'],
      ['Projekt PRJ-7 (odczyt)', at('ak', true), 'Nadany'],
      ['Klaster klienta', 'Euvic', 'Czeka na zgodę']
    ]) +
    figFlow([{ t: 'Konto', s: 'dzień 1', k: 'person' }, { t: 'Dostępy', s: 'dzień 1-2', k: 'project' }, { t: 'Pierwsze zadanie', s: 'tydzień 1', k: 'note' }, { t: 'Dyżur w parze', s: 'tydzień 2', k: 'topic' }],
      'Cztery kroki pierwszych dwóch tygodni.') +
    callout('info', 'Dobra praktyka', 'Każde pytanie, na które nie ma odpowiedzi w notatkach, zapisz jako nową notatkę i podlinkuj tutaj. Następna osoba już go nie zada.') +
    quote('Najlepszy onboarding to taki, po którym nowa osoba poprawia tę listę.', 'Anna Kowalska');

  // ----- Generated list: 2 400 metadata entries from combinatorial word lists -----
  var TOPICS = ['kolejka indeksowania', 'cache embeddingów', 'limity kontekstu', 'reranker w wyszukiwaniu', 'monitoring klastra Spark', 'migracja bazy wektorowej',
    'eksport do markdownu', 'import sejfu Obsidiana', 'transkrypcja spotkań', 'koszty inferencji', 'testy obciążeniowe bramy', 'polityka retencji', 'audyt dostępu',
    'słownik encji', 'synchronizacja między węzłami', 'kopie zapasowe', 'role w projektach', 'szablony notatek', 'wersjonowanie treści', 'tryb offline',
    'wyszukiwanie hybrydowe', 'streszczenia plików', 'graf wiedzy klienta', 'harmonogram wdrożenia', 'umowa SLA', 'szkolenie zespołu', 'plan migracji',
    'przegląd bezpieczeństwa', 'przypisy w odpowiedziach', 'filtr widoczności', 'historia wersji', 'wspólna edycja', 'załączniki w notatkach', 'tabele w edytorze',
    'dyktowanie', 'paleta komend', 'udostępnianie grupom', 'mosty do projektów', 'okno serwisowe', 'limity tokenów', 'kolejka zapytań', 'logi audytowe',
    'pulpit zużycia', 'aktualizacja węzłów'];
  var ASPECTS = ['wnioski', 'otwarte pytania', 'plan zmian', 'wyniki pomiarów', 'ryzyka', 'warianty', 'lista kontrolna', 'podsumowanie', 'co dalej', 'założenia'];
  var WITH = ['z Euvic', 'z zespołem danych', 'z działem sprzedaży', 'z zarządem', 'z działem prawnym', 'z dostawcą sprzętu', 'z zespołem bezpieczeństwa',
    'z klientem z sektora publicznego', 'z partnerem integracyjnym', 'z zespołem wsparcia', 'z opiekunem pilota', 'z administratorami klastra'];
  var TENDERS = ['Platforma AI', 'Asystent urzędnika', 'Archiwum cyfrowe', 'Portal wiedzy', 'System obiegu dokumentów', 'Rozbudowa centrum danych'];
  var PARTS = ['pytania do zamawiającego', 'wycena', 'harmonogram', 'lista załączników', 'analiza ryzyk', 'wymagania niefunkcjonalne', 'kryteria oceny', 'referencje'];
  var IDEAS = ['podgląd notatki po najechaniu na link', 'notatka dzienna z kalendarza', 'szybkie przypinanie', 'tagi podpowiadane z treści', 'widok osi czasu',
    'szablon notatki ze spotkania', 'streszczenie tygodnia jednym kliknięciem', 'graf tylko dla jednego projektu', 'tryb prezentacji', 'kolorowe etykiety folderów',
    'przypomnienia z listy zadań', 'eksport notatki do PDF', 'wklejanie tabel z arkusza', 'skróty do ostatnich notatek', 'wspólna notatka z dyżuru',
    'wyszukiwanie głosem', 'porównanie dwóch wersji obok siebie', 'automatyczne linki do osób', 'lista zadań z wielu notatek', 'ciemny i jasny motyw treści'];
  var THEMES = ['grafy wiedzy', 'architektura systemów', 'język polski w modelach', 'zarządzanie zespołem', 'typografia', 'historia informatyki'];
  var DISHES = ['zakwas na żurek', 'chleb na zakwasie', 'pierogi ruskie', 'barszcz czerwony', 'sernik krakowski', 'bigos'];
  var PLACES = ['Bieszczady', 'Gdańsk', 'Tatry', 'Wrocław', 'Kazimierz Dolny', 'Mazury'];
  var BOOKS = ['Myślenie systemowe', 'Sztuka pisania notatek', 'Praca głęboka', 'Projektowanie dla ludzi', 'Krótka historia grafów'];
  var TEAMS = ['platforma', 'edytor', 'wyszukiwanie', 'wdrożenia'];
  var FIRST = ['Piotr', 'Marta', 'Tomasz', 'Karolina'];
  var EXCERPTS = {
    'praca/spotkania': ['Omówiliśmy temat: {a}. {p} przygotuje szkic do {d}, reszta zespołu zgłasza uwagi w notatce.', 'Trzy ustalenia i jedna otwarta sprawa: {a}. Kolejna rozmowa {d}.', 'Agenda: {a}, {b}. Decyzja odłożona do czasu pomiarów.', 'Krótkie spotkanie, długa lista zadań. Najpilniejsze: {b}.'],
    'praca/architektura': ['Stan obecny, dwa warianty i rekomendacja. Najważniejsze ryzyko: {b}.', 'Pomiar na klastrze testowym: {n} zapytań, mediana {m} ms. Wniosek w ostatniej sekcji.', 'Krótki opis rozwiązania i lista pytań do zespołu. Powiązane: {b}.', 'Co zmieniamy i dlaczego. Skutki dla tematu: {b}.'],
    'praca/przetargi': ['Zestawienie punktów OPZ i naszych odpowiedzi. Termin: {d}.', 'Założenia do wyceny i lista ryzyk. Osoba odpowiedzialna: {p}.', 'Co wiemy, czego nie wiemy i o co trzeba zapytać zamawiającego do {d}.'],
    'praca': ['Lista kroków i osoby odpowiedzialne. Przegląd: {d}.', 'Procedura w pięciu punktach, sprawdzona na ostatnim wdrożeniu.', 'Plan z podziałem na dni. Największa niewiadoma: {a}.'],
    'dziennik': ['Rano {a}, po południu {b}. {k} zadania przeniesione na jutro.', 'Dzień spotkań. Do zapamiętania: {a}.', 'Spokojny dzień na porządki: {a}, potem przegląd notatek z tygodnia.', 'Dużo pisania, mało rozmów. Zamknięty temat: {b}.'],
    'pomysly': ['Szkic pomysłu i dwa pytania do zespołu. Mały koszt, do sprawdzenia na pilocie.', 'Skąd pomysł, co daje użytkownikowi i co trzeba by zmienić w edytorze.', 'Pomysł po rozmowie z klientem. Powiązany temat: {a}.'],
    'osobiste': ['Lista na później, uzupełniana w wolnych chwilach.', 'Krótkie notatki i kilka cytatów do zapamiętania.', 'Plan, budżet i rzeczy do spakowania.']
  };
  var FOLDER_WEIGHTS = [['praca/spotkania', 0.26], ['praca/architektura', 0.22], ['praca/przetargi', 0.12], ['praca', 0.06], ['dziennik', 0.18], ['pomysly', 0.09], ['osobiste', 0.07]];
  var FOLDER_TAGS = { 'praca/spotkania': ['spotkanie', 'decyzja'], 'praca/architektura': ['rag', 'tentagraf', 'vllm', 'decyzja'], 'praca/przetargi': ['przetarg', 'do-zrobienia'], 'praca': ['do-zrobienia'], 'dziennik': [], 'pomysly': ['pomysł'], 'osobiste': [] };
  var SHARED_SLOTS = [37, 301, 566, 842, 1109, 1377, 1640, 1903, 2171];
  var SHARED_BY = ['pj', 'mz', 'tw', 'kw', 'pj', 'mz', 'pj', 'tw', 'mz'];

  function cap(s) { return s.charAt(0).toUpperCase() + s.slice(1); }
  function generate(count) {
    var rnd = prng(20261202), used = {}, out = [], dayCursor = 6;
    notes.forEach(function (n) { used[n.title] = true; });
    function pick(arr) { return arr[Math.floor(rnd() * arr.length)]; }
    for (var i = 0; i < count; i++) {
      var r = rnd(), acc = 0, folder = 'praca';
      for (var f = 0; f < FOLDER_WEIGHTS.length; f++) { acc += FOLDER_WEIGHTS[f][1]; if (r < acc) { folder = FOLDER_WEIGHTS[f][0]; break; } }
      var back = 6 + Math.floor(Math.pow(rnd(), 1.7) * 690);
      if (folder === 'dziennik') { back = dayCursor; dayCursor += 1 + (rnd() < 0.25 ? 1 : 0); }
      var day = isoDay(TODAY_MS - back * DAY), dm = day.slice(8) + '.' + day.slice(5, 7), a = pick(TOPICS), b = pick(TOPICS), title, v = rnd();
      if (folder === 'praca/spotkania') {
        title = v < 0.36 ? 'Spotkanie ' + pick(WITH) + ' - ' + dm : v < 0.52 ? 'Status tygodniowy - ' + dm : v < 0.64 ? 'Retro sprintu ' + (4 + Math.floor((690 - back) / 14)) + ' - ' + pick(TEAMS) : v < 0.82 ? 'Warsztat: ' + a : 'Przegląd ' + pick(WITH) + ': ' + a;
      } else if (folder === 'praca/architektura') {
        title = v < 0.34 ? cap(a) + ' - ' + pick(ASPECTS) : v < 0.52 ? 'Decyzja: ' + a : v < 0.70 ? 'Analiza: ' + a : v < 0.86 ? 'Pomiar: ' + a + ' (' + dm + ')' : 'Notatka techniczna: ' + a;
      } else if (folder === 'praca/przetargi') {
        title = v < 0.5 ? pick(TENDERS) + ' - ' + pick(PARTS) : v < 0.75 ? 'Pytania do OPZ - ' + pick(TENDERS) : 'Wycena: ' + a;
      } else if (folder === 'praca') {
        title = v < 0.4 ? 'Plan tygodnia - ' + dm : v < 0.7 ? 'Procedura: ' + a : 'Lista kontrolna: ' + a;
      } else if (folder === 'dziennik') {
        title = 'Dziennik ' + day;
      } else if (folder === 'pomysly') {
        title = v < 0.6 ? 'Pomysł: ' + pick(IDEAS) : v < 0.85 ? 'Szkic: ' + pick(IDEAS) : 'Pomysł: ' + a + ' inaczej';
      } else {
        title = v < 0.25 ? 'Lista lektur - ' + pick(THEMES) : v < 0.45 ? 'Przepis: ' + pick(DISHES) : v < 0.65 ? 'Plan wyjazdu - ' + pick(PLACES) : v < 0.85 ? 'Notatki z książki: ' + pick(BOOKS) : 'Zakupy ' + dm;
      }
      if (used[title]) title += ' - ' + dm;
      var k = 2;
      while (used[title]) { title = title.replace(/ \(\d+\)$/, '') + ' (' + k + ')'; k++; }
      used[title] = true;

      var tagPool = FOLDER_TAGS[folder], noteTags = [];
      if (tagPool.length && rnd() < 0.72) noteTags.push(tagPool[0]);
      if (tagPool.length > 1 && rnd() < 0.3) { var extra = tagPool[1 + Math.floor(rnd() * (tagPool.length - 1))]; if (noteTags.indexOf(extra) < 0) noteTags.push(extra); }
      if (rnd() < 0.06 && noteTags.indexOf('do-zrobienia') < 0) noteTags.push('do-zrobienia');
      var tpl = pick(EXCERPTS[folder]), due = isoDay(TODAY_MS - (back - 7) * DAY);
      var excerpt = tpl.replace('{a}', a).replace('{b}', b).replace('{p}', pick(FIRST)).replace('{d}', due).replace('{n}', (2 + Math.floor(rnd() * 8)) * 100).replace('{m}', 140 + Math.floor(rnd() * 400)).replace('{k}', 2 + Math.floor(rnd() * 3));
      var note = { id: 'g-' + ('000' + (i + 1)).slice(-4), title: title, folder: folder, tags: noteTags, created: day + ' ' + pad(7 + Math.floor(rnd() * 5)) + ':' + pad(Math.floor(rnd() * 60)),
        modified: day + ' ' + pad(12 + Math.floor(rnd() * 9)) + ':' + pad(Math.floor(rnd() * 60)), version: 1 + Math.floor(rnd() * 18), words: 60 + Math.floor(rnd() * 1400), excerpt: cap(excerpt), links: [] };
      var pr = rnd();
      if (folder === 'praca/przetargi' && pr < 0.3) note.project = 'prj-12';
      else if (folder === 'praca/spotkania' && pr < 0.1) note.project = 'prj-7';
      else if (folder === 'praca/architektura' && pr < 0.08) note.project = 'prj-15';
      if (rnd() < 0.06) note.shared = [{ kind: 'group', id: rnd() < 0.7 ? 'g-platforma' : 'g-sprzedaz', role: 'read' }];
      if (rnd() < 0.05) note.hasImage = true;
      var slot = SHARED_SLOTS.indexOf(i);
      if (slot >= 0) { note.author = SHARED_BY[slot]; note.sharedWithMe = { role: slot % 3 === 0 ? 'edit' : 'read', at: day }; delete note.shared; }
      out.push(note);
    }
    return out;
  }
  generate(2400).forEach(function (n) { notes.push(n); byId[n.id] = n; });
  notes.forEach(function (n) { if (!n.author) n.author = 'ak'; if (!n.tags) n.tags = []; });

  // ----- Derived bodies for notes without a hand-written one -----
  var POINTS = ['Zakres jest uzgodniony, zostaje potwierdzić termin.', 'Pomiar powtarzamy po zmianie konfiguracji.', 'Wynik trafia do notatki zbiorczej zespołu.', 'Dwie osoby zgłosiły uwagi, obie uwzględnione.',
    'Decyzję podejmujemy po przeglądzie w przyszłym tygodniu.', 'Ryzyko opisane, na razie bez działań.', 'Wersja robocza, do uzupełnienia po rozmowie z klientem.', 'Do sprawdzenia na danych z pilota.'];
  var STEPS = ['Spisać ustalenia i rozesłać zespołowi', 'Uzupełnić brakujące liczby', 'Umówić krótką rozmowę podsumowującą', 'Dodać linki do powiązanych notatek', 'Sprawdzić uprawnienia odbiorców', 'Przenieść otwarte punkty do notatki dziennej'];
  function derive(n) {
    var rnd = prng(hash(n.id)), html = '<p class="nt-lead">' + n.excerpt + '</p>';
    (n.say || []).forEach(function (s) { html += '<p>' + s.replace(/\[\[([^\]]+)\]\]/g, function (m, id) { return wl(id); }) + '</p>'; });
    html += '<h2>Ustalenia</h2><ul>';
    var start = Math.floor(rnd() * POINTS.length);
    for (var i = 0; i < 3; i++) html += '<li>' + POINTS[(start + i * 3) % POINTS.length] + '</li>';
    html += '</ul><h2>Następne kroki</h2>';
    var s0 = Math.floor(rnd() * STEPS.length);
    html += tasks([[rnd() < 0.6, STEPS[s0 % STEPS.length]], [false, STEPS[(s0 + 2) % STEPS.length]], [false, STEPS[(s0 + 3) % STEPS.length]]]);
    var said = (n.say || []).join(' ');
    var rest = (n.links || []).filter(function (id) { return byId[id] && said.indexOf('[[' + id + ']]') < 0; });
    if (rest.length) html += '<h2>Powiązane</h2><p>Zobacz też: ' + rest.map(function (id) { return wl(id); }).join(', ') + '.</p>';
    return html;
  }
  function contentOf(id) {
    if (content[id] === undefined) { var n = byId[id]; if (!n) return ''; content[id] = derive(n); }
    return content[id];
  }

  // ----- Link index: derived from wiki-links in bodies (hand-written) or from `links` (metadata only) -----
  var linksOut = {}, linksIn = {}, written = {};
  Object.keys(content).forEach(function (id) { written[id] = true; });
  function idsIn(html, attr) {
    var re = new RegExp(attr + '="([^"]+)"', 'g'), m, seen = {}, out = [];
    while ((m = re.exec(html))) { if (!seen[m[1]]) { seen[m[1]] = true; out.push(m[1]); } }
    return out;
  }
  var unlisted = [];
  function linksOf(n) {
    var out = written[n.id] ? idsIn(content[n.id], 'data-note') : (n.links || []);
    return out.length ? out.filter(function (id) { return byId[id] && id !== n.id; }) : out;
  }
  function reindex() {
    linksOut = {}; linksIn = {};
    for (var i = 0; i < notes.length; i++) {
      var n = notes[i], out = linksOf(n);
      if (!out.length) continue;
      linksOut[n.id] = out;
      for (var j = 0; j < out.length; j++) (linksIn[out[j]] = linksIn[out[j]] || []).push(n.id);
    }
    // a note registered with {listed: false} keeps its own outgoing links but is nobody's backlink
    unlisted.forEach(function (u) { var out = linksOf(u); if (out.length) linksOut[u.id] = out; });
  }
  reindex();
  // Words are counted the way the text reads: only block-level tags separate words. An inline element (link, mention,
  // bold) glued to punctuation or to the rest of a word must not add one.
  var BLOCK_TAG = /<\/?(?:p|div|h[1-6]|ul|ol|li|table|thead|tbody|tr|td|th|blockquote|pre|figure|figcaption|section|aside|header|footer|label|input|img|br|hr)\b[^>]*>/gi;
  function wordCount(html) {
    var text = html.replace(/<svg[\s\S]*?<\/svg>/g, ' ').replace(BLOCK_TAG, ' ').replace(/<[^>]+>/g, '').replace(/&nbsp;/g, ' ').replace(/&[a-z#0-9]+;/gi, 'x');
    var m = text.match(/\S+/g);
    return m ? m.length : 0;
  }
  notes.slice(0, HAND_COUNT).forEach(function (n) { n.words = wordCount(contentOf(n.id)); });

  // ----- Scopes and counts -----
  var recentIds = null, folderSets = null;
  // A folder scope covers the folder and everything below it. Ids stay stable when a folder is renamed or moved,
  // so membership follows the parent chain, not the shape of the id.
  function folderSet(id) {
    if (!folderSets) folderSets = {};
    var set = folderSets[id];
    if (!set) {
      set = folderSets[id] = {};
      (function walk(f) { set[f] = true; for (var i = 0; i < folders.length; i++) if (folders[i].parent === f) walk(folders[i].id); })(id);
    }
    return set;
  }
  function recentSet() {
    if (recentIds) return recentIds;
    recentIds = {};
    notes.filter(function (n) { return !n.trashed; }).sort(function (a, b) { return a.modified < b.modified ? 1 : -1; }).slice(0, 20).forEach(function (n) { recentIds[n.id] = true; });
    return recentIds;
  }
  function inScope(n, scope) {
    var i = scope.indexOf(':'), kind = scope.slice(0, i), val = scope.slice(i + 1);
    if (kind === 'view') {
      if (val === 'trash') return !!n.trashed;
      if (n.trashed) return false;
      if (val === 'pinned') return !!n.pinned;
      if (val === 'shared') return !!n.sharedWithMe;
      if (val === 'recent') return !!recentSet()[n.id];
      return true;
    }
    if (n.trashed) return false;
    if (kind === 'folder') return !!folderSet(val)[n.folder];
    if (kind === 'tag') return n.tags.indexOf(val) >= 0;
    if (kind === 'project') return n.project === val;
    return false;
  }
  function count(scope) {
    var c = 0;
    for (var i = 0; i < notes.length; i++) if (inScope(notes[i], scope)) c++;
    return c;
  }
  function scopeLabel(scope) {
    var i = scope.indexOf(':'), kind = scope.slice(0, i), val = scope.slice(i + 1);
    if (kind === 'view') return { all: 'Wszystkie notatki', pinned: 'Przypięte', recent: 'Ostatnie', shared: 'Udostępnione mi', trash: 'Kosz' }[val];
    if (kind === 'folder') return folderPath(val).join(' / ') || 'Bez folderu';
    if (kind === 'tag') return '#' + val;
    if (kind === 'project') { var p = projectById(val); return p ? p.code + ' · ' + p.name : val; }
    return scope;
  }
  function folderById(id) { for (var i = 0; i < folders.length; i++) if (folders[i].id === id) return folders[i]; return null; }
  function projectById(id) { for (var i = 0; i < projects.length; i++) if (projects[i].id === id) return projects[i]; return null; }
  function folderPath(id) {
    var out = [], f = folderById(id);
    while (f) { out.unshift(f.name); f = f.parent ? folderById(f.parent) : null; }
    return out;
  }
  function fmtInt(n) { return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, NBSP); }
  function fmtDate(stamp) { return stamp.slice(0, 10) === TODAY ? stamp.slice(11) : stamp.slice(0, 10); }

  // ----- Graph generator (N04): typed nodes in clusters, hand-written notes keep their titles and real links -----
  var ORGS = ['Euvic', 'Urząd Miasta', 'Ministerstwo Cyfryzacji', 'Politechnika', 'Bank Spółdzielczy', 'Szpital Wojewódzki', 'Operator sieci', 'Dostawca sprzętu', 'Kancelaria prawna', 'Integrator systemów'];
  var LAST = ['Nowak', 'Wiśniewska', 'Kamiński', 'Lewandowska', 'Dąbrowski', 'Szymańska', 'Woźniak', 'Kozłowska', 'Mazur', 'Krawczyk', 'Piotrowski', 'Grabowska'];
  var NAMES = ['Adam', 'Ewa', 'Jan', 'Zofia', 'Paweł', 'Agnieszka', 'Michał', 'Joanna', 'Krzysztof', 'Magdalena'];
  function makeGraph(opts) {
    opts = opts || {};
    var total = opts.nodes || 3000, wanted = opts.edges || total * 3, rnd = prng(opts.seed || 3000 + total);
    var clusters = folders.map(function (f) { return { id: 'folder:' + f.id, label: folderPath(f.id).join(' / '), kind: 'folder' }; })
      .concat(projects.map(function (p) { return { id: 'project:' + p.id, label: p.code + ' · ' + p.name, kind: 'project' }; }));
    var clusterIndex = {};
    clusters.forEach(function (c, i) { clusterIndex[c.id] = i; });
    var nodes = [], index = {}, members = clusters.map(function () { return []; });
    function add(kind, label, cluster, extra) {
      var node = { id: nodes.length, kind: kind, label: label, cluster: cluster };
      if (extra) for (var k in extra) node[k] = extra[k];
      nodes.push(node); members[cluster].push(node.id);
      return node.id;
    }
    function clusterOf(n) { return clusterIndex[n.project ? 'project:' + n.project : 'folder:' + n.folder]; }
    var hand = notes.slice(0, HAND_COUNT).filter(function (n) { return !n.trashed; });
    hand.forEach(function (n) { index[n.id] = add('note', n.title, clusterOf(n), { noteId: n.id, owner: n.author }); });
    projects.forEach(function (p) { index[p.id] = add('project', p.code + ' · ' + p.name, clusterIndex['project:' + p.id], { projectId: p.id }); });
    tags.forEach(function (t, i) { index['tag:' + t.id] = add('tag', '#' + t.id, i % clusters.length, { tagId: t.id }); });
    people.forEach(function (p, i) { index['person:' + p.id] = add('person', p.name, (i * 2) % clusters.length, { personId: p.id }); });
    var fixed = nodes.length, room = Math.max(0, total - fixed);
    var nOrg = Math.round(room * 0.04), nTopic = Math.round(room * 0.13), nPerson = Math.round(room * 0.05), nNote = room - nOrg - nTopic - nPerson;
    var gen = notes.length - HAND_COUNT, i;
    for (i = 0; i < nNote; i++) {
      var src = notes[HAND_COUNT + (i % gen)], round = Math.floor(i / gen);
      add('note', round ? src.title + ' (' + (round + 1) + ')' : src.title, clusterOf(src), { noteId: round ? null : src.id, owner: src.author });
    }
    for (i = 0; i < nOrg; i++) add('org', ORGS[i % ORGS.length] + (i >= ORGS.length ? ' ' + (Math.floor(i / ORGS.length) + 1) : ''), Math.floor(rnd() * clusters.length));
    for (i = 0; i < nTopic; i++) add('topic', i < TOPICS.length ? TOPICS[i] : TOPICS[i % TOPICS.length] + ' - ' + ASPECTS[Math.floor(i / TOPICS.length) % ASPECTS.length], Math.floor(rnd() * clusters.length));
    for (i = 0; i < nPerson; i++) add('person', NAMES[i % NAMES.length] + ' ' + LAST[Math.floor(i / NAMES.length + i) % LAST.length], Math.floor(rnd() * clusters.length));

    var pairs = [], seen = {}, degree = new Uint16Array(nodes.length);
    function link(a, b) {
      if (a === b || a === undefined || b === undefined) return;
      var key = a < b ? a * 65536 * 16 + b : b * 65536 * 16 + a;
      if (seen[key]) return;
      seen[key] = true; pairs.push(a, b); degree[a]++; degree[b]++;
    }
    hand.forEach(function (n) {
      (linksOut[n.id] || []).forEach(function (id) { link(index[n.id], index[id]); });
      n.tags.forEach(function (t) { link(index[n.id], index['tag:' + t]); });
      if (n.project) link(index[n.id], index[n.project]);
      mentionsOf(n.id).forEach(function (p) { link(index[n.id], index['person:' + p]); });
    });
    var guard = 0;
    while (pairs.length / 2 < wanted && guard++ < wanted * 6) {
      var a = Math.floor(rnd() * nodes.length), pool = rnd() < 0.72 ? members[nodes[a].cluster] : null;
      // squaring the draw favours low indexes, so early nodes of a cluster become its hubs
      var b = pool ? pool[Math.floor(rnd() * rnd() * pool.length)] : Math.floor(rnd() * rnd() * nodes.length);
      link(a, b);
    }
    var kinds = {};
    nodes.forEach(function (n, j) { n.degree = degree[j]; kinds[n.kind] = (kinds[n.kind] || 0) + 1; });
    return { nodes: nodes, edges: Uint32Array.from(pairs), clusters: clusters, kinds: kinds };
  }
  function mentionsOf(id) { return written[id] || content[id] ? idsIn(contentOf(id), 'data-person') : []; }

  window.NT_DATA = {
    today: TODAY, me: 'ak', handCount: HAND_COUNT,
    people: people, groups: groups, projects: projects, folders: folders, tags: tags, notes: notes,
    note: function (id) { return byId[id] || null; },
    person: function (id) { return personById[id] || null; },
    group: function (id) { for (var i = 0; i < groups.length; i++) if (groups[i].id === id) return groups[i]; return null; },
    project: projectById, folder: folderById, folderPath: folderPath,
    contentOf: contentOf,
    setContent: function (id, html) { content[id] = html; written[id] = true; var n = byId[id]; if (n) n.words = wordCount(html); reindex(); },
    addNote: function (n) { notes.unshift(n); byId[n.id] = n; recentIds = null; },
    // Makes a note known to note(id), contentOf(id) and the link index. Missing fields get defaults; `content` (HTML) is stored
    // as the body. With {listed: false} the note stays out of `notes`: no list, count, palette or backlink shows it.
    // Registering again (the same object or a new one under the same id) moves the note to the collection asked for:
    // it is never in both, and a note that stays where it was keeps its place in the list.
    registerNote: function (n, opts) {
      var listed = !(opts && opts.listed === false), html = n.content;
      delete n.content;
      if (!n.tags) n.tags = [];
      if (!n.links) n.links = [];
      if (!n.author) n.author = 'ak';
      if (!n.folder || !folderById(n.folder)) n.folder = 'pomysly';
      if (!n.created) n.created = TODAY + ' 12:00';
      if (!n.modified) n.modified = n.created;
      if (!n.version) n.version = 1;
      if (n.title === undefined) n.title = '';
      if (n.excerpt === undefined) n.excerpt = '';
      var known = byId[n.id];
      var drop = function (list, item) { var at = list.indexOf(item); if (at >= 0) list.splice(at, 1); };
      if (known && known !== n) { drop(notes, known); drop(unlisted, known); }
      drop(listed ? unlisted : notes, n);
      byId[n.id] = n;
      if (listed) { if (notes.indexOf(n) < 0) notes.unshift(n); } else if (unlisted.indexOf(n) < 0) unlisted.push(n);
      recentIds = null;
      if (html !== undefined) { content[n.id] = html; written[n.id] = true; n.words = wordCount(html); }
      else if (n.words === undefined) n.words = wordCount(contentOf(n.id));
      reindex();
      return n;
    },
    touch: function () { recentIds = null; folderSets = null; },
    outgoing: function (id) { return linksOut[id] || []; },
    incoming: function (id) { return linksIn[id] || []; },
    mentionsOf: mentionsOf,
    presenceOf: function (id) { var n = byId[id]; return (n && n.present) || []; },
    inScope: inScope, count: count, scopeLabel: scopeLabel,
    fmtInt: fmtInt, fmtDate: fmtDate, wordCount: wordCount,
    makeGraph: makeGraph
  };
})();
