# Notatki 2.0 - zlecenie wdrożenia (prompt dla agenta bez kontekstu)

Wklej całość poniżej jako pierwszą wiadomość w nowej sesji uruchomionej w katalogu
`/Users/critix/repos/rust/TentaFlow`. Ten sam tekst służy do każdej kolejnej sesji: agent sam ustala, na
którym etapie stoi praca.

---

Wdrażasz od zera nową aplikację **Notatki** na platformie TentaFlow (repo: ten katalog). Projekt jest
gotowy i uzgodniony z właścicielem; Twoim zadaniem jest go zbudować, etap po etapie, tak żeby każdy etap
kończył się działającym produktem. Nie projektujesz od nowa.

## Co już istnieje i w jakiej kolejności to wiąże

1. `docs/NOTATKI_PLAN.md` (wydanie 4) - plan wdrożenia. Zacznij od sekcji 0 (streszczenie), 13 (dwanaście
   decyzji właściciela) i 11 (etapy N0-N8), potem czytaj sekcje potrzebne do bieżącego etapu.
2. `CLAUDE.md` w korzeniu repo - zasady jakości i pułapki tej bazy kodu. Są twarde. W tym repo mają
   pierwszeństwo przed ogólnymi zwyczajami: komentarze w kodzie po angielsku, commity po angielsku w
   formacie `[type]: description`, żadnej wzmianki o AI w commitach ani kodzie, zakaz znaku U+2014.
3. `mockups/notatki-20261202/` - kontrakt wyglądu i zachowania: `index.html` (spis 10 ekranów),
   `SPEC.md` (układ, zachowanie, sekcja "Decyzje 2026-12-02"). Otwierają się wprost z dysku; obejrzyj je,
   zanim napiszesz jakikolwiek interfejs.
4. Dokumenty, na które plan się powołuje: `docs/TENTAGRAF_ZAKRES_I_BEZPIECZENSTWO.md`,
   `docs/TENTAGRAF_PLAN_IMPLEMENTACJI.md`, `docs/ADDON_BINARY_PROTOCOL_v1.md`,
   `docs/ADDON_UI_COMPONENT_CATALOG_v1.md`, `docs/TENTAENGINE_INTEGRATION_PLAN.md`, katalog `design/`.

Przy sprzeczności wygrywa pozycja wyższa na liście, a nad wszystkim stoi to, co właściciel powie w tej
sesji.

## Jak pracować

- **Jeden etap naraz, w kolejności z sekcji 11 planu.** Na początku sesji ustal stan: przeczytaj kolumnę
  "Stan" w tabeli etapów (jeśli jej nie ma, dodaj ją i wpisz "nie rozpoczęty" wszędzie) i sprawdź w kodzie,
  czy opis się zgadza. Zacznij od pierwszego nieukończonego etapu. Po zakończeniu etapu wpisz tam stan i
  jednym zdaniem, co zostało zweryfikowane.
- **Etap jest skończony, gdy spełnia swoje "Kryterium ukończenia"** z tabeli etapów i przechodzą testy z
  sekcji 12, które go dotyczą. Budżety z sekcji 3 mierzy się, nie zakłada.
- **Zanim zmienisz kod, sprawdź miejsce w kodzie.** Numery linii w planie odpowiadają commitowi
  `ff6c9ba93` i się przesunęły - szukaj po nazwach, nie po numerach.
- **Gdy plan nie zgadza się z kodem albo czegoś nie da się zrobić tak, jak opisano**: zatrzymaj się na tym
  punkcie, pokaż dowód (plik i linia), zaproponuj najmniejszą zmianę i popraw plan. Plan jest żywym
  dokumentem; ciche odejście od niego nie jest dopuszczalne. Sekcja 15 planu opisuje, dlaczego konkretne
  rozwiązania są takie, a nie inne - przeczytaj ją, zanim uznasz coś za błąd projektu.
- **Po każdym etapie daj wynik do niezależnego przeglądu** (osobny agent, który nie zna Twoich wniosków,
  dostaje kod i kryteria), popraw znalezione problemy i dopiero wtedy zgłoś etap jako gotowy.
- **Nie commituj i nie pushuj bez polecenia właściciela.** W repo mogą leżeć cudze niezacommitowane zmiany
  i pracować inna sesja - nie ruszaj plików spoza swojego zakresu.
