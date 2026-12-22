// =============================================================================
// File: data.js - Sample organisation, resources, AI runs and registers of the
// prototype. One run definition feeds both Zdarzenia and Zadania AI, so the two
// screens can never disagree about a call, a model version or an input version.
// =============================================================================
(() => {
  const OD = (window.OD = window.OD || {});
  const at = (text) => new Date(text).getTime();

  OD.ORG = 'Meridia Serwis';
  OD.START = at('2026-12-21T13:05:00');

  OD.PEOPLE = {
    lis: { name: 'Katarzyna Lis', role: 'kierowniczka biura', color: '#818cf8' },
    wilk: { name: 'Marta Wilk', role: 'inspektor ochrony danych', color: '#f472b6' },
    ziel: { name: 'Tomasz Zieliński', role: 'dział kadr', color: '#22c55e' },
    nowak: { name: 'Paweł Nowak', role: 'analityk danych', color: '#60a5fa' },
    dab: { name: 'Ewa Dąbrowska', role: 'główna księgowa', color: '#f59e0b' },
    kow: { name: 'Anna Kowalska', role: 'biuro obsługi klienta', color: '#2dd4bf' },
    woj: { name: 'Jan Wójcik', role: 'administrator IT', color: '#fb923c' },
    maj: { name: 'Olga Maj', role: 'audytorka wewnętrzna', color: '#c084fc' },
  };
  // Accounts that start work without a person at the keyboard.
  OD.SERVICE = {
    portal: { name: 'Portal klienta', role: 'konto usługowe, klucz API' },
    kamera: { name: 'Kamera wjazd', role: 'konto usługowe' },
    obieg: { name: 'Obieg faktur', role: 'konto usługowe' },
    harm: { name: 'Harmonogram', role: 'zlecił Paweł Nowak', owner: 'nowak' },
  };
  OD.who = (id) => OD.PEOPLE[id] || OD.SERVICE[id] || { name: id, role: '' };

  const SRC = 'Magazyn modeli';
  OD.MODELS = {
    bielik26: { id: 'bielik-11b-instruct', name: 'Bielik 11B', ver: 'v2.6', rev: '4f1c9ae', sha: '2ecb1f9dc3a010c60c7f24581c341eff5f13fd61c94f23aee2b84251df453893', src: SRC },
    bielik23: { id: 'bielik-11b-instruct', name: 'Bielik 11B', ver: 'v2.3', rev: 'b72d051', sha: '0f6fee56bfcb9a0cfd4a373bea181c501b4e13fecc47a8cc8d3a4f88a3f7eefd', src: SRC },
    gemma: { id: 'gemma-3-27b-it', name: 'Gemma 3 27B', ver: 'r005', rev: '005ad34', sha: '0c929685cb23871b0cd59c9e319d58dfc0388a0e2829b4cb9225811cd93df04a', src: SRC },
    embed: { id: 'qwen3-embedding-0.6b', name: 'Qwen3 Embedding 0.6B', ver: 'r12', rev: 'c54f2e6', sha: 'f7928f2a4617656967c059570dba1c27f4801c89aa9f356ae08bfcb364110a95', src: SRC },
    rerank: { id: 'qwen3-reranker-0.6b', name: 'Qwen3 Reranker 0.6B', ver: 'r8', rev: '6e9e698', sha: 'e608d24a9741aa097a2b42a9b41518a435f34b20781c1d7046611f189b9cbf29', src: SRC },
    whisper: { id: 'whisper-large-v3-turbo', name: 'Whisper large v3 turbo', ver: 'r3', rev: '41f01f3', sha: 'd8a28b91b9166fcacaf36b07d92ded384d97f31a6e7de5ec3ed6e296f8180589', src: SRC },
    detektor: { id: 'detektor-tablic', name: 'Detektor tablic', ver: 'wersja 12', rev: 'ml-0012', sha: '916f4f54590fa1519e407fb08f310c3f3781c0de1a22addde9e37faf5a18df78', src: 'ML Studio, zatwierdzony artefakt' },
    ocr: { id: 'ocr-dokumenty', name: 'OCR dokumentów', ver: 'wersja 5', rev: 'ml-0031', sha: '3ceba40ac0a981548942d4349604ad36e1962277eeb8b802b803e76484c4f563', src: 'ML Studio, zatwierdzony artefakt' },
    klas4: { id: 'klasyfikator-zgloszen', name: 'Klasyfikator zgłoszeń', ver: 'wersja 4', rev: 'ml-0044', sha: '18353fb5b448fda8f386aa6bac846afac7044106cb41997ca650a6f41b5dc959', src: 'ML Studio, zatwierdzony artefakt' },
    klas5: { id: 'klasyfikator-zgloszen', name: 'Klasyfikator zgłoszeń', ver: 'wersja 5', rev: 'ml-0051', sha: '2185c7f40d40ef5c0c9043b3b465e2784ad81988aae9368c2c850e8d12210ffc', src: 'ML Studio, zatwierdzony artefakt' },
  };

  // `personal`: tak | nie | brak (nobody has decided yet).
  const versions = (list) => list.map(([v, date, by, what, size]) => ({ v: String(v), date, by, what, size }));
  OD.ASSETS = {
    'ZAS-0012': {
      name: 'Umowy serwisowe 2026', kind: 'Kolekcja dokumentów', place: 'Projekty, Umowy', icon: 'folder', owner: 'lis', personal: 'tak',
      about: 'Podpisane umowy serwisowe, aneksy i załączniki z danymi osób kontaktowych.',
      inherit: { purpose: 'Obsługa umów z klientami serwisu', ref: 'CP-2026-003' },
      versions: versions([[14, '2026-12-19', 'lis', 'Dodano aneks nr 3 do umowy z Nordwind Logistyka', '6 plików'], [13, '2026-12-08', 'lis', 'Usunięto dwa zdublowane skany', '5 plików'], [12, '2026-11-27', 'kow', 'Import umów i materiałów serwisowych', '7 plików']]),
    },
    'ZAS-0018': {
      name: 'Regulaminy i cenniki', kind: 'Kolekcja dokumentów', place: 'Projekty, Umowy', icon: 'folder', owner: 'lis', personal: 'nie',
      about: 'Ogólne warunki usług, cenniki i tabele stawek bez danych osób.', shared: ['ziel'],
      versions: versions([[7, '2026-12-01', 'lis', 'Cennik na grudzień 2026', '3 pliki'], [6, '2026-10-02', 'lis', 'Nowy regulamin gwarancji', '2 pliki']]),
    },
    'ZAS-0021': {
      name: 'Listy płac 2026', kind: 'Folder plików', place: 'TentaNAS, /kadry/place', icon: 'cylinder', owner: 'ziel', personal: 'tak',
      about: 'Miesięczne zestawienia wynagrodzeń w plikach XLSX.',
      inherit: { ref: 'CP-2026-001' },
      versions: versions([[11, '2026-12-10', 'dab', 'Migawka po zamknięciu listopada', '11 plików'], [10, '2026-11-10', 'dab', 'Migawka po zamknięciu października', '10 plików'], [9, '2026-10-09', 'dab', 'Migawka po zamknięciu września', '9 plików']]),
    },
    'ZAS-0022': {
      name: 'Urlopy i zastępstwa', kind: 'Kolekcja dokumentów', place: 'Projekty, Kadry', icon: 'folder', owner: 'ziel', personal: 'tak',
      inherit: { purpose: 'Planowanie urlopów i zastępstw' },
      about: 'Wnioski urlopowe, plan zastępstw i salda dni wolnych.',
      versions: versions([[21, '2026-12-18', 'ziel', 'Wnioski złożone do 18 grudnia', '4 pliki'], [20, '2026-12-11', 'ziel', 'Wnioski złożone do 11 grudnia', '3 pliki']]),
    },
    'ZAS-0024': {
      name: 'Zgłoszenia serwisowe', kind: 'Zbiór uczący', place: 'ML Studio, Priorytety zgłoszeń', icon: 'table', owner: 'nowak', personal: 'tak',
      about: 'Treść zgłoszeń z numerami telefonów, etykiety priorytetu i podział na zbiory.',
      versions: versions([[6, '2026-12-21', 'nowak', 'Uzupełniono 3 brakujące etykiety', '18 240 wierszy'], [5, '2026-12-20', 'nowak', 'Dołączono zgłoszenia z grudnia', '18 240 wierszy'], [4, '2026-11-03', 'nowak', 'Dołączono zgłoszenia z października', '15 902 wiersze']]),
    },
    'ZAS-0027': {
      name: 'Nagrania infolinii', kind: 'Zasobnik S3', place: 'S3, nagrania-infolinia', icon: 'database', owner: 'kow', personal: 'tak',
      about: 'Rozmowy z klientami nagrane za ich zgodą, pliki WAV.',
      versions: versions([[118, '2026-12-17', 'kow', 'Nagrania z 17 grudnia', '2 316 obiektów'], [117, '2026-12-16', 'kow', 'Nagrania z 16 grudnia', '2 291 obiektów']]),
    },
    'ZAS-0031': {
      name: 'Zdjęcia tablic, próbki', kind: 'Zbiór uczący', place: 'ML Studio, Bramka wjazdowa', icon: 'image', owner: 'nowak', personal: 'brak',
      about: 'Kadry z testów bramki, część przedstawia pojazdy pracowników.',
      versions: versions([[3, '2026-12-15', 'nowak', 'Dodano 120 kadrów nocnych', '940 zdjęć'], [2, '2026-12-02', 'nowak', 'Poprawiono 14 ramek', '820 zdjęć']]),
    },
    'ZAS-0033': {
      name: 'Faktury kosztowe', kind: 'Zasobnik S3', place: 'S3, faktury-koszty', icon: 'database', owner: 'dab', personal: 'brak',
      about: 'Skany faktur od dostawców, w tym od osób prowadzących działalność.',
      versions: versions([[9, '2026-12-17', 'dab', 'Faktury z 17 grudnia', '14 plików'], [8, '2026-12-10', 'dab', 'Faktury z 10 grudnia', '12 plików']]),
    },
    'ZAS-0035': {
      name: 'Kamera wjazd', kind: 'Strumień', place: 'TentaBus, kamera.wjazd', icon: 'cameras', owner: 'woj', personal: 'tak',
      about: 'Obraz z bramy wjazdowej, widoczne numery rejestracyjne.',
      inherit: { ref: 'CP-2026-005' },
      versions: versions([['20261221-0800', '2026-12-21', 'woj', 'Odcinek 08:00 do 08:15, klatki 1 do 22 500', '22 500 klatek'], ['20261221-0745', '2026-12-21', 'woj', 'Odcinek 07:45 do 08:00, klatki 1 do 22 500', '22 500 klatek']]),
    },
    'ZAS-0041': {
      name: 'Kontakty klientów', kind: 'Dane aplikacji', place: 'Kontakty', icon: 'users', owner: 'kow', personal: 'tak',
      about: 'Osoby kontaktowe po stronie klientów, telefony i adresy e-mail.',
      versions: versions([[40, '2026-12-18', 'kow', 'Zmieniono 5 kart klientów', '412 kart'], [39, '2026-12-15', 'kow', 'Dodano 3 karty klientów', '412 kart']]),
    },
    'ZAS-0009': {
      name: 'Ankieta pracownicza 2025', kind: 'Folder plików', place: 'TentaNAS, /kadry/ankiety', icon: 'cylinder', owner: 'dab', personal: 'tak',
      about: 'Odpowiedzi pracowników w ankiecie zamkniętej w grudniu 2025.',
      deleted: { date: '2026-12-02', by: 'dab', reason: 'Upłynął termin przechowywania' },
      versions: versions([[1, '2025-12-19', 'dab', 'Komplet odpowiedzi po zamknięciu ankiety', '214 plików']]),
    },
  };
  Object.entries(OD.ASSETS).forEach(([id, a]) => { a.id = id; });

  // ---------------------------------------------------------------------------
  // Runs. Times are milliseconds from the start of the run. A call with several
  // attempts keeps every one of them with the model and inputs it really used.
  // ---------------------------------------------------------------------------
  const inp = (asset, v, members) => ({ asset, v: String(v), ...(members ? { members } : { personal: OD.ASSETS[asset].personal }) });
  const once = (name, v, personal) => ({ once: name, v: String(v), personal });
  const model = (name, t, d, use, inputs, sub, extra) => ({ kind: 'model', name, t, d, sub, attempts: [{ t, d, model: use, inputs: inputs || [], ...(extra || {}).one }], ...(extra || {}) });
  const tool = (name, t, d, sub, extra) => ({ kind: 'tool', name, t, d, sub, ...(extra || {}) });
  const step = (kind, name, t, d, sub, kids, extra) => ({ kind, name, t, d, sub, kids, ...(extra || {}) });
  const search = (t, asset, v, found, kept, total, members) => step('search', 'Wyszukiwanie w dokumentach', t, total, `${kept} fragmentów przekazano do odpowiedzi`, [
    model('Wektor zapytania', t + 20, 120, 'embed', [], 'Zamienia zapytanie na liczby, po których szuka baza'),
    step('data', 'Przeszukanie kolekcji', t + 160, 350, `Znaleziono ${found} pasujących fragmentów`, null, { reads: [inp(asset, v, members)] }),
    model('Ocena trafności', t + 540, total - 580, 'rerank', [inp(asset, v, members)], `Z ${found} fragmentów wybiera ${kept} najbliższych pytaniu`),
  ], { reads: [inp(asset, v, members)] });

  OD.CONVERSATIONS = [
    { id: 'ROZ-7F21', origin: 'chat', who: 'lis', title: 'Umowa serwisowa Nordwind', where: 'Projekt Umowy' },
    { id: 'ROZ-7E98', origin: 'chat', who: 'nowak', title: 'Raport zgłoszeń z listopada', where: 'Czat, tekst i głos' },
    { id: 'ROZ-7E40', origin: 'chat', who: 'ziel', title: 'Zastępstwa w grudniu', where: 'Projekt Kadry' },
    { id: 'ROZ-7C03', origin: 'chat', who: 'kow', title: 'Kontakt do Baltic Port', where: 'Czat' },
  ];

  const cel = (text, from) => ({ text, from });
  const ref = (id, from) => ({ kind: 'in', id, from });
  OD.RUNS = [
    {
      id: 'ZAD-20489', conv: 'ROZ-7F21', who: 'lis', start: at('2026-12-21T12:41:08'), dur: 9400, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Projekt Umowy', node: 'mac-studio-1',
      ask: 'Jaki jest czas reakcji na awarię krytyczną w umowie z Nordwind?',
      reply: 'Umowa z Nordwind Logistyka przewiduje 4 godziny od zgłoszenia awarii krytycznej, także w weekendy (par. 6 ust. 2, zmieniony aneksem nr 3).',
      purpose: cel('Obsługa umów z klientami serwisu', 'z reguły obsługi umów'), ref: ref('CP-2026-003', 'z reguły obsługi umów'),
      calls: [
        model('Rozbicie pytania', 50, 900, 'bielik26', [], 'Zamienia pytanie na 2 zapytania do wyszukiwarki', { in: 'Jaki jest czas reakcji na awarię krytyczną w umowie z Nordwind?', out: '1. czas reakcji awaria krytyczna\n2. umowa serwisowa Nordwind Logistyka' }),
        search(1000, 'ZAS-0012', 14, 40, 12, 1550, [1, 2, 3]),
        {
          kind: 'model', name: 'Odpowiedź', t: 2600, d: 6800, sub: 'Układa odpowiedź z 12 fragmentów umów', key: 'start',
          in: 'Pytanie i 12 fragmentów z kolekcji Umowy serwisowe 2026, wersja 14', out: 'Umowa z Nordwind Logistyka przewiduje 4 godziny od zgłoszenia awarii krytycznej, także w weekendy…',
          attempts: [
            { t: 2600, d: 1100, model: 'gemma', node: 'serwer-gpu-1', inputs: [inp('ZAS-0012', 14, [1, 3])], status: 'err', error: 'Na karcie zabrakło pamięci. Model potrzebował 19 GB, wolne były 14 GB.' },
            { t: 3800, d: 5600, ttft: 900, model: 'bielik26', inputs: [inp('ZAS-0012', 14, [1, 3])], why: 'W próbie 1 zabrakło pamięci karty, więc system wybrał model zapasowy na innym węźle.' },
          ],
        },
      ],
    },
    {
      id: 'ZAD-20490', conv: 'ROZ-7F21', who: 'lis', start: at('2026-12-21T12:44:31'), dur: 17600, status: 'ok', type: 'Odpowiedź z agentem', where: 'Projekt Umowy', node: 'mac-studio-1',
      ask: 'Ile wyniesie kara, jeśli przekroczymy ten czas o trzy godziny?',
      reply: 'Kara za 3 rozpoczęte godziny wynosi 4 350 zł netto, czyli 1 450 zł za każdą godzinę.',
      purpose: cel('Obsługa umów z klientami serwisu', 'z reguły obsługi umów'), ref: ref('CP-2026-003', 'z reguły obsługi umów'),
      calls: [
        step('agent', 'Asystent umów', 0, 14200, 'Agent wykonał 3 narzędzia i uruchomił 1 podagenta', [
          model('Plan działania', 100, 1400, 'bielik26', [], 'Decyzja, by sprawdzić umowę i policzyć karę'),
          tool('Szukaj w umowach', 1600, 1250, 'Zapytanie „kara umowna, czas reakcji”', {
            reads: [inp('ZAS-0012', 14, [1, 3])],
            kids: [
              model('Wektor zapytania', 1620, 110, 'embed', [], 'Zamienia zapytanie na liczby, po których szuka baza'),
              step('data', 'Przeszukanie kolekcji', 1750, 380, 'Znaleziono 8 pasujących fragmentów', null, { reads: [inp('ZAS-0012', 14, [1, 3])] }),
            ],
          }),
          tool('Kalkulator kar', 2900, 180, 'Brakowało stawki za godzinę, agent pobrał ją w następnym kroku', { status: 'err', error: 'Brak pola „stawka”. Umowa odsyła po nią do cennika.', in: 'godziny: 3\nstawka: (puste)' }),
          step('agent', 'Podagent: analityk cennika', 3200, 6300, 'Uruchomił go Asystent umów, żeby znaleźć brakującą stawkę', [
            tool('Odczyt cennika', 3300, 420, 'Otwarto cennik na grudzień 2026', { reads: [inp('ZAS-0018', 7, [1])] }),
            model('Znalezienie stawki', 3800, 5600, 'gemma', [inp('ZAS-0018', 7, [1])], 'Stawka 1 450 zł za każdą rozpoczętą godzinę', { one: { node: 'serwer-gpu-1', ttft: 1300 } }),
          ]),
          tool('Kalkulator kar', 9700, 120, '3 godziny po 1 450 zł, razem 4 350 zł', { in: 'godziny: 3\nstawka: 1450', out: 'suma: 4350' }),
          model('Sprawdzenie wyniku', 9900, 4200, 'bielik26', [inp('ZAS-0012', 14, [1, 3])], 'Porównuje wyliczenie z zapisem umowy', { one: { ttft: 700 } }),
        ]),
        model('Odpowiedź', 14300, 3300, 'bielik26', [inp('ZAS-0012', 14, [1, 3]), inp('ZAS-0018', 7, [1])], 'Układa odpowiedź z umowy i cennika', { one: { ttft: 600 } }),
      ],
    },
    {
      id: 'ZAD-20491', conv: 'ROZ-7F21', who: 'lis', start: at('2026-12-21T12:51:02'), dur: 17000, status: 'unknown', type: 'Przygotowanie pisma', where: 'Projekt Umowy', node: 'mac-studio-1',
      ask: 'Przygotuj pismo do klienta w tej sprawie.', reply: '',
      note: 'Węzeł serwer-gpu-1 rozłączył się o 12:51:19. System nie powtórzył próby sam, bo nie wiadomo, czy model skończył pracę.',
      purpose: cel('Obsługa umów z klientami serwisu', 'z reguły obsługi umów'), ref: ref('CP-2026-003', 'z reguły obsługi umów'),
      calls: [
        search(100, 'ZAS-0012', 14, 26, 9, 1500, [1, 3]),
        { kind: 'model', name: 'Treść pisma', t: 1700, d: null, status: 'unknown', sub: 'Brak zapisu końca, węzeł stracił połączenie', attempts: [{ t: 1700, d: null, model: 'gemma', node: 'serwer-gpu-1', inputs: [inp('ZAS-0012', 14, [1, 3])], status: 'unknown', error: 'Połączenie z węzłem przerwane po 15 sekundach.' }] },
        tool('Zapis pliku pismo_nordwind.docx', 16200, 300, 'Znamy pytanie, brakuje kroku nadrzędnego', { orphan: true, safe: 'Zapis pliku' }),
      ],
    },
    {
      id: 'ZAD-20488', who: 'portal', start: at('2026-12-21T12:38:20'), dur: 340, status: 'ok', type: 'Klasyfikacja zgłoszenia', origin: 'api', where: 'Przepływ Portal zgłoszeń', node: 'mac-studio-1',
      purpose: cel('Nadanie priorytetu zgłoszeniu klienta', 'z przepływu Portal zgłoszeń'), ref: ref('CP-2026-004', 'z przepływu Portal zgłoszeń'),
      calls: [model('Nadanie priorytetu', 20, 300, 'klas4', [once('Zgłoszenie 48213', 1, 'tak')], 'Wynik: priorytet wysoki, pewność 94%')],
    },
    {
      id: 'ZAD-20480', who: 'portal', start: at('2026-12-21T12:12:44'), dur: 2300, status: 'err', type: 'Klasyfikacja zgłoszenia', origin: 'api', where: 'Przepływ Portal zgłoszeń', node: 'mac-studio-1',
      purpose: cel('Nadanie priorytetu zgłoszeniu klienta', 'z przepływu Portal zgłoszeń'), ref: ref('CP-2026-004', 'z przepływu Portal zgłoszeń'),
      calls: [{
        kind: 'model', name: 'Nadanie priorytetu', t: 20, d: 2250, status: 'err', sub: 'Obie próby zakończyły się błędem, zgłoszenie trafiło do ręcznej oceny',
        attempts: [
          { t: 20, d: 1000, model: 'klas4', inputs: [once('Zgłoszenie 48207', 1, 'tak')], status: 'err', error: 'Zgłoszenie ma 14 000 znaków, model przyjmuje najwyżej 8 000.' },
          { t: 1250, d: 1020, model: 'klas4', inputs: [once('Zgłoszenie 48207', 1, 'tak')], status: 'err', error: 'Zgłoszenie ma 14 000 znaków, model przyjmuje najwyżej 8 000.', why: 'Portal wysłał to samo zgłoszenie ponownie po sekundzie.' },
        ],
      }],
    },
    {
      id: 'ZAD-20471', conv: 'ROZ-7E98', who: 'nowak', start: at('2026-12-21T11:20:14'), dur: 8200, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Czat', node: 'mac-studio-1',
      ask: 'Ile zgłoszeń z listopada dotyczyło agregatów?', reply: 'W listopadzie 212 zgłoszeń dotyczyło agregatów, o 18 więcej niż w październiku.',
      calls: [
        model('Zapis pytania głosowego', 40, 1300, 'whisper', [once('Nagranie z mikrofonu', 1, 'brak')], 'Zamienia nagranie na tekst'),
        tool('Zapytanie do zbioru', 1500, 480, 'Policzono wiersze z listopada', { reads: [inp('ZAS-0024', 6)] }),
        model('Odpowiedź', 2100, 6100, 'bielik23', [inp('ZAS-0024', 6)], 'Układa odpowiedź z tabeli wyników', { one: { ttft: 1500 } }),
      ],
    },
    {
      id: 'ZAD-20472', conv: 'ROZ-7E98', who: 'nowak', start: at('2026-12-21T11:23:40'), dur: 3600, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Czat', node: 'mac-studio-1',
      ask: 'Zrób z tego dwa zdania do maila.', reply: 'W listopadzie odnotowaliśmy 212 zgłoszeń dotyczących agregatów. To o 18 więcej niż miesiąc wcześniej.',
      calls: [model('Odpowiedź', 60, 3500, 'bielik23', [], 'Skraca poprzednią odpowiedź, bez sięgania do zbiorów', { one: { ttft: 500 } })],
    },
    {
      id: 'ZAD-20455', conv: 'ROZ-7E40', who: 'ziel', start: at('2026-12-21T09:47:05'), dur: 8800, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Projekt Kadry', node: 'mac-studio-1',
      ask: 'Kto ma zaległy urlop do wykorzystania w grudniu?', reply: 'Zaległe dni mają 3 osoby z działu serwisu, razem 11 dni.',
      purpose: cel('Planowanie urlopów i zastępstw', 'z reguły obsługi urlopów'),
      calls: [search(80, 'ZAS-0022', 21, 31, 10, 1600, [1, 2]), model('Odpowiedź', 1800, 7000, 'bielik26', [inp('ZAS-0022', 21, [1, 2])], 'Układa odpowiedź z 10 fragmentów', { one: { ttft: 1000 } })],
    },
    {
      id: 'ZAD-20456', conv: 'ROZ-7E40', who: 'ziel', start: at('2026-12-21T09:52:18'), dur: 7400, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Projekt Kadry', node: 'mac-studio-1',
      ask: 'Policz dodatek za zastępstwo dla działu serwisu.', reply: 'Dodatek dla 4 osób wynosi razem 2 180 zł brutto.',
      purpose: cel('Rozliczenie dodatków za zastępstwa', 'wpisał Tomasz Zieliński'), ref: ref('CP-2026-001', 'ze zbioru Listy płac 2026'),
      calls: [tool('Odczyt arkusza', 60, 700, 'Arkusz z listopada, 48 wierszy', { reads: [inp('ZAS-0021', 11, [11])] }), tool('Kalkulator', 820, 90, 'Suma dodatków dla 4 osób'), model('Odpowiedź', 1000, 6400, 'bielik26', [inp('ZAS-0021', 11, [11])], 'Układa odpowiedź z wyliczenia', { one: { ttft: 900 } })],
    },
    {
      id: 'ZAD-20449', who: 'nowak', start: at('2026-12-21T09:12:00'), dur: 5700000, status: 'ok', type: 'Trening modelu', origin: 'project', where: 'ML Studio, Priorytety zgłoszeń', node: 'serwer-gpu-1', title: 'Trening klasyfikatora zgłoszeń',
      purpose: cel('Lepsze nadawanie priorytetów zgłoszeniom', 'wpisał Paweł Nowak'), ref: ref('CP-2026-004', 'z reguły treningu klasyfikatora'),
      calls: [
        step('data', 'Podział zbioru', 0, 42000, 'Zbiór uczący 80%, kontrolny 10%, testowy 10%', null, { reads: [inp('ZAS-0024', 5)] }),
        {
          kind: 'model', name: 'Trening', t: 60000, d: 5340000, sub: 'Druga próba na poprawionej wersji zbioru',
          attempts: [
            { t: 60000, d: 540000, model: 'klas4', role: 'Model bazowy', inputs: [inp('ZAS-0024', 5)], node: 'serwer-gpu-1', status: 'err', error: 'Trzy wiersze zbioru nie miały etykiety.' },
            { t: 1080000, d: 4320000, model: 'klas4', role: 'Model bazowy', also: [{ role: 'Model wynikowy', model: 'klas5' }], inputs: [inp('ZAS-0024', 6)], node: 'serwer-gpu-1', why: 'Paweł Nowak uzupełnił brakujące etykiety, powstała wersja 6 zbioru.' },
          ],
        },
        model('Ocena na zbiorze testowym', 5410000, 270000, 'klas5', [inp('ZAS-0024', 6)], 'Trafność 91,8%, poprzednia wersja miała 89,4%', { one: { node: 'serwer-gpu-1' } }),
      ],
    },
    {
      id: 'ZAD-20440', who: 'kamera', start: at('2026-12-21T08:00:00'), dur: 900000, status: 'ok', type: 'Analiza obrazu z kamery', origin: 'camera', where: 'Brama wjazdowa', node: 'serwer-gpu-1', title: 'Analiza wjazdu, 08:00 do 08:15',
      ref: ref('CP-2026-005', 'ze zbioru Kamera wjazd'),
      calls: [
        model('Wykrycie tablic', 0, 898000, 'detektor', [inp('ZAS-0035', '20261221-0800')], 'Znaleziono 17 tablic w 22 500 klatkach', { one: { node: 'serwer-gpu-1' } }),
        model('Odczyt numerów', 4000, 892000, 'ocr', [inp('ZAS-0035', '20261221-0800')], 'Odczytano 16 z 17 numerów', { one: { node: 'serwer-gpu-1' } }),
      ],
    },
    {
      id: 'WPIS-0310', who: 'harm', start: at('2026-12-21T03:00:00'), dur: 214000, status: 'ok', type: 'Kopia zapasowa', origin: 'sched', where: 'Harmonogram', node: 'mac-studio-1', title: 'Kopia zapasowa bazy', noAi: true,
      calls: [step('data', 'Zrzut bazy organizacji', 0, 120000, '1,8 GB'), step('data', 'Zapis na TentaNAS', 121000, 92000, 'Suma kontrolna zgodna')],
    },
    {
      id: 'ZAD-20431', who: 'harm', start: at('2026-12-21T02:00:00'), dur: 96000, status: 'ok', type: 'Streszczenie dokumentów', origin: 'sched', where: 'Harmonogram, codziennie o 2:00', node: 'mac-studio-1', title: 'Nocne streszczenia dokumentów',
      purpose: cel('Skróty dokumentów dla wyszukiwarki projektu', 'z harmonogramu'), ref: ref('CP-2026-003', 'z reguły obsługi umów'),
      calls: [
        model('Aneks nr 3, Nordwind', 200, 41000, 'bielik26', [inp('ZAS-0012', 14, [3])], 'Streszczenie na 180 słów'),
        model('Cennik na grudzień 2026', 42000, 52000, 'gemma', [inp('ZAS-0018', 7, [1])], 'Streszczenie na 240 słów', { one: { node: 'serwer-gpu-1' } }),
      ],
    },
    {
      id: 'ZAD-20392', conv: 'ROZ-7C03', who: 'kow', start: at('2026-12-18T14:31:02'), dur: 6100, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Czat', node: 'mac-studio-1',
      ask: 'Jaka jest gwarancja na części według regulaminu?', reply: 'Gwarancja na części wynosi 24 miesiące od dnia montażu.',
      calls: [search(60, 'ZAS-0018', 7, 14, 5, 1200, [2]), model('Odpowiedź', 1400, 4700, 'bielik26', [inp('ZAS-0018', 7, [2])], 'Układa odpowiedź z 5 fragmentów', { one: { ttft: 800 } })],
    },
    {
      id: 'ZAD-20388', conv: 'ROZ-7C03', who: 'kow', start: at('2026-12-18T14:05:47'), dur: 5200, status: 'ok', type: 'Odpowiedź na pytanie', where: 'Czat', node: 'mac-studio-1',
      ask: 'Podaj osobę kontaktową w Baltic Port.', reply: 'Osobą kontaktową jest kierownik utrzymania ruchu, telefon w karcie klienta.',
      calls: [tool('Szukaj w kontaktach', 80, 300, 'Znaleziono 1 kartę', { reads: [inp('ZAS-0041', 40)] }), model('Odpowiedź', 450, 4700, 'bielik26', [inp('ZAS-0041', 40)], 'Układa odpowiedź z karty klienta', { one: { ttft: 700 } })],
    },
    {
      id: 'ZAD-20379', who: 'nowak', start: at('2026-12-18T10:20:30'), dur: 184000, status: 'ok', type: 'Test modelu', origin: 'project', where: 'ML Studio, Bramka wjazdowa', node: 'serwer-gpu-1', title: 'Test detektora na kadrach nocnych',
      calls: [model('Wykrycie tablic', 300, 183000, 'detektor', [inp('ZAS-0031', 3)], 'Skuteczność 96,1% na 940 zdjęciach', { one: { node: 'serwer-gpu-1' } })],
    },
    {
      id: 'ZAD-20340', who: 'kow', start: at('2026-12-17T15:02:11'), dur: 74000, status: 'ok', type: 'Transkrypcja nagrania', origin: 'dashboard', where: 'Narzędzie Transkrypcja', node: 'mac-studio-1', title: 'Transkrypcja rozmowy z infolinii',
      purpose: cel('Wyjaśnienie reklamacji klienta', 'wpisała Anna Kowalska'),
      calls: [model('Zapis rozmowy', 100, 73000, 'whisper', [inp('ZAS-0027', 118)], 'Rozmowa trwała 11 minut, 2 osoby')],
    },
    {
      id: 'ZAD-20335', who: 'obieg', start: at('2026-12-17T11:45:00'), dur: 38000, status: 'ok', type: 'Odczyt dokumentów', origin: 'api', where: 'Przepływ Obieg faktur', node: 'mac-studio-1', title: 'Odczyt faktur kosztowych',
      calls: [model('Odczyt pól faktury', 100, 37000, 'ocr', [inp('ZAS-0033', 9, Array.from({ length: 14 }, (_, i) => i + 1))], 'Odczytano 14 faktur')],
    },
    {
      id: 'ZAD-18802', who: 'dab', start: at('2026-11-12T10:14:09'), dur: 61000, status: 'ok', type: 'Streszczenie dokumentów', origin: 'dashboard', where: 'Projekt Ankiety', node: 'mac-studio-1', title: 'Streszczenie odpowiedzi z ankiety', expired: '2026-12-12',
      purpose: cel('Podsumowanie opinii pracowników', 'z reguły badania opinii'), ref: ref('CP-2026-006', 'z reguły badania opinii'),
      calls: [model('Streszczenie odpowiedzi', 200, 60000, 'bielik23', [inp('ZAS-0009', 1)], 'Streszczenie 214 odpowiedzi')],
    },
    {
      id: 'ZAD-18610', who: 'nowak', start: at('2026-11-05T13:30:00'), dur: 4980000, status: 'ok', type: 'Destylacja modelu', origin: 'project', where: 'ML Studio, Priorytety zgłoszeń', node: 'serwer-gpu-1', title: 'Destylacja klasyfikatora zgłoszeń', expired: '2026-12-05',
      purpose: cel('Lepsze nadawanie priorytetów zgłoszeniom', 'wpisał Paweł Nowak'), ref: ref('CP-2026-004', 'z reguły treningu klasyfikatora'),
      calls: [model('Destylacja', 1000, 4970000, 'gemma', [inp('ZAS-0024', 4)], 'Model nauczyciel oznaczył 15 902 wiersze', { one: { role: 'Model nauczyciel', also: [{ role: 'Model wynikowy', model: 'klas4' }], node: 'serwer-gpu-1' } })],
    },
  ];

  // ---------------------------------------------------------------------------
  // Registers. `log` is append-only: every change keeps author, time and both values.
  // ---------------------------------------------------------------------------
  const log = (when, by, title, changes, reason) => ({ at: at(when), by, title, changes: changes || [], reason });
  const ch = (field, before, after) => ({ field, before, after });
  OD.ACTIVITIES = [
    {
      id: 'CP-2026-001', name: 'Zatrudnienie i rozliczanie płac', status: 'aktywna', owner: 'dab', assets: ['ZAS-0021', 'ZAS-0022'],
      purpose: 'Wypłata wynagrodzeń, rozliczenie podatków i składek', basis: 'Obowiązek prawny', data: ['imię i nazwisko', 'PESEL', 'wynagrodzenie', 'numer konta'], subjects: ['pracownicy', 'zleceniobiorcy'],
      recipients: 'ZUS, urząd skarbowy, bank', transfer: 'Brak', erase: '10 lat od ustania zatrudnienia', safeguards: 'Dostęp tylko dla kadr i księgowości, dysk szyfrowany', rev: 4,
      log: [
        log('2026-10-02T09:15:00', 'lis', 'Zmieniono zasoby i osobę odpowiedzialną', [ch('Osoba odpowiedzialna', 'Katarzyna Lis', 'Ewa Dąbrowska'), ch('Powiązane zasoby', 'Listy płac 2026', 'Listy płac 2026, Urlopy i zastępstwa')]),
        log('2026-03-11T14:40:00', 'wilk', 'Zmieniono termin usunięcia', [ch('Termin usunięcia', '50 lat', '10 lat od ustania zatrudnienia')]),
        log('2026-01-14T10:05:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]),
        log('2026-01-12T11:20:00', 'lis', 'Dodano czynność'),
      ],
    },
    {
      id: 'CP-2026-002', name: 'Rekrutacja pracowników', status: 'aktywna', owner: 'ziel', assets: ['ZAS-0022'],
      purpose: 'Wybór kandydatów na wolne stanowiska', basis: 'Zgoda', data: ['imię i nazwisko', 'dane kontaktowe', 'przebieg kariery'], subjects: ['kandydaci do pracy'],
      recipients: 'Brak', transfer: 'Brak', erase: '6 miesięcy po zakończeniu rekrutacji', safeguards: 'Osobny folder, dostęp dla komisji rekrutacyjnej', rev: 2,
      log: [log('2026-02-03T12:00:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]), log('2026-02-02T09:30:00', 'ziel', 'Dodano czynność')],
    },
    {
      id: 'CP-2026-003', name: 'Obsługa umów serwisowych', status: 'aktywna', owner: 'lis', assets: ['ZAS-0012', 'ZAS-0041'],
      purpose: 'Zawieranie i wykonywanie umów z klientami serwisu', basis: 'Umowa', data: ['imię i nazwisko', 'stanowisko', 'telefon', 'e-mail'], subjects: ['osoby kontaktowe klientów'],
      recipients: 'Kancelaria obsługująca spółkę', transfer: 'Brak', erase: '6 lat od zakończenia umowy', safeguards: 'Dostęp według projektu, kopie szyfrowane', rev: 3,
      log: [
        log('2026-11-27T15:48:00', 'lis', 'Zmieniono zasoby', [ch('Powiązane zasoby', 'Umowy serwisowe 2026', 'Umowy serwisowe 2026, Kontakty klientów')]),
        log('2026-01-20T10:12:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]),
        log('2026-01-19T13:05:00', 'lis', 'Dodano czynność'),
      ],
    },
    {
      id: 'CP-2026-004', name: 'Obsługa zgłoszeń serwisowych', status: 'aktywna', owner: 'nowak', assets: ['ZAS-0024', 'ZAS-0027'],
      purpose: 'Przyjęcie zgłoszenia, nadanie priorytetu i kontakt z klientem', basis: 'Umowa', data: ['imię i nazwisko', 'telefon', 'treść zgłoszenia', 'nagranie rozmowy'], subjects: ['klienci', 'użytkownicy urządzeń'],
      recipients: 'Brak', transfer: 'Brak', erase: '3 lata od zamknięcia zgłoszenia', safeguards: 'Nagrania w osobnym zasobniku, dostęp imienny', rev: 2,
      log: [log('2026-04-08T08:55:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]), log('2026-04-07T16:21:00', 'nowak', 'Dodano czynność')],
    },
    {
      id: 'CP-2026-005', name: 'Kontrola wjazdu pojazdów', status: 'aktywna', owner: 'woj', assets: ['ZAS-0035'],
      purpose: 'Bezpieczeństwo osób i mienia na terenie zakładu', basis: 'Uzasadniony interes', data: ['numer rejestracyjny', 'wizerunek'], subjects: ['kierowcy', 'goście', 'pracownicy'],
      recipients: 'Agencja ochrony', transfer: 'Brak', erase: '30 dni od nagrania', safeguards: 'Nagrania nadpisywane, podgląd tylko z portierni', rev: 2,
      log: [log('2026-06-15T09:00:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]), log('2026-06-12T12:44:00', 'woj', 'Dodano czynność')],
    },
    {
      id: 'CP-2026-006', name: 'Badanie opinii pracowników', status: 'wycofana', owner: 'dab', assets: ['ZAS-0009'],
      purpose: 'Poznanie opinii o warunkach pracy', basis: 'Zgoda', data: ['odpowiedzi w ankiecie', 'dział'], subjects: ['pracownicy'],
      recipients: 'Brak', transfer: 'Brak', erase: '12 miesięcy od zamknięcia ankiety', safeguards: 'Wyniki łączone od 5 osób', rev: 3,
      log: [
        log('2026-12-02T10:30:00', 'wilk', 'Zmieniono status', [ch('Status', 'Aktywna', 'Wycofana')], 'Ankieta zakończona, odpowiedzi usunięte po upływie terminu.'),
        log('2026-01-14T10:20:00', 'wilk', 'Zmieniono status', [ch('Status', 'Robocza', 'Aktywna')]),
        log('2026-01-12T12:02:00', 'dab', 'Dodano czynność'),
      ],
    },
    {
      id: 'CP-2026-007', name: 'Ocena jakości rozmów na infolinii', status: 'robocza', owner: '', assets: [],
      purpose: 'Szkolenie konsultantów na podstawie wybranych rozmów', basis: '', data: ['nagranie rozmowy'], subjects: ['klienci', 'konsultanci'],
      recipients: '', transfer: '', erase: '', safeguards: '', rev: 1,
      log: [log('2026-12-16T14:10:00', 'kow', 'Dodano czynność')],
    },
  ];
  OD.BREACHES = [
    {
      id: 'NR-2026-004', name: 'Nietypowe pobranie kart klientów', status: 'otwarte', owner: 'woj', assets: ['ZAS-0041'], severity: 'średnia', source: 'Alert systemowy', reporter: 'Reguła „ponad 100 kart w godzinę”',
      found: '2026-12-20T21:14', about: 'Jedno konto pobrało 180 kart klientów w 40 minut poza godzinami pracy.', effects: 'Możliwe skopiowanie numerów telefonów i adresów e-mail.', actions: 'Konto zablokowane do wyjaśnienia.', authority: '', people: '', rev: 1,
      log: [log('2026-12-21T07:50:00', 'woj', 'Dodano naruszenie')],
    },
    {
      id: 'NR-2026-003', name: 'Lista płac wysłana do niewłaściwej osoby', status: 'w analizie', owner: 'wilk', assets: ['ZAS-0021'], severity: 'wysoka', source: 'Pracownik', reporter: 'Ewa Dąbrowska, dział księgowości',
      found: '2026-12-21T09:05', about: 'Zestawienie płac za listopad trafiło e-mailem do dostawcy o podobnym nazwisku zamiast do kierownika serwisu.', effects: 'Ujawnione wynagrodzenia i numery kont 48 osób.', actions: 'Odbiorca poproszony o usunięcie wiadomości i potwierdzenie na piśmie.', authority: '', people: '', rev: 3,
      log: [
        log('2026-12-21T10:22:00', 'wilk', 'Zmieniono wagę i działania', [ch('Waga', 'Średnia', 'Wysoka'), ch('Podjęte działania', 'Brak', 'Odbiorca poproszony o usunięcie wiadomości i potwierdzenie na piśmie.')]),
        log('2026-12-21T09:41:00', 'wilk', 'Zmieniono status', [ch('Status', 'Otwarte', 'W analizie'), ch('Osoba odpowiedzialna', 'Ewa Dąbrowska', 'Marta Wilk')]),
        log('2026-12-21T09:18:00', 'dab', 'Dodano naruszenie'),
      ],
    },
    {
      id: 'NR-2026-002', name: 'Publiczny link do nagrań infolinii', status: 'zgłoszone', owner: 'wilk', assets: ['ZAS-0027'], severity: 'wysoka', source: 'Zespół IT', reporter: 'Jan Wójcik',
      found: '2026-10-06T13:30', about: 'Zasobnik z nagraniami był dostępny bez logowania przez 6 godzin.', effects: 'Dziennik pokazał dwa pobrania z zewnątrz.', actions: 'Link wyłączony, klucze wymienione, przegląd ustawień zasobników.', authority: '2026-10-08', people: '2026-10-09', rev: 3,
      log: [
        log('2026-10-08T11:02:00', 'wilk', 'Zmieniono status', [ch('Status', 'W analizie', 'Zgłoszone'), ch('Zawiadomienie urzędu', 'Brak', '08.10.2026')]),
        log('2026-10-06T14:20:00', 'wilk', 'Zmieniono status', [ch('Status', 'Otwarte', 'W analizie')]),
        log('2026-10-06T13:52:00', 'woj', 'Dodano naruszenie'),
      ],
    },
    {
      id: 'NR-2026-001', name: 'Zgubiony telefon służbowy', status: 'zamknięte', owner: 'kow', assets: ['ZAS-0041'], severity: 'niska', source: 'Pracownik', reporter: 'Anna Kowalska',
      found: '2026-05-19T17:45', about: 'Telefon z zapisanymi kontaktami klientów został w taksówce.', effects: 'Brak śladów odczytu, urządzenie było zaszyfrowane.', actions: 'Zdalne wyczyszczenie telefonu, nowe hasła.', authority: '', people: '', rev: 3,
      log: [
        log('2026-05-22T09:10:00', 'wilk', 'Zmieniono status', [ch('Status', 'W analizie', 'Zamknięte')], 'Urządzenie zaszyfrowane i wyczyszczone, ryzyko niskie.'),
        log('2026-05-20T08:30:00', 'wilk', 'Zmieniono status', [ch('Status', 'Otwarte', 'W analizie')]),
        log('2026-05-19T18:20:00', 'kow', 'Dodano naruszenie'),
      ],
    },
  ];
  OD.BASES = ['Zgoda', 'Umowa', 'Obowiązek prawny', 'Żywotne interesy', 'Zadanie w interesie publicznym', 'Uzasadniony interes'];
  OD.SOURCES = ['Pracownik', 'Zespół IT', 'Alert systemowy', 'Osoba, której dane dotyczą', 'Firma zewnętrzna'];
  OD.EXTERNAL_REGISTER = 'Rejestr czynności w systemie EOD';

  OD.VIEWS = {
    pelny: { who: 'lis', label: 'Katarzyna Lis', role: 'Pełny dostęp', icon: 'shield', hint: 'Czyta, zmienia i eksportuje zadania AI oraz oba rejestry.', events: 'all', jobs: 'all', act: true, brk: true, catalog: 'all', edit: true, fill: true, correct: true, csv: true },
    inspektor: { who: 'wilk', label: 'Marta Wilk', role: 'Inspektor ochrony danych', icon: 'eye', hint: 'Prowadzi rejestry i ewidencję. Nie widzi treści cudzych rozmów.', events: 'all', jobs: 'all', act: true, brk: true, catalog: 'all', edit: true, fill: true, correct: true, csv: true },
    audyt: { who: 'maj', label: 'Olga Maj', role: 'Odczyt bez eksportu', icon: 'lock', hint: 'Czyta wszystko, ale nic nie zmienia i nie pobiera plików.', events: 'all', jobs: 'all', act: true, brk: true, catalog: 'all' },
    autor: { who: 'nowak', label: 'Paweł Nowak', role: 'Własne zadania AI', icon: 'person', hint: 'Widzi i uzupełnia tylko zadania, które sam uruchomił. Bez rejestrów.', events: 'own', jobs: 'own', act: false, brk: false, catalog: 'own', fill: true },
    opiekun: { who: 'ziel', label: 'Tomasz Zieliński', role: 'Opiekun zasobu', icon: 'folder', hint: 'Widzi tylko swoje zbiory i zdarzenia. Bez dostępu do rejestrów i ewidencji AI.', events: 'own', jobs: false, act: false, brk: false, catalog: 'own' },
    zewn: { who: 'wilk', label: 'Marta Wilk', role: 'Rejestr poza TentaFlow', icon: 'external-link', hint: 'Tylko ewidencja AI. Czynności wskazuje się numerem z innego systemu.', events: 'all', jobs: 'all', act: false, brk: false, catalog: 'all', fill: true, correct: true, csv: true, external: true },
  };
})();
