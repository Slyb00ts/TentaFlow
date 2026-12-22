// ===== File: data-pm.js - PJ_DATA.pm: records of the PM tools (P38 Rytm zespołu, P39 Wymagania, P40 Zasoby) =====
// Loaded after data.js by the screens that need it. Everything here is derived from what the project already records
// (task history, MR, pipelines, test verdicts, time, the schedule); a person types only a note, a blocker or a risk.
// Days: NOW is Thursday 2026-12-03, day 9 of 10 of Sprint 49; the weekly report covers week 48 (23.11 - 27.11).
(function () {
  'use strict';
  var D = window.PJ_DATA;

  // ----- Daily: per person what moved since yesterday, what is in progress, what blocks -----
  // since: [icon, text, entity ref]; now: task keys; blockers: {id, text, waits (entity ref or person id), since}
  var daily = {
    nextapp: {
      day: '2026-12-03', prev: '2026-12-02', at: '9:30', model: 'qwen3-coder (lokalny)',
      summary: [
        'Wczoraj zespół przesunął 4 zadania dalej i otworzył 2 MR do przeglądu; sprint kończy się jutro, a zostały 34 z 43 punktów: 6 zadań (20 pkt) czeka w review albo w testach.',
        'NA-231 (Import OPC) czeka na review !481 u Marka drugi dzień, a od tej poprawki zależy backport do 2.4.4 dla Energetyki (EC-118).',
        'NA-228 wróciło z testów: pipeline !479 jest czerwony na e2e-tablica, więc Ewa nie zamknie rundy wydania 2.5.0 przed poprawką.',
        'NA-220 (jQuery 3.7.1) nadal w „Do zrobienia”, a zamyka znalezisko F-1039 wymagane przez bramkę bezpieczeństwa wydania.',
        'Jan jest nieobecny 07-08.12, więc NA-230 i NA-227 trzeba domknąć jutro albo przekazać.'
      ],
      people: [
        { who: 'mn', since: [['git-branch', 'NA-228 przeszło do kroku Testy', 'task:NA-228'], ['x-circle', 'Pipeline !479 czerwony: e2e-tablica', 'mr:mr-479'], ['check', 'NA-225 zamknięte: rola Audytor tylko do odczytu', 'task:NA-225']],
          now: ['NA-228', 'NA-232', 'NA-220'], blockers: [], load: 96 },
        { who: 'pz', since: [['git-branch', 'MR !481 otwarty: backport NA-231 do 2.4', 'mr:mr-481'], ['code', '4 commity: paczki importu OPC', 'task:NA-231']],
          now: ['NA-231', 'NA-222'], blockers: [{ id: 'b-1', text: 'NA-231 czeka na review !481', waits: 'mn', since: '2026-12-02' }], load: 88 },
        { who: 'ps', since: [['check', 'MR !477 zatwierdzony: autoryzacja eksportu raportów', 'mr:mr-477'], ['code', '2 commity: filtr strefy zasilania', 'task:NA-229']],
          now: ['NA-219', 'NA-229'], blockers: [], load: 61 },
        { who: 'ew', since: [['flask', '14 przypadków zaliczonych w rundzie 2.5.0-rc2', 'release:2.5.0'], ['x-circle', 'NA-228: werdykt „do poprawy”, runda 2', 'task:NA-228']],
          now: ['NA-228', 'NA-222'], blockers: [{ id: 'b-2', text: 'Runda 2.5.0 stoi do poprawki !479', waits: 'mr:mr-479', since: '2026-12-02' }], load: 84 },
        { who: 'jw', since: [['git-branch', 'MR !478 otwarty: podpis cosign i provenance SLSA', 'mr:mr-478']], now: ['NA-227', 'NA-230'], blockers: [], load: 64, absence: 'nieobecny 07-08.12' },
        { who: 'tl', since: [['edit', 'Makiety widoku struktury przełożonych w wersji 2', 'task:NA-226']], now: ['NA-226'], blockers: [{ id: 'b-3', text: 'Czeka na decyzję PM: zakres NA-226 w 2.5 czy 2.6', waits: 'ak', since: '2026-12-01' }], load: 58 },
        { who: 'kd', since: [['rocket', 'Kandydat 2.5.0-rc2 zbudowany i podpisany', 'release:2.5.0']], now: [], blockers: [], load: 72, note: 'Przegląd wydania 2.5.0 dziś 14:00' },
        { who: 'jm', since: [['shield', 'F-1042 bez decyzji: bramka bezpieczeństwa 2.5.0 czeka', 'finding:F-1042']], now: ['NA-219'], blockers: [], load: 91 },
        { who: 'ag-dev', agent: true, since: [['git-branch', 'MR !482 otwarty: pauza zegara SLA (NA-224)', 'mr:mr-482']], now: ['NA-224'], blockers: [{ id: 'b-4', text: 'Scalenie zatwierdza człowiek: !482 czeka na Marka', waits: 'mn', since: '2026-12-02' }] },
        { who: 'ag-explore', agent: true, since: [['bug', 'Zgłoszony NA-233: błąd 500 po dwukrotnym kliknięciu Zapisz', 'task:NA-233']], now: ['NA-233'], blockers: [] }
      ],
      // tasks that have sat in one step longer than the threshold of the project (3 working days)
      stalled: [['NA-220', 5, 'Do zrobienia'], ['NA-231', 4, 'Code review'], ['NA-226', 4, 'Projekt UI']]
    },
    wd: {
      day: '2026-12-03', prev: '2026-12-02', at: '10:00', model: 'qwen3-coder (lokalny)',
      summary: [
        'Migracja próbna (WD-15) jest na 70% i kończy się 09.12 zamiast 04.12; odchylenie strumienia Migracja danych to nadal 3 dni robocze.',
        'Klient dalej nie dał dostępu do bazy źródłowej: bez niego weryfikacja danych (WD-16) nie ruszy 07.12.',
        'Integracja SDP (WD-17) na 85%, a Integracja EMI (WD-18) na 50% przy terminie 11.12.',
        'Szkolenia administratorów 08-09.12: materiały gotowe w 90%, Tomasz domyka je jutro.'
      ],
      people: [
        { who: 'pz', since: [['database', 'Migracja próbna: 14 z 20 tabel przeniesionych', 'task:WD-15']], now: ['WD-15'], blockers: [{ id: 'b-5', text: 'Brak dostępu do bazy źródłowej klienta', waits: 'person:pawlak', since: '2026-11-30' }], load: 88 },
        { who: 'jw', since: [['server', 'Środowisko produkcyjne: sieć i certyfikaty gotowe', 'task:WD-13']], now: ['WD-13'], blockers: [], load: 64, absence: 'nieobecny 07-08.12' },
        { who: 'ps', since: [['plug', 'Integracja SDP: mapowanie kategorii zaliczone na teście', 'task:WD-17']], now: ['WD-17'], blockers: [], load: 61 },
        { who: 'mn', since: [['plug', 'Integracja EMI: odczyt Modbus działa, BACnet w toku', 'task:WD-18']], now: ['WD-18'], blockers: [], load: 96 },
        { who: 'tl', since: [['book', 'Materiały szkoleniowe: 9 z 10 rozdziałów', 'task:WD-19']], now: ['WD-19'], blockers: [], load: 58 }
      ],
      stalled: [['WD-15', 4, 'Implementacja']]
    }
  };

  // ----- Weekly report: numbers of the week, a draft the PM approves and sends -----
  var weekly = {
    nextapp: {
      week: 48, from: '2026-11-23', to: '2026-11-27', drafted: '2026-11-30T07:00', state: 'szkic', context: 'Sprint 49, dni 1-5',
      kpis: [['Dowiezione', '9', 'zadań · 21 pkt', '+2 vs tydzień 47', 'ok'], ['Średni czas realizacji', '3,2', 'dnia', '-0,4 dnia', 'ok'], ['Zadania stojące', '3', 'powyżej 3 dni', 'bez zmiany', 'warn'], ['Naruszenia SLA', '1', 'z 7 zgłoszeń', 'EC-118 · rozwiązanie zagrożone', 'bad']],
      draft: [
        'W tygodniu 48 zespół dowiózł 9 zadań (21 punktów) i skrócił średni czas realizacji do 3,2 dnia. Najważniejsze: NA-224 ma gotowy MR !482 od Agenta programisty, a NA-228 trafiło do testów.',
        'Zgłoszenie EC-118 Energetyki ma zagrożony termin rozwiązania: poprawka wejdzie w 2.4.4 (10.12), dwa dni po terminie z umowy (08.12). NA-231 przeszło dwie rundy testów i zależy od review !481.',
        'Dla wydania 2.5.0 (15.12) największym ryzykiem pozostaje bramka bezpieczeństwa: F-1042 czeka na decyzję, a NA-220 zamykające F-1039 nie ruszyło. Bez podatności Critical i High w wspieranych liniach.'
      ],
      cycle: [4.1, 3.9, 3.8, 3.6, 3.6, 3.2],
      pingpong: [['NA-231', 3, ['indeks wierszy - za mało', 'brak poprawki w pętli', 'runda 3 w toku']], ['NA-228', 2, ['kafelki mocy poza zakresem', 'runda 2: e2e-tablica']]],
      milestone: { label: 'Wydanie 2.5.0', date: '2026-12-15', ref: 'release:2.5.0' },
      archive: [[47, '2026-11-23', 'ak', 'wysłany'], [46, '2026-11-16', 'ak', 'wysłany'], [45, '2026-11-09', 'ak', 'wysłany'], [44, '2026-11-02', 'ak', 'wysłany']],
      recipients: [['Kanał projektu NextApp', 'chat', true], ['Magdalena Kamińska · Dyrektor Działu Realizacji', 'mail', true], ['Zarząd (grupa)', 'mail', false]]
    },
    wd: {
      week: 48, from: '2026-11-23', to: '2026-11-27', drafted: '2026-11-30T07:00', state: 'szkic', context: 'Harmonogram wdrożenia, tydzień 7 z 14',
      kpis: [['Postęp planu', '58', '%', 'plan bazowy: 62%', 'warn'], ['Odchylenie', '3', 'dni rob.', 'strumień Migracja danych', 'warn'], ['Kamienie milowe', '1', 'z 3 dotrzymany', 'następny: szkolenia 08.12', 'ok'], ['Zadania stojące', '1', 'powyżej 3 dni', 'WD-15 · migracja próbna', 'warn']],
      draft: [
        'W tygodniu 48 ruszyły środowisko produkcyjne, migracja próbna i integracja EMI. Plan jest wykonany w 58% przy 62% w planie bazowym.',
        'Strumień Migracja danych ma 3 dni robocze opóźnienia z przyczyny po stronie klienta: brak dostępu do bazy źródłowej. Go-live 12.01 pozostaje w zasięgu, bufor zmalał z 5 do 2 dni.',
        'W przyszłym tygodniu: szkolenia administratorów (08-09.12) i start weryfikacji danych z klientem, o ile dostęp do bazy będzie do piątku.'
      ],
      cycle: [], pingpong: [],
      milestone: { label: 'Szkolenia administratorów', date: '2026-12-08', ref: 'milestone:ms-train' },
      archive: [[47, '2026-11-23', 'ak', 'wysłany'], [46, '2026-11-16', 'ak', 'wysłany']],
      // the client has no account in TentaFlow: the client version leaves as a PDF by e-mail, without internal numbers
      recipients: [['Kanał projektu', 'chat', true], ['Magdalena Kamińska · Dyrektor Działu Realizacji', 'mail', true], ['Agnieszka Pawlak · Energetyka (wersja dla klienta, PDF)', 'client', false]]
    }
  };

  // ----- Sprint in progress: goal, burndown, velocity, review -----
  var sprint = {
    nextapp: {
      name: 'Sprint 49', goal: 'Kandydat 2.5.0-rc2 bez błędów blokujących: Import OPC stabilny przy dużych arkuszach, kafelki mocy w widoku szafy.',
      committed: 40, added: 3,
      // points left at the end of each day; null = day not finished yet
      burn: [40, 43, 41, 41, 40, 38, 38, 36, 34, null],
      velocity: [['S44', 24, 26], ['S45', 28, 25], ['S46', 27, 27], ['S47', 30, 26], ['S48', 29, 28], ['S49', 40, null]],
      scope: [['+', 'NA-232', '01.12', 'błąd zgłoszony przez Energetykę'], ['+', 'NA-220', '30.11', 'wymagane przez bramkę bezpieczeństwa']],
      retro: [
        { id: 'ra-1', text: 'Review MR w ciągu 1 dnia roboczego: reguła i przypomnienie w Skrzynce', owner: 'mn', task: null, from: 'Sprint 48' },
        { id: 'ra-2', text: 'Testy e2e tablicy szaf na nowym runnerze przed każdym kandydatem', owner: 'jw', task: 'NA-230', from: 'Sprint 48' },
        { id: 'ra-3', text: 'Zadania bezpieczeństwa wchodzą do sprintu w pierwszym tygodniu', owner: 'jm', task: null, from: 'Sprint 47' }
      ]
    }
  };

  // ----- Risk register: the risks of data.js, with what a register needs -----
  var EXTRA = {
    'r-ec118': { project: 'ec', prob: 3, impact: 2, plan: 'Uzgodnić z Energetyką przyjęcie poprawki w 2.4.4 albo obejście do 08.12', review: '2026-12-04', state: 'otwarte' },
    'r-gate': { project: 'nextapp', prob: 2, impact: 3, plan: 'Decyzja PSO w sprawie F-1042 do 05.12; plan B: wyjątek z terminem', review: '2026-12-05', state: 'otwarte' },
    'r-migr': { project: 'wd', prob: 3, impact: 2, plan: 'Eskalacja do dyrektor IT klienta; równolegle migracja na kopii z 15.11', review: '2026-12-04', state: 'otwarte' },
    'r-23': { project: 'nextapp', prob: 2, impact: 2, plan: 'Oferta migracji 2.3 → 2.4 dla Wodociągów (szansa w Sprzedaży)', review: '2026-12-10', state: 'ograniczone' }
  };
  D.risks.forEach(function (r) { var x = EXTRA[r.id]; for (var k in x) r[k] = x[k]; r.since = '2026-11-20'; });
  [
    { id: 'r-urlop', level: 'medium', title: 'Jan Wójcik nieobecny 07-08.12 tuż przed instalacją 2.5.0 na teście klienta', ref: 'project:wd', owner: 'ak', project: 'wd', prob: 2, impact: 2, plan: 'Paweł Szymański przejmuje środowisko produkcyjne na 2 dni', review: '2026-12-04', state: 'ograniczone', since: '2026-11-27' },
    { id: 'r-uat', level: 'high', title: 'Testy akceptacyjne (UAT) w okresie świątecznym: dostępność osób klienta', ref: 'project:wd', owner: 'ak', project: 'wd', prob: 2, impact: 3, plan: 'Potwierdzić skład zespołu UAT klienta do 10.12; rezerwowy termin 04-08.01', review: '2026-12-10', state: 'otwarte', since: '2026-12-01' },
    { id: 'r-opc', level: 'medium', title: 'Wydajność importu OPC przy arkuszach powyżej 100 tys. wierszy po 3 rundach testów', ref: 'task:NA-231', owner: 'pz', project: 'nextapp', prob: 2, impact: 2, plan: 'Import w paczkach po 10 tys. wierszy; test obciążeniowy przed rc3', review: '2026-12-08', state: 'otwarte', since: '2026-11-25' },
    { id: 'r-sso', level: 'low', title: 'SSO Entra ID dla Szpitala startuje dopiero w sprincie 52', ref: 'commitment:c-sso', owner: 'ak', project: 'nextapp', prob: 1, impact: 2, plan: 'Analiza wymagań w sprincie 50, żeby nie zaczynać od zera', review: '2026-12-17', state: 'otwarte', since: '2026-11-18' }
  ].forEach(function (r) { r.kind = 'risk'; D.risks.push(r); });

  // ----- Requirements and the plan proposal of the deployment (P39) -----
  // sources: items of Dane the analysis read; req: [id, strength, type, quote, source, tasks, estimate h, state]
  var REQ_TYPES = { f: 'funkcjonalne', n: 'niefunkcjonalne', o: 'organizacyjne', p: 'prawne', b: 'bezpieczeństwa' };
  var req = {
    wd: {
      model: 'qwen3-coder (lokalny)', started: '2026-10-02T10:08', done: '2026-10-02T10:31', approved: { at: '2026-10-05T14:20', by: 'ak', baseline: 'Plan v1' },
      sources: [
        { id: 's-opz', name: 'OPZ - opis przedmiotu zamówienia.pdf', type: 'pdf', meta: '184 str. · 122 fragmenty · 2 skany rozpoznane OCR', found: 96 },
        { id: 's-umowa', name: 'Umowa UM-2025-031.pdf', type: 'pdf', meta: '38 str. · 15 paragrafów', found: 23, item: 'wd-1' },
        { id: 's-wym', name: 'Załącznik nr 3 - wymagania.xlsx', type: 'xlsx', meta: '3 arkusze · 412 wierszy', found: 18 },
        { id: 's-harm', name: 'Harmonogram ramowy zamawiającego.docx', type: 'docx', meta: '6 str. · 9 terminów', found: 0 }
      ],
      other: [{ name: 'Protokół odbioru.pdf', type: 'pdf', meta: '12 str.' }, { name: 'Konfiguracja instalacji.docx', type: 'docx', meta: '21 str.' }, { name: 'Lista kontaktów.xlsx', type: 'xlsx', meta: '1 arkusz · 48 wierszy' }],
      stages: [['Przygotowanie', 'parsowanie PDF, Word i Excel, OCR skanów, tabele jako tabele', '122 fragmenty'], ['Ekstrakcja', 'wymagania, terminy i warunki z dosłownym cytatem i adresem w dokumencie', '137 wymagań'], ['Scalanie', 'duplikaty między dokumentami, sprzeczności, pytania', '14 pytań'], ['Planowanie', 'strumienie, kamienie milowe, zadania, zależności, potrzebne funkcje', '14 zadań'], ['Krytyk', 'każde MUSI ma zadanie, każde zadanie ma źródło, daty zgodne z dokumentami, brak cykli', '2 luki']],
      totals: { req: 137, questions: 14, streams: 5, milestones: 3, tasks: 14, gaps: 2 },
      list: [
        ['W-012', 'MUSI', 'f', 'System musi prezentować rozmieszczenie urządzeń w szafach w widoku 2D z dokładnością do jednostki U.', 'OPZ s. 31, pkt 3.2.1', ['WD-22'], [24, 40], 'przyjęte'],
        ['W-027', 'MUSI', 'f', 'Wykonawca przeniesie dane inwentaryzacyjne z arkuszy zamawiającego (ok. 14 tys. urządzeń) i potwierdzi ich kompletność protokołem.', 'OPZ s. 42, pkt 4.3.2', ['WD-14', 'WD-15', 'WD-16', 'WD-24'], [120, 160], 'do decyzji', 'najszerszy szacunek w szkicu: 14 tys. urządzeń bez próbki danych źródłowych'],
        ['W-031', 'MUSI', 'f', 'Integracja z systemem ServiceDesk Plus w zakresie zgłoszeń i kategorii.', 'Załącznik nr 3, arkusz Integracje, w. 12', ['WD-17'], [60, 90], 'przyjęte'],
        ['W-033', 'MUSI', 'f', 'Odczyt parametrów zasilania i chłodzenia protokołami Modbus TCP i BACnet/IP.', 'Załącznik nr 3, arkusz Integracje, w. 18', ['WD-18'], [80, 120], 'do decyzji', 'dwa protokoły w jednym wymaganiu, a w szkicu jedno zadanie'],
        ['W-042', 'MUSI', 'n', 'Dostępność systemu w środowisku produkcyjnym nie niższa niż 99,5% w skali miesiąca.', 'Umowa § 9 ust. 2', ['WD-13'], [16, 24], 'sprzeczne', 'OPZ s. 77, pkt 6.1 podaje 99,9%'],
        ['W-048', 'MUSI', 'b', 'Dostęp administracyjny wyłącznie z uwierzytelnianiem wieloskładnikowym.', 'OPZ s. 81, pkt 6.4.3', ['WD-13'], [8, 16], 'do decyzji', 'dokument nie wskazuje metody drugiego składnika'],
        ['W-055', 'MUSI', 'o', 'Szkolenie dla 6 administratorów (2 dni) przed odbiorem środowiska produkcyjnego.', 'Umowa § 6 ust. 4', ['WD-19', 'WD-20'], [32, 40], 'przyjęte'],
        ['W-056', 'POWINIEN', 'o', 'Szkolenie dla operatorów w formie warsztatów na danych zamawiającego.', 'OPZ s. 102, pkt 8.2', ['WD-21'], [16, 24], 'poprawione'],
        ['W-061', 'MUSI', 'p', 'Odbiór końcowy po pozytywnych testach akceptacyjnych, nie później niż 15.01.2027.', 'Umowa § 5 ust. 1', ['WD-23'], [40, 60], 'do decyzji', 'twardy termin z umowy: szkic kończy prace 4 dni wcześniej'],
        ['W-070', 'MUSI', 'n', 'Czas odpowiedzi widoku szafy poniżej 2 s przy 500 jednoczesnych użytkownikach.', 'OPZ s. 78, pkt 6.2', [], null, 'luka'],
        ['W-074', 'MOŻE', 'f', 'Eksport raportu zajętości szaf do formatu PDF.', 'Załącznik nr 3, arkusz Raporty, w. 7', [], null, 'poza zakresem', 'pozycja roadmapy produktu NextApp (2.6), nie wdrożenia'],
        ['W-088', 'MUSI', 'b', 'Dziennik zdarzeń administracyjnych przechowywany co najmniej 24 miesiące.', 'OPZ s. 83, pkt 6.4.7', [], null, 'luka']
      ],
      questions: [
        { id: 'q-1', tag: 'Sprzeczność', text: 'Umowa § 9 ust. 2 wymaga dostępności 99,5%, a OPZ pkt 6.1 podaje 99,9%. Która wartość obowiązuje?', src: 'Umowa § 9 ust. 2 · OPZ s. 77', state: 'odpowiedziane', answer: '99,5% zgodnie z umową (e-mail A. Pawlak, 08.10)' },
        { id: 'q-2', tag: 'Brak terminu', text: 'OPZ pkt 4.3.4 wymaga migracji docelowej „przed uruchomieniem produkcyjnym”, bez daty udostępnienia bazy źródłowej.', src: 'OPZ s. 44, pkt 4.3.4', state: 'otwarte' },
        { id: 'q-3', tag: 'Niejasność', text: 'Czy „500 jednoczesnych użytkowników” w pkt 6.2 oznacza sesje zalogowane, czy aktywne żądania?', src: 'OPZ s. 78, pkt 6.2', state: 'otwarte' },
        { id: 'q-4', tag: 'Niejasność', text: 'Załącznik nr 3 wymienia BACnet/IP, a opis infrastruktury w OPZ tylko BACnet MS/TP w budynku B.', src: 'Załącznik nr 3, w. 18 · OPZ s. 19', state: 'otwarte' }
      ],
      // function demand per stream (people are assigned by the PM in Zasoby, never by the model)
      demand: [['Infrastruktura', 'DevOps', 0.6], ['Migracja danych', 'Developer', 0.8], ['Integracje', 'Developer', 1.0], ['Szkolenia', 'Designer', 0.3], ['Odbiory', 'PM', 0.4], ['Odbiory', 'Tester', 0.5]],
      // what the re-analysis found after the client sent Aneks 2: [kind, requirement, text, effect]
      change: { doc: 'Aneks 2 (01.09.2026).pdf', at: '2026-12-02T16:40', by: 'kw', diff: [
        ['nowe', 'W-138', 'Wykonawca dostarczy raport zgodności danych po migracji docelowej w ciągu 5 dni roboczych.', 'nowe zadanie w strumieniu Migracja danych · 16-24 h · po WD-24'],
        ['zmienione', 'W-055', 'Szkolenie dla 8 administratorów (było: 6).', 'WD-20 Szkolenia administratorów: +1 dzień, termin 08-10.12'],
        ['zmienione', 'W-061', 'Odbiór końcowy nie później niż 22.01.2027 (było: 15.01.2027).', 'kamień Go-live bez zmiany; bufor rośnie z 2 do 7 dni'],
        ['usunięte', 'W-074', 'Eksport raportu zajętości szaf do PDF usunięty z zakresu.', 'bez wpływu: było poza zakresem'] ] }
    }
  };

  // ----- Allocations: share of a person's time per project and week (P40) -----
  // weeks start 2026-11-30; values are % of the person's time; other = work outside the listed projects
  var WEEKS = ['2026-11-30', '2026-12-07', '2026-12-14', '2026-12-21', '2026-12-28', '2027-01-04', '2027-01-11', '2027-01-18'];
  var alloc = {
    weeks: WEEKS,
    // who: {project: [% per week]}
    people: {
      mn: { nextapp: [60, 70, 50, 50, 0, 60, 60, 70], wd: [30, 40, 40, 20, 0, 20, 20, 0], ec: [10, 10, 10, 10, 0, 10, 10, 10] },
      pz: { nextapp: [40, 30, 30, 30, 0, 20, 20, 50], wd: [50, 60, 40, 30, 0, 70, 70, 20], ec: [10, 10, 20, 10, 0, 10, 10, 10] },
      ps: { nextapp: [60, 60, 60, 60, 0, 60, 60, 60], wd: [30, 30, 20, 0, 0, 0, 0, 0], ec: [10, 10, 10, 10, 0, 10, 10, 10] },
      ew: { nextapp: [90, 90, 100, 30, 0, 50, 50, 60], wd: [0, 0, 30, 30, 0, 0, 0, 0] },
      tl: { nextapp: [40, 20, 40, 30, 0, 50, 50, 50], wd: [30, 70, 0, 40, 0, 0, 0, 0] },
      jw: { nextapp: [40, 40, 30, 40, 0, 40, 40, 40], wd: [40, 30, 60, 30, 0, 40, 50, 0], tentaflow: [10, 0, 10, 10, 0, 10, 10, 10] },
      kd: { nextapp: [70, 80, 80, 40, 0, 60, 60, 60] },
      jm: { nextapp: [60, 70, 70, 40, 0, 50, 50, 50], tentaflow: [30, 30, 30, 20, 0, 30, 30, 30] },
      ak: { nextapp: [30, 30, 30, 20, 0, 30, 30, 30], wd: [30, 40, 40, 40, 0, 40, 40, 20], ec: [20, 20, 20, 10, 0, 20, 20, 20] },
      rk: { ec: [50, 50, 50, 40, 0, 50, 50, 50], wm: [20, 20, 20, 20, 0, 20, 20, 20], sw: [10, 10, 10, 10, 0, 10, 10, 10] }
    },
    // days off inside a week: who -> {week index: [days, label]}
    absences: { jw: { 1: [2, 'urlop 07-08.12'] }, ew: { 3: [2, 'urlop 23-24.12'] }, all: { 4: [5, 'przerwa świąteczna 28.12-01.01'] } },
    // demand of a function nobody is assigned to: [project, function, weeks from-to (index), %, label]
    open: [['wd', 'Tester', 2, 3, 50, 'Testy akceptacyjne (UAT)'], ['nextapp', 'Developer', 5, 7, 50, 'SSO Entra ID (zobowiązanie wobec Szpitala)']]
  };

  D.pm = { daily: daily, weekly: weekly, sprint: sprint, req: req, reqTypes: REQ_TYPES, alloc: alloc };
})();