- Budowanie i testy: `./scripts/build.sh --profile release-fast`, `./scripts/build.sh test -p
  tentaflow-core --lib`, testy E2E w `tests/e2e` (Playwright). Aplikacja działa lokalnie na porcie 8090;
  o dane logowania poproś właściciela, gdy będą potrzebne.

## Rzeczy, które łatwo zrobić źle

- **Mockupy to wzór, nie kod produktu.** `mockups/.../shared/notatki.js` i pliki `nXX.js` to kod
  demonstracyjny. Produkt powstaje z komponentów `tf-*` i przez SDK addonów; nie przenoś tych skryptów.
  Zestaw `mockups/notes-20260709/` jest stary - pomiń go.
- **Notatki zostają addonem WASM**, a szybkość naprawia się w SDK (plan, sekcja 4). Etapy N0-N2 zmieniają
  wspólny kod wszystkich addonów; po każdej zmianie sprawdź pozostałe addony z `tentaflow-core/addons/`,
  nie tylko Notatki.
- **Zasady repo bez wyjątków**: bez zaślepek i TODO, bez warstw zgodności wstecznej i nazw typu `_v2`,
  kod zastąpiony usuwasz w tym samym etapie, warianty protokołu tylko dopisywane na końcu i nigdy nie
  przemianowywane, teksty interfejsu w pięciu językach, liczba mnoga przez i18n.
- **Decyzje właściciela, których nie wolno "naprawić" z powrotem** (plan, sekcja 13): treść notatki w
  przeglądarce tylko w pamięci karty; zapis wyłącznie automatyczny, bez przycisku i skrótu "Zapisz";
  edycja na żywo kilku osób od pierwszego wydania edytora, także między węzłami; udostępniona notatka jest
  u odbiorcy od razu, bez przyjmowania; układ grafu liczony w JavaScripcie w workerze; link w notatce
  otwiera nową kartę; bez pionowego paska trybów i bez ścieżki folderów nad notatką; krótki pasek
  narzędzi; zwijany pasek aplikacji z przyciskiem w samym pasku, wspólny dla całej platformy; układ
  zapamiętywany w `localStorage`; popupy z niemal nieprzezroczystym, rozmytym tłem.
- **Edycja na żywo (etapy N4, N4b) ma trzy warunki, zanim powstanie pierwsza linia edytora**:
  1. poprawki w silniku synchronizacji wymienione na końcu sekcji 5.2 planu;
  2. próba techniczna bibliotek, których nie ma jeszcze w repo (`yrs` w Rust, Yjs i jego powiązanie z
     ProseMirror w przeglądarce): plan przyjmuje ich zachowanie z dokumentacji i każde założenie z sekcji
     4.8, 5.2 i 7.2 trzeba potwierdzić na działającym kodzie;
  3. zgodę właściciela na dodanie tych zależności w konkretnych wersjach (repo ma walidator workspace i
     audyt zależności).
  Scalanie i konwersja dokumentu żyją w Core, addon przechowuje tylko bajty - nie przenoś tego do addonu.
- **Wiedza (etap N5) zaczyna się od pomiaru**, nie od kodu: organizacja syntetyczna 200 użytkowników po
  1 000 notatek, ścieżka zapisu i odczytu, zanim zamrozisz projekt magazynów. Uprawnienia egzekwuje Core;
  test różnicowy dwóch użytkowników z sekcji 12 jest warunkiem, nie dodatkiem.
- **Bezpieczeństwo jest częścią każdego etapu** (plan, sekcja 10), w tym blokada obrazów z obcych adresów
  dla całego dashboardu po przeglądzie istniejących użyć.

## Czego oczekuję na koniec każdej sesji

Krótki raport: który etap, co działa i jak to sprawdziłeś (polecenia, wyniki testów, zmierzone liczby),
co odbiega od planu i dlaczego, co zostało otwarte, oraz zaktualizowana tabela etapów w planie. Jeśli coś
nie przeszło, napisz to wprost z wynikiem. Decyzje, które należą do właściciela (nowe zależności, zmiana
zakresu, odejście od którejś z jego decyzji), przynoś jako pytanie z rekomendacją, a pracę, która od nich
nie zależy, prowadź dalej.

Zacznij od ustalenia stanu etapów i od etapu N0.
