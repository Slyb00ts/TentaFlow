// ============ File: guide.js - Open self-contained examples without discarding changes made in the main walkthrough. ============
(() => {
  const OD = window.OD;
  const { esc } = OD;
  const steps = {
    przebieg: [
      ['Rozmowa', 'Trzy pytania w jednym czacie', 'Rozwiń pytanie i każde z jego wywołań. Linia po lewej prowadzi do rodzica.', 'zdarzenia/ROZ-7F21'],
      ['Próby', 'Który model odpowiedział?', 'Porównaj nieudaną próbę z kolejną. Zaznacz próbę na osi czasu lub w drzewie.', 'zdarzenia/W-20489-06'],
      ['Agent', 'Drugie pytanie i zlecone prace', 'Rozwiń pracę agenta i sprawdź, które wywołania należą do jego pomocnika.', 'zdarzenia/ZAD-20490'],
      ['Awaria', 'Brakuje końca wywołania', 'Sprawdź, co potwierdził drugi węzeł i dlaczego wyniku nie można jeszcze ustalić.', 'zdarzenia/ZAD-20491'],
      ['API', 'Zlecenie z portalu klienta', 'Prześledź zadanie uruchomione przez usługę poza czatem.', 'zdarzenia/ZAD-20488'],
      ['Wyszukiwanie', 'Jedna próba, cała ścieżka', 'Szukaj po identyfikatorze próby. Przejdź do rodzica albo wyczyść wyszukiwanie.', 'zdarzenia', 'search'],
      ['Konto', 'Jak to widzi inspektor?', 'Porównaj dostęp do metadanych i do treści cudzego pytania.', 'zdarzenia/ZAD-20489', '', 'inspektor'],
      ['Błąd', 'Obie próby zakończyły się błędem', 'Porównaj pierwszą próbę klasyfikacji zgłoszenia i ponowienie. Sprawdź, co przekazano do ręcznej oceny.', 'zdarzenia/ZAD-20480'],
      ['Głos', 'Pytanie zadane głosem', 'Zobacz, które wywołanie przetworzyło nagranie, a które sięgnęło do zbioru. Otwórz też kartę zadania.', 'zdarzenia/ZAD-20471', '', 'autor'],
      ['Harmonogram', 'Kopia zapasowa bez modelu', 'W Zdarzeniach jest ślad pracy. Sprawdź, dlaczego operacja nie dostała karty zadania AI.', 'zdarzenia/WPIS-0310'],
    ],
    rejestry: [
      ['C.1.1', 'Czynności przetwarzania', 'Utwórz wpis roboczy. Przy przejściu do aktywnych sprawdź, co trzeba uzupełnić.', 'ochrona/czynnosci'],
      ['C.1.1', 'Naruszenia ochrony danych', 'Zarejestruj zgłoszenie od pracownika, z działu IT lub z systemu. Wskaż dotknięte zasoby.', 'ochrona/naruszenia'],
      ['C.1.2', 'Od wpisu do wielu zasobów', 'Otwórz lub edytuj czynność. Wskaż co najmniej dwa zasoby, zapisz i przejdź do jednego z nich.', 'ochrona/czynnosci/CP-2026-001'],
      ['C.1.2', 'Od zasobu do obu rejestrów', 'Na karcie zbioru znajdź powiązane czynności i naruszenia. Otwórz wpis, a potem wróć.', 'katalog/ZAS-0021?widok=ochrona'],
      ['C.1.2', 'Od naruszenia do zasobów', 'Wskaż drugi zbiór, zapisz i przejdź z jego karty z powrotem do tego zgłoszenia.', 'ochrona/naruszenia/NR-2026-003'],
      ['C.1.3', 'Tylko dostęp do zasobu', 'Ten sam zbiór w roli „Opiekun zasobu”. Porównaj kartę oraz pozycje w menu. Wybierz konto z pełnym dostępem, żeby wrócić do obu rejestrów.', 'katalog/ZAS-0021', '', 'opiekun'],
      ['C.1.4', 'Skąd wiadomo o naruszeniu?', 'Sprawdź źródło zgłoszenia i osobę odpowiedzialną. Zmień status lub zasoby, następnie zajrzyj do historii.', 'ochrona/naruszenia/NR-2026-003'],
      ['C.1.4', 'Autor, czas i zakres zmian', 'Porównaj poprzednią i bieżącą wartość pola we wpisie czynności.', 'ochrona/czynnosci/CP-2026-003?widok=historia'],
      ['C.1.5', 'CSV czynności', 'Sprawdź identyfikatory wszystkich powiązanych zasobów w podglądzie, a potem pobierz plik.', 'ochrona/czynnosci', 'actCsv'],
      ['C.1.5', 'CSV naruszeń', 'Otwórz podgląd eksportu i znajdź kolumnę asset_ids. Możesz pobrać plik dla każdego z rejestrów.', 'ochrona/naruszenia', 'csv'],
      ['C.1.1', 'Co jest potrzebne do aktywacji?', 'We wpisie roboczym uzupełnij brakujące pola, przypisz właściciela, wybierz zasób i ustaw status „Aktywna”.', 'ochrona/czynnosci/CP-2026-007'],
      ['C.1 / C.2', 'Zadania związane z czynnością', 'Otwórz kartę zadania, które wskazuje tę czynność. Sprawdź, czy powrót zachowuje zakładkę.', 'ochrona/czynnosci/CP-2026-003?widok=zadania'],
      ['C.1.4', 'Zamknięte naruszenie', 'Prześledź przebieg sprawy zagubionego telefonu i zobacz, jakie działania odnotowano.', 'ochrona/naruszenia/NR-2026-001'],
    ],
    ewidencja: [
      ['C.2.1', 'Od pytania do nowego zapisu', 'Wyślij pytanie na przykładowych danych. Otwórz jego przebieg i kartę zadania bez ręcznego dodawania wpisu.', 'czat'],
      ['C.2.1', 'Praca spoza czatu', 'Przyjrzyj się zbiorom i modelom podczas treningu w ML Studio.', 'ochrona/zadania/ZAD-20449'],
      ['C.2.2', 'Jedna karta zadania', 'Porównaj konto, czas, rodzaj operacji, wersje danych i wszystkie próby. Przejdź do konkretnej wersji zbioru.', 'ochrona/zadania/ZAD-20489'],
      ['C.2.3', 'Cel i czynność wewnętrzna', 'Zapisz sam cel, sprawdź pozostały brak. Wróć i dodaj odwołanie do czynności.', 'ochrona/zadania/ZAD-20471'],
      ['C.2.3', 'Tylko C.2, rejestr zewnętrzny', 'Podaj cel i numer czynności prowadzonej poza platformą. Ten przykład ma osobny zestaw zmian.', 'ochrona/zadania/ZAD-20471', '', 'zewn'],
      ['C.2.4', 'Ręczne oznaczenie danych osobowych', 'Wybierz „Tak” przy nieustalonym oznaczeniu. Sprawdź źródło zmiany i listę braków.', 'ochrona/zadania/ZAD-20472'],
      ['C.2.4', 'Które zadania wymagają uzupełnienia?', 'Sprawdź brak celu, brak czynności i brak obu informacji. Zadanie znika z listy po uzupełnieniu ostatniego pola.', 'ochrona/braki'],
      ['C.2.5', 'Cztery filtry i eksport prób', 'Przykład łączy datę, konto, zbiór i wersję modelu. Dopasowanie musi wystąpić w jednej próbie. Porównaj wynik z plikiem CSV.', 'ochrona/zadania', 'match'],
      ['C.2.5', 'Tylko własne zadania', 'Sprawdź, do których zadań i filtrów ma dostęp osoba bez prawa do przeglądania cudzych zleceń.', 'ochrona/zadania', '', 'autor'],
      ['C.2.5', 'Widzę zapisy, nie mogę ich pobrać', 'Porównaj Zadania AI i oba rejestry jako osoba z prawem odczytu bez możliwości edycji i eksportu.', 'ochrona/zadania', '', 'audyt'],
      ['C.2.1', 'Kamera i dwie operacje na strumieniu', 'Odszukaj wersję odcinka nagrania, na którym jeden model wykrywał tablice, a drugi odczytywał ich numery.', 'ochrona/zadania/ZAD-20440'],
      ['C.2.1', 'Destylacja modelu w ML Studio', 'Sprawdź wersje modelu nauczyciela i modelu wynikowego oraz historyczną wersję danych.', 'ochrona/zadania/ZAD-18610'],
      ['C.2.2', 'Dwa modele i dwa zbiory', 'Sprawdź, który model czytał umowy, a który cennik. Zobacz, dlaczego nie wolno połączyć ich na podstawie samego numeru zadania.', 'ochrona/zadania/ZAD-20431'],
      ['C.2.2', 'Która wersja była użyta?', 'Porównaj używaną wcześniej wersję 4 z bieżącą wersją 6 i sprawdź, w których zadaniach je wykorzystano.', 'katalog/ZAS-0024?v=4'],
      ['C.2.3', 'Reguły dla pytań i analizy plików', 'Zmień cel dla pytań o zbiór, wybierz „Wypróbuj w czacie”, wyślij przygotowane pytanie i otwórz nową kartę zadania.', 'katalog/ZAS-0012?widok=zadania'],
      ['C.2.4', 'Oznaczenie osobowe w metadanych zbioru', 'Zmień oznaczenie i podaj powód. Zobacz historię, a w zakładce „Zadania AI” porównaj wcześniejsze zadanie z nowym pytaniem z czatu.', 'katalog/ZAS-0024'],
    ],
    pliki: [
      ['Automatycznie', 'Z projektu do katalogu', 'Dodaj trzy przykładowe pliki do jednego folderu. Model sprawdzi każdy osobno, a zbiór pojawi się w katalogu.', 'projekt/umowy'],
      ['C.2.4', 'Jeden zbiór, różne pliki', 'Wykryto dane w umowie, instrukcja jest techniczna, skan wymaga odczytu. Porównaj wyniki dla tego samego projektu.', 'katalog/ZAS-0012?widok=pliki'],
      ['Model lokalny', 'Wypróbuj własny tekst', 'Wpisz fikcyjne dane, wybierz gotowy przykład lub dodaj plik tekstowy. Klasyfikacja ruszy przy zapisie.', 'katalog/ZAS-0012?widok=pliki', 'paste'],
      ['C.2.1', 'Które pliki dostał model?', 'Porównaj wejścia modelu oceniającego trafność z danymi użytymi przy generowaniu odpowiedzi.', 'ochrona/zadania/ZAD-20489'],
      ['C.2.4', 'Pytanie tylko o instrukcję', 'Wybierz „Użyj w czacie”, wyślij pytanie i otwórz zadanie. Wynik pochodzi z instrukcji, choć w folderze są też umowy z danymi osób.', 'katalog/ZAS-0012?widok=pliki&plik=PL-0012-02'],
      ['Wyjątki', 'Pliki do sprawdzenia', 'Otwórz listę niepewnych wyników i problemów z odczytem. Możesz ograniczyć ją do jednego zbioru.', 'katalog?widok=weryfikacja'],
      ['Weryfikacja', 'Niepewny wynik i korekta', 'Zapisz decyzję z uzasadnieniem. Historia zachowa poprzedni wynik dla tej wersji.', 'katalog/ZAS-0012?widok=pliki&plik=PL-0012-05', '', 'inspektor'],
      ['Nowa wersja', 'Nieczytelny skan', 'Dodaj jako nową wersję przykładowy odczyt tekstu. Sprawdź wynik modelu i obie wersje pliku.', 'katalog/ZAS-0012?widok=pliki&plik=PL-0012-06'],
    ],
    sytuacje: [
      ['Zapis', 'Ewidencja chwilowo niedostępna', 'Zobacz, co dzieje się z pytaniem, gdy nie można zapisać zadania. Przywróć zapis i spróbuj ponownie.', 'czat', 'down'],
      ['Wersja', 'Dostawca nie podaje wersji modelu', 'Zobacz przyczynę blokady w wyborze modelu i wybierz inny model do rozmowy.', 'czat', 'model'],
      ['Dostęp', 'Wejście bez uprawnień', 'Otwórz chroniony adres jako opiekun zasobów. Wróć do tego, co dostępne dla konta.', 'ochrona/naruszenia/NR-2026-003', '', 'opiekun'],
      ['Retencja', 'Szczegóły wygasły, karta zadania pozostała', 'Sprawdź wersję użytych danych, a następnie przejdź do usuniętego zbioru i odczytaj datę usunięcia.', 'ochrona/zadania/ZAD-18802'],
      ['Filtry', 'Żadnych dopasowań', 'Połączenie zbioru i modelu nie wystąpiło w tej samej próbie. Wyczyść filtry i zobacz całą listę.', 'ochrona/zadania', 'none'],
      ['Rejestry', 'Pierwszy wpis w organizacji', 'Zacznij z pustymi rejestrami. Utwórz czynność lub zgłoś naruszenie i sprawdź powiązanie w katalogu.', 'ochrona/czynnosci', 'blank'],
      ['Komplet', 'Wszystkie braki uzupełnione', 'Sprawdź, co pozostaje do sprawdzenia dla zadań z nieustalonym oznaczeniem.', 'ochrona/braki', 'complete'],
      ['Zapis', 'Dwie osoby edytują ten sam wpis', 'Zmień dowolne pole naruszenia i zapisz. Podczas edycji druga osoba przejmuje sprawę. Porównaj wersje przed kolejnym zapisem.', 'ochrona/naruszenia/NR-2026-003', 'conflict'],
      ['Połączenie', 'Jeden węzeł nie odpowiada', 'Sprawdź ostatnią potwierdzoną godzinę. Przywróć łączność i porównaj liczbę zadań oraz dostępność eksportu.', 'ochrona/zadania', 'partial'],
      ['Dokumenty', 'Dokumenty RODO', 'Przygotuj przykładowy dokument. Sprawdź podgląd, pobieranie i unieważnienie.', 'ochrona/dokumenty'],
      ['C.2.3', 'Dwie reguły wskazują różne cele', 'Porównaj obie propozycje, wybierz jedną i zatwierdź. Na karcie sprawdź źródło decyzji oraz historię.', 'ochrona/zadania/ZAD-20489', 'choice'],
    ],
  };
  const labels = { przebieg: 'Zdarzenia', rejestry: 'C.1 · Rejestry', ewidencja: 'C.2 · Zadania AI', pliki: 'Analiza plików', sytuacje: 'Pozostałe stany' };
  const exercises = new Set(['blank', 'complete', 'conflict', 'partial', 'choice']);
  const begin = (item) => {
    const [, , , path, action, view = 'pelny'] = item;
    OD.clearNotices();
    OD.view = view;
    OD.recording = true;
    OD.resetChat();
    OD.stack = [];
    OD.exercise = null;
    OD.ui = OD.freshUi();
    if (exercises.has(action)) {
      const sample = OD.makeWorld(action === 'blank');
      OD.exercise = { action, sample };
      if (action === 'choice') {
        const rule = sample.rules.chat;
        rule.purpose = { text: 'Sprawdzenie warunków reklamacji', from: rule.from };
        rule.ref = { kind: 'in', id: 'CP-2026-003', from: rule.from };
        OD.inheritForChat(sample, sample.jobs['ZAD-20489'], 'ZAS-0012');
      }
      if (action === 'blank') {
        sample.activities = [];
        sample.breaches = [];
      }
      if (action === 'complete') {
        for (const job of OD.gaps()) {
          job.purpose ||= { text: 'Weryfikacja jakości obsługi', from: 'wpisano w ćwiczeniu' };
          job.ref ||= { kind: 'out', register: 'Rejestr szkoleniowy', id: 'TEST/2026/' + job.id, from: 'wpisano w ćwiczeniu' };
        }
      }
    }
    if (action === 'search') {
      Object.assign(OD.ui.ev, { q: 'P-20489-04', sel: 'P-20489-04', at: window.innerWidth <= 720 ? 'W-20489-06' : null });
    }
    if (action === 'match' || action === 'none') {
      Object.assign(OD.ui.jobs, { from: '2026-12-21', to: '2026-12-21', who: 'lis', asset: 'ZAS-0012', model: action === 'match' ? 'gemma' : 'klas4' });
    }
    OD.go('#/' + path, { from: 'Scenariusze' });
    if (action === 'down') OD.showRecordingDown();
    if (action === 'model') OD.showModelMenu();
    if (action === 'paste') OD.openFileWindow('ZAS-0012');
    if (action === 'actCsv') OD.exportRegister('act');
    if (action === 'csv') OD.exportRegister('brk');
    if (action === 'conflict') OD.entryForm('brk', OD.entry('brk', 'NR-2026-003'));
  };
  OD.mountExercise = (main) => {
    const page = main.querySelector('.page');
    if (!page) return;
    const notice = document.createElement('aside');
    notice.className = 'card example-notice' + (OD.partial() ? ' caution' : '');
    const title = OD.partial() ? 'Lista niepełna' : 'Ćwiczenie na osobnej kopii danych';
    const text = OD.partial()
      ? 'Brak połączenia z serwer-gpu-1. Ostatnia pełna synchronizacja o 12:39. Eksport będzie dostępny po ponownej synchronizacji.'
      : 'Po zakończeniu wrócisz do swoich danych. Zmiany w tym ćwiczeniu zostaną pominięte.';
    notice.innerHTML = `<div><strong>${title}</strong><p>${text}</p></div><tf-button size="sm" variant="secondary" icon="restore">${OD.partial() ? 'Przywróć łączność' : 'Zakończ ćwiczenie'}</tf-button>`;
    notice.querySelector('tf-button').addEventListener('click', () => {
      if (OD.partial()) {
        OD.exercise = null;
        OD.refresh();
        OD.toast('Lista kompletna', 'Oba węzły potwierdziły zapis zadań.');
      } else {
        OD.go('#/scenariusze/sytuacje');
      }
    });
    page.prepend(notice);
  };
  OD.guideScreen = (section) => {
    const active = Object.hasOwn(steps, section) ? section : 'przebieg';
    const all = Object.entries(steps).flatMap(([group, list]) => list.map((item, index) => ({ group, index, item })));
    const fold = (text) => text.toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').replaceAll('ł', 'l');
    const cards = (query) => {
      const fields = fold(query).trim().split(/\s+/).filter(Boolean);
      const subset = all.filter(({ group, item }) => {
        if (!fields.length) return group === active;
        const role = OD.VIEWS[item[5] || 'pelny'];
        const haystack = fold([labels[group], ...item.slice(0, 4), role.role, role.label].join(' '));
        return fields.every((word) => haystack.includes(word));
      });
      if (!subset.length) return '<tf-empty-state icon="search" title="Brak pasujących przykładów" message="Spróbuj wpisać np. eksport, próba albo C.2.4."></tf-empty-state>';
      return `<ol class="guide-list">${subset.map(({ group, item, index }) => {
        const [mark, title, lead, , action, view = 'pelny'] = item;
        return `<li><span class="guide-mark">${esc(mark)}</span><div><h2>${esc(title)}</h2><p>${esc(lead)}</p>
          <small>${fields.length ? labels[group] + ' · ' : ''}${esc(OD.VIEWS[view].label)} · ${esc(OD.VIEWS[view].role)}${exercises.has(action) ? ' · Osobna kopia danych' : ''}</small></div>
          <tf-button variant="secondary" size="sm" icon="arrow-right" data-group="${group}" data-example="${index}" aria-label="Otwórz przykład. ${esc(title)}">Otwórz</tf-button></li>`;
      }).join('')}</ol>`;
    };
    const html = `<div class="page guide">
      <header class="page-h"><div><h1 tabindex="-1">Scenariusze makiety</h1>
        <p>Otwórz przykład z wybranym kontem i gotowymi filtrami.</p></div>
        <div class="acts"><tf-button variant="secondary" icon="restore" data-example-reset>Przywróć dane</tf-button></div>
      </header>
      <tf-searchbox class="guide-search" placeholder="Szukaj we wszystkich przykładach (${all.length})" debounce="100"></tf-searchbox>
      ${OD.sectionSwitcher('guide-tabs', 'Wybierz zakres', active, Object.entries(labels))}
      <section aria-label="Przykłady" class="card guide-cards">${cards('')}</section>
      <p class="guide-note">Wszystkie osoby i wpisy są przykładowe. Zmiany pozostają w otwartej karcie do odświeżenia. Ćwiczenia oznaczone jako osobna kopia nie zmieniają głównego zestawu.</p>
    </div>`;
    return { html, mount: (main) => {
      const tabs = main.querySelector('.guide-tabs');
      tabs.addEventListener('change', (event) => {
        if (event.target === tabs && event.detail.value !== active) OD.go('#/scenariusze/' + event.detail.value, { replace: true });
      });
      const list = main.querySelector('.guide-cards');
      const search = main.querySelector('.guide-search');
      const update = () => {
        tabs.hidden = Boolean(OD.guideSearch.trim());
        list.innerHTML = cards(OD.guideSearch);
      };
      if (OD.guideSearch) { search.value = OD.guideSearch; update(); }
      search.addEventListener('search', (e) => {
        OD.guideSearch = e.detail.value;
        update();
      });
      list.addEventListener('click', (e) => {
        const link = e.target.closest('[data-example]');
        if (link) begin(steps[link.dataset.group][Number(link.dataset.example)]);
      });
      main.querySelector('[data-example-reset]').addEventListener('click', () => {
        OD.window({ title: 'Przywrócić przykładowe dane?', body: '<p class="w-lead">Wprowadzone w tej karcie zmiany zostaną cofnięte. Pobrane już pliki pozostaną na urządzeniu.</p>', foot: OD.windowFoot('Przywróć dane'), action: (act, win) => {
          win.close(true);
          OD.reset();
          OD.view = 'pelny';
          OD.go('#/zdarzenia');
          OD.toast('Przywrócono dane', 'Możesz ponownie wypróbować wszystkie scenariusze.');
        } });
      });
    } };
  };
})();
