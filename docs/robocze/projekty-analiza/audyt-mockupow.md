# Audyt mockupów modułu Projekty - `projekty-praca-20260929`

Data audytu: 03.12.2026. Zakres: 46 ekranów produktowych (P01, A01-A07, B01-B06, C01-C05, D01-D12 bez D07, E01-E08, F01-F07, G01), 2 przewodniki weryfikacji (V01, V02), `index.html`, `SPEC.md`, `shared/`. Punkt odniesienia dla układu: `mockups/notatki-20261202/n01-obszar-roboczy.html`.

## 0. Metodyka

- Przeczytane w całości: `SPEC.md`, `index.html`, `_szablon.html`, wspólne style (`styles.css`, `projekty.css`, `praca.css`), kontrakt oryginału `projekty-20260723/shared/BUILD_CONTRACT.md` i nagłówek `notatki-20261202/SPEC.md`.
- Treść każdego ekranu wyciągnięta z wyrenderowanej strony (Playwright headless Chromium, z pominięciem powtarzalnego nagłówka projektu): plik roboczy `scratchpad/texts.txt`.
- Zrzuty 1600x1000 (widok) i pełnej strony dla wszystkich 49 plików: `scratchpad/old-shots/<plik>.png` i `<plik>-full.png`. Zrzut porównawczy Notatek: `scratchpad/notatki-shots/n01-obszar-roboczy.png`.
- Metryki z DOM (`scratchpad/old-shots/metrics.json`): położenie i szerokość `.screen`, `.screen-frame`, `.main`, nagłówka projektu, pasków zakładek, pierwszego elementu treści, wysokość dokumentu, liczba przycisków, tabel, linków `#` i linków do innych plików.
- Graf nawigacji: dla każdego ekranu linki wychodzące i przychodzące.
- Obejrzane wzrokowo: A01, A02, A03 (pełny), A06, B05, C01, C03, D01, D04, D08, E01-E08 (E05 pełny), F01, G01, P01, V01, Notatki N01.

Uwaga do odczytu: liczniki KPI animują się od zera (`data-count`), więc w tekście z DOM część liczb była w połowie animacji. W raporcie podaję wartości końcowe z HTML.

---

## 1. Najważniejsze ustalenia

1. **Treść jest dobra, kontener zły.** Na ekranach projektu pierwszy element treści zaczyna się na wysokości 392-506 px z 1000. Treść widoczna bez przewijania zajmuje 36-44% ekranu 1600x1000 (Notatki: ok. 82%). Do tego 40 px marginesu górnego, ramka `.screen-header` 59-75 px, `.screen` ograniczony do 1440 px (po 80 px pustego miejsca z każdej strony) i obszar `.main` szeroki tylko 1150 px. Strona przewija się w całości: od 1,0 do 3,3 wysokości ekranu (A03 = 3253 px).
2. **Za dużo poziomów nawigacji.** Na zwykłym ekranie zadań jest 6 warstw nad treścią: menu boczne, okruszki, nagłówek projektu z chipami (148-176 px), 10 zakładek projektu, przełącznik 7 podwidoków, dwa rzędy filtrów. Na E02 dochodzą jeszcze zakładki wewnętrzne i chipy filtrów (8 warstw). Ustawienia mają osobny pasek 10 pozycji, który zastępuje zakładki projektu, a edytor workflow (D01) w ogóle opuszcza powłokę projektu.
3. **Powtarzalny nagłówek projektu** (nazwa, przełącznik podprojektów, status, 4-6 chipów, 3 przyciski, dzwonek) jest na 40 ekranach i zawsze zajmuje 150-180 px. Informacja z niego jest potrzebna raz, a nie na każdym ekranie.
4. **Wymagania właściciela pokryte nierówno.** Dobrze: zadania i tablica, SLA czasu pracy, git (ustawienia), SBOM i VEX, PSIRT z zegarem CRA, pentest, wyjątki i obowiązki, roadmapa wdrożenia z datami, zasoby. **Brakuje całkowicie:** SLA per klient i umowa (D09 wprost pisze „Bez polityk per klient”), raport SLA dla klienta, roadmapa produktu (C02 miała być dla NextApp, ale pokazuje Wdrożenie DCIM), BPMN jako procedura w działaniu z terminem kroku (jest tylko edytor jednego workflow), osobne procedury dla podatności i dla błędów, widok programisty (moje MR, review, gałęzie), widok testera (plan, rundy, przypadki), portfel i rejestr ryzyk dla PM, dokumenty CRA (dokumentacja techniczna, deklaracja zgodności, polityka CVD, advisory), SPDX, incydent (nie podatność) w zegarze CRA.
5. **Niespójności danych i pojęć.** Ta sama bramka bezpieczeństwa 2.5.0 jest zielona w B05 („0 Critical i High”) i żółta w E07 („2 znaleziska High, 1 w triage”). E03 pokazuje „0 Critical · 3 High”, B03 pokazuje „0 Critical, 0 High”. Pentester zewnętrzny to „Bartosz Krawiec, Cyber Audit, do 30.10” w D02 i „Kacper Bielecki, RedCell, do 24.10” w E06. Termin SLA NA-231 to 10:10 w A03, A06 i A01, a 14:00 w B03. Słowo „funkcja” znaczy raz rolę osoby (D02: PM, Developer), raz włączony obszar projektu (D03: „Funkcje projektu”). „MR” używane także dla GitHuba (tam PR).
6. **Nawigacja między projektami myli.** Zakładka „Roadmapa” w projekcie NextApp przenosi do podprojektu Wdrożenie DCIM (C01). Zakładki Przegląd, Wiedza, Dokumentacja, Chat, Połączenia to `href="#"` (19-30 martwych linków na ekran). Zakładka Testy prowadzi tylko do Środowisk (D06), bo reszta Testów to stare ekrany z `projekty-20260723`.
7. **Ograniczenia z `projekty-20260723`.** SPEC (rewizja 3) nakazał „rozszerzać, nie projektować od nowa”: zachować `detail-header`, kolejność zakładek, `.page-head`, ramkę `.screen` 1440 px, oryginalną listę i tablicę. To one wymusiły układ „strona z nagłówkiem i przewijaniem” zamiast obszaru roboczego. Z oryginału zostały też metryki kart projektów (przypadki, usterki, dokumenty), bo Projekty były kiedyś aplikacją testów i dokumentacji.
8. **Najlepszy wzorzec w zestawie to D01 i E04.** D01 (płótno, paleta, inspektor, pasek stanu) jest najbliżej układu pełnoekranowego (64% powierzchni na pracę). E04 (tabela i panel szczegółów obok) to dobry wzorzec układu lista + szczegóły dla całego nowego zestawu.

---

## 2. Pomiar zajętości ekranu

Viewport 1600x1000. „Start treści” = współrzędna Y pierwszego elementu pod paskami nawigacji. „Treść” = 1150 x (1000 - start) / 1 600 000. „Strona” = wysokość dokumentu w ekranach.

| Ekran | Start treści (px) | Treść widoczna | Strona | Uwagi |
|---|---|---|---|---|
| N01 Notatki (wzorzec) | 40 | ok. 82% | 1,0 | 1360 px szerokości, przewijają się tylko panele |
| D01 Workflow | 114 | 64% | 1,0 | jedyny ekran „roboczy”, ale wciąż w ramce `.screen` |
| A01, C04 (poziom aplikacji) | 270 | 52% | 1,2 | brak nagłówka projektu |
| P01 | 324 | 49% | 1,2 | |
| D02-D12 (Ustawienia) | 330-346 | 47-48% | 1,0-2,3 | pasek 10 pozycji Ustawień |
| F01-F07, G01 | 363-416 | 42-46% | 1,2-2,4 | własny nagłówek modułu |
| B05, B06, E03-E08 | 392 | 44% | 1,4-2,3 | |
| C01-C03, C05, E01, E02 | 420 | 42% | 1,3-2,0 | nagłówek podprojektu z linią „dziedziczy” (176 px) |
| A02, A03, A05, A06, B01-B04 | 442-459 | 39-40% | 1,1-3,3 | tablica A02 zaczyna się realnie na Y≈550 (ok. 33%) |
| A04, A07 | 497-506 | 36% | 1,1-1,4 | |

Wnioski z pomiaru:

- **Marnowane stałe miejsce na każdym ekranie projektu:** 40 px marginesu + 59-75 px `.screen-header` + 14 px odstępu + 22 px paddingu `.main` + 25 px okruszków + 150-176 px nagłówka projektu + 50 px zakładek + 50 px podwidoków ≈ 410-450 px pionu. W poziomie: 80 px x 2 marginesy `.screen` + 26 px x 2 paddingu `.main`.
- **Tablica (A02):** kolumny po ok. 250 px, z 6 kolumn widać 4,3; ostatnie dwie wymagają przewijania w bok. Na pełnym ekranie (ok. 1360 px pracy) zmieściłoby się 6 kolumn po 220 px.
- **Lista (A06):** wiersz ma 80-100 px, w widoku mieści się 4,5 wiersza z 14. Przy wierszu 40 px i starcie treści na Y≈120 zmieściłoby się ok. 20 wierszy.
- **Karta zadania (A03):** 3,3 ekranu. Prawa kolumna to 9 kart jedna pod drugą (status, SLA, bezpieczeństwo zmiany, szczegóły, powiązania, czas, historia); historia rund testów jest na samym dole, ok. 2 ekrany przewijania.

---

## 3. Audyt ekran po ekranie

Legenda ról: PM, DEV (programista), QA (tester), SEC (security, PSO), RM (release manager), ADM (administrator projektu lub organizacji), KL (obsługa klienta, utrzymanie).
„Martwy koniec” = ekran, z którego nie da się dojść dalej w naturalnym kierunku pracy albo którego istotne linki to `#`.

### Poziom aplikacji

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| P01 Lista projektów | wybór projektu | wszyscy, PM | zakładki aplikacji (Projekty, Moja praca, Zasoby), `.page-head`, Karty/Tabela, filtry, karty projektów z drzewem podprojektów | drzewo podprojektów na karcie NextApp, „1 blisko SLA” przy podprojekcie | metryki z dawnej aplikacji testów (przypadki, usterki, dokumenty, %) - nic o wydaniu, SLA, ryzyku, roadmapie; to nie jest portfel PM | start 324, 49%; karty po 360 px z dużą ilością pustego miejsca | karty innych projektów prowadzą donikąd |
| A01 Moja praca | start dnia | PM (Anna); wariantu DEV z SPEC nie zrobiono | „Dzień dobry, Anno”, „Na dziś” (5 pozycji z jedną akcją), moje zadania w 3 kolumnach, mini-sprint, wskazówka, „Agenci pracują dla Ciebie” | „Na dziś” max 5 z jedną akcją przy pozycji - wzorzec do zachowania; agenci z postępem | podwójny tytuł (nagłówek „Moja praca” i powitanie), stała `.hint-card`, 3 kolumny po 2 karty marnują miejsce; brak gałęzi, MR i review dla programisty, brak rundy i środowiska dla testera | 52% | nie |
| C04 Zasoby zespołów | obłożenie ludzi w organizacji | PM, kierownik, dyrektor | mapa osoby x tygodnie, grupy działów, panel „Brakuje w listopadzie”, przeciążenia, nieobecności | rozwinięcie osoby na projekty, panel braków z propozycją (np. regresja dla agenta) | 12 kolumn tygodni plus wiersze sum grup - gęsto, ale czytelnie | 52% | „Zaproponuj wyrównanie” bez dalszego ekranu |

### Grupa A - zadania

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| A02 Tablica | praca w sprincie | DEV, QA, PM | 7 podwidoków Zadań, przełącznik zakresu „Ten projekt / Z podprojektami”, 2 rzędy filtrów, 6 kolumn z workflow, WIP, karty z typem, kluczem, wagą, modułem, SLA, rundą, blokadą, MR, awatarem; przeciąganie z „Cofnij” | WIP, pierścień SLA, odróżnienie agenta, karty podprojektów z „u siebie: …”, przeciąganie z toastem | karta ma do 9 znaczników; kolumna „Do weryfikacji” powtarza podwidok A05; „Wiersze: podprojekty” w drugim rzędzie filtrów | tablica od Y≈550, ok. 33%; 4,3 z 6 kolumn | zakładki Przegląd, Wiedza, Dokumentacja, Chat, Połączenia = `#` |
| A03 Karta zadania | wszystko o jednym zadaniu | wszyscy | lewa kolumna: opis ze zrzutem, nagranie agenta, kroki, załączniki, komentarze; prawa: status z jedną akcją, SLA z eskalacją, bezpieczeństwo zmiany (STRIDE, ASVS, review Championa), szczegóły, powiązania (zależność, gałąź, MR z pipeline), czas, historia z rundami | kompletność; ścieżka eskalacji ze struktury; „Przekaż do testów” mówi, do kogo trafi; rundy testów w historii | 3,3 ekranu; nad zadaniem stoi cały nagłówek projektu i 7 podwidoków; 9 kart w prawej kolumnie; duży odtwarzacz; brak zakładki Git (commity, pipeline) i Testy (przypadki rundy) | zadanie od Y=457 | nie (ale wejście tylko z A01, A02, A06) |
| A04 Nowe zadanie (okno) | szybkie zgłoszenie | QA, PM, DEV | 5 kart typu, waga z czasem SLA, polityka i podgląd terminu, wklejanie zrzutu, moduł, „Więcej opcji” (projekt, wykonawca, tester, wersja) | minimum pól, podgląd terminu SLA, „kto dalej” | brak wyboru klienta i umowy (z której wynika SLA), brak repozytorium; okno długie, tablica pod spodem ma inne dane niż A02 | 36% | nie |
| A05 Do weryfikacji | triage zgłoszeń automatów | PM, QA | lista 3 zgłoszeń, dowody (zrzut, nagranie, konsola), 3 wystąpienia, podobne zadania, wybór wagi i osoby, Potwierdź / Duplikat / Odrzuć, limit przebiegu agenta | deduplikacja, dowody w jednym miejscu, SLA rusza po potwierdzeniu | dubluje kolumnę tablicy; brak zgłoszeń od klientów (portal, e-mail) | 39% | nie |
| A06 Lista | tabela zadań | PM, DEV | te same filtry co A02, pasek akcji zbiorczych, 6 kolumn, stopka „Pokazano 14 ze 112” | akcje zbiorcze, dwuwierszowe komórki | wiersz 80-100 px, chipy wagi i statusu zajmują kolumny; 4,5 wiersza na ekranie | 39% | nie |
| A07 Tablica podprojektu Utrzymanie | zgłoszenia klienta | KL, PM | linia „dziedziczy / własne”, własny workflow (Zgłoszone, Analiza, Realizacja, Odbiór u klienta, Zamknięte), objaśnienie mapowania na kolumny NextApp | jawne dziedziczenie, mapowanie statusów na rodzica | nagłówek 176 px z chipami dziedziczenia; SLA brane z katalogu NextApp, a nie z umowy klienta; 30 linków `#` | 36% | pozostałe podwidoki = `#` |

### Grupa B - planowanie i wydania

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| B01 Backlog i sprint | planowanie sprintu | PM | backlog (7 z 23), pojemność zespołu po nieobecnościach, sprint 43 (6 z 20 zadań), ostrzeżenie o przekroczeniu | pojemność z urlopami, konkretne „+6 h” przy osobach | trzy wąskie kolumny; backlog i sprint ucięte; brak epików i celu sprintu | 40% | nie |
| B02 Daily | spotkanie dzienne | PM, zespół | streszczenie LLM (Przyjmij/Edytuj), tryb „Prowadź daily” z zegarem, 8 kart osób (od wczoraj, dziś, blokady) | generowane z historii, blokady, tryb prowadzenia | 8 kart x 3 sekcje x 2 przyciski; ceremonia schowana jako podwidok Zadań | 40%, 1,8 ekranu | nie |
| B03 Raport tygodniowy | raport dla kierownictwa | PM | 4 KPI, szkic LLM z kopiowaniem, czas realizacji (wykres), zadania stojące, ping-pong, ryzyka 2.5.0, stan bezpieczeństwa | ping-pong testy-kod, kopiowanie w 3 formatach | ryzyka tylko jako tekst raportu (brak rejestru ryzyk); dane niespójne z A03 (SLA 14:00) i E03 (High) | 40% | nie |
| B04 Ewidencja czasu | karta tygodnia i szacunki | DEV, PM | licznik, siatka dni x zadania, zatwierdzenie; widok „Szacunek vs wykonanie” per typ i moduł | brak rankingu osób, wnioski per moduł | mało; drobny podwidok Zadań | 39% | nie |
| B05 Wersja 2.5.0 | stan wydania | RM, PM | kandydat rc.2, środowisko, 4 bramki jako etapy, „Co naprawdę weszło” (zgodnie z planem / niescalone / bez planu), przycisk zatwierdzenia przygaszony dla PM | porównanie git vs plan - najlepszy element dla RM; jasna odpowiedzialność za bramki | bramki zdublowane z E07 i w innym stanie; brak listy wersji (tylko jedna) | 44% | nie |
| B06 Changelog | changelog z zadań | PM, RM | 3 przełączniki (Wersje/Changelog, wariant, język), szkic LLM ze źródłami, zdania do potwierdzenia, zadania bez zdania, 4 przyciski kopiowania | źródło przy każdym zdaniu, linia bezpieczeństwa bez szczegółów | pasek narzędzi z 3 przełącznikami i 4 przyciskami; wejście tylko z B05 | 44% | nie |

### Grupa C - roadmapa i zasoby

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| C01 Roadmapa: oś czasu | harmonogram wdrożenia u klienta | PM | baner opóźnienia z akcją, porównanie Plan v1/v2, Gantt (strumienie, pozycje, kamienie, zależności, ścieżka krytyczna, święta), lista kamieni, lista 11 zależności tekstem | plan vs prognoza, odchylenie w dniach, baner ze skutkiem i jedną akcją | Gantt zaczyna się na Y≈640; tekstowa lista zależności powtarza strzałki; to roadmapa projektu wdrożeniowego, nie produktu; w NextApp zakładka Roadmapa przenosi tutaj (inny projekt) | 42%, 2 ekrany | nie |
| C02 Teraz / Następnie / Później | horyzonty bez dat | PM | 3 kolumny kart z postępem z zadań, kolor krawędzi = stan | prosty widok dla rozmów z klientem | według SPEC miał to być widok produktu NextApp; zrobiony dla DCIM, więc roadmapy produktu nie ma | 42% | nie |
| C03 Alokacje | kto, kiedy, ile | PM | 3 karty konfliktów z akcją, Gantt z osobami pod pozycjami, zapotrzebowania bez osoby, drugi Gantt obciążenia tygodniowego | konflikty z gotową akcją | dwa razy ta sama oś miesięcy i tygodni; 1,9 ekranu; ciężki plik (78 KB) | 42% | „Obsadź” bez ekranu |
| C05 Przesunięcie (okno) | przeplanowanie | PM | przyczyna (4 karty), propozycja następników z checkboxami, alokacje do przesunięcia, wpływ na kamień | wyliczony wpływ i zapis przyczyny do historii planu | brak | 42% | nie |

### Grupa D - konfiguracja

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| D01 Workflow (Flow Builder, BPMN) | definicja procesu zadań | ADM, PM | paleta 19 elementów, tory funkcji, bramki, zdarzenia git, brzegowy timer SLA, inspektor (Konfiguracja, Przydział, SLA, Zaawansowane), walidacja, import/eksport BPMN, symulacja, wersje | najlepszy układ w zestawie: płótno, paleta, inspektor, pasek stanu; SLA i eskalacja jako elementy BPMN | jeden proces dla wszystkich typów; brak widoku instancji (gdzie jest sprawa, termin kroku); brak gotowych procedur dla podatności i błędów | 64% | tak - opuszcza powłokę projektu; wyjście tylko do D03 |
| D02 Członkowie | ludzie, agenci, konta czasowe | PM, ADM | tabela osób (funkcje, moduły, konta git), agenci, konta czasowe, macierz uprawnień | agenci jawnie oznaczeni, wygasające konto pentestera | 2,3 ekranu; macierz na dole; „funkcja” = rola | 48% | nie |
| D03 Funkcje projektu | włączanie obszarów | ADM | 3 szablony, podgląd paska zakładek, 14 przełączników z zależnościami | zależności („Git wymaga Wersji”), podgląd paska | nazwa myli się z funkcjami osób | 48% | nie |
| D04 SLA i kalendarz | polityki SLA projektu | ADM, PM | polityki kalendarzowa, robocza, bez SLA (czasy per waga, start, pauza, cel, przypomnienia), podgląd przeliczenia terminu, kalendarz roboczy, święta, dni wolne projektu | podgląd przeliczenia (dzień po dniu) - bardzo dobry; pauza w „Czeka na informacje” | jeden czas na wagę (brak rozdzielenia: reakcja / obejście / naprawa); brak umów i klientów; eskalacje konfigurowane gdzie indziej | 48% | nie |
| D05 Moduły | obszary produktu | PM, ADM | KPI, 6 kart modułów (główny dev, tester, zastępcy, ścieżki repo, zdrowie) | ścieżki repo podpowiadające moduł | karty zajmują dużo miejsca przy 6 modułach | 47% | nie |
| D06 Środowiska (zakładka Testy) | środowiska testowe | QA, DevOps | uruchomione środowiska z TTL i kontami testowymi, szablony, sterowniki (Docker, Portainer, Jenkins, GitLab CI, GitHub Actions), okno „Zamów” | TTL, konta per rola, kopiowanie | jedyny ekran zakładki Testy; pozostałe podwidoki to `#` | 43% | tak - reszta Testów nie istnieje w zestawie |
| D08 Integracje git | GitLab i GitHub | ADM, DevOps | karty repozytoriów (dostęp, webhook, tryb), tryby A/B/C, krok CI, klucz API, wzorzec gałęzi, polityka MR bez klucza, dostawy webhooka | kompletny opis integracji; odrzucona dostawa widoczna | tryb pokazany dwa razy na karcie; „MR” dla GitHuba; dostawy tylko GitLab | 47% | nie |
| D09 Podprojekty | drzewo i dziedziczenie | PM, ADM | drzewo z kluczami i licznikami, tabela „dziedziczy / własne” dla ECU, wersja u klienta, „Zakończ podprojekt” | jawne dziedziczenie per obszar, wersja u klienta dla Bezpieczeństwa, NDA | wprost: „Bez polityk per klient”; podprojekt klienta nie ma umowy | 47% | nie |
| D10 Nowy podprojekt (okno) | tworzenie | PM | rodzic, nazwa, prefiks, szablon, widoczność, PM | krótkie kroki | ekran bazowy D09 powtórzony w całości | 47% | nie |
| D11 Zakończ podprojekt (okno) | koniec umowy | PM | otwarte zadania, dostęp, SLA, czas, eksport, retencja, potwierdzenie kluczem | dobrze opisane skutki | „koniec umowy” bez obiektu umowy | 47% | nie |
| D12 Typy zadań | katalog typów | ADM | tabela: typ, workflow, polityka SLA, pola, otwarte | zwięzły (1 ekran) | brak typu „Podatność” i „Incydent” osobno od „Bezpieczeństwo” | 47% | nie |

### Grupa E - plan z dokumentów i bezpieczeństwo

| ID | Cel | Rola | Główne elementy | Dobre | Przeładowane / zbędne | Miejsce | Martwy koniec |
|---|---|---|---|---|---|---|---|
| E01 Wiedza: pliki i plan | przygotowanie planu z dokumentów | PM | lista źródeł z zaznaczaniem, panel boczny: licznik wymagań, 5 etapów, siatka 8 subagentów | plan z dokumentów klienta, „możesz zamknąć okno” | siatka subagentów to szczegół techniczny „na twarz” | 42% | nie (tylko w DCIM) |
| E02 Propozycja planu | przegląd planu | PM | 5 KPI, 4 zakładki (wymagania, pytania, roadmapa i zadania, macierz pokrycia), filtry MUSI/POWINIEN/MOŻE, wymagania z cytatem i stroną | cytaty i źródła, pytania do zamawiającego, macierz pokrycia | 8 poziomów nawigacji; brak klasyfikacji wymagań bezpieczeństwa (SSDLC faza 1) | 42% | nie |
| E03 Bezpieczeństwo: pulpit | stan bezpieczeństwa | SEC, PM | 4 KPI, „Do decyzji” (VEX, wyjątek, sprawa poufna), wersje wspierane z High/Średnie i datą SBOM, oś zdarzeń | spokojny, decyzje człowieka | liczby niespójne z B03, B05, E07; brak widoku faz SSDLC | 44% | nie |
| E04 Znaleziska | triage | SEC, DEV | tabela (ważność, znalezisko, źródło, wersje, stan, osoba), panel propozycji VEX z dowodami z repo, Przyjmij/Odrzuć, zadanie, wniosek o wyjątek | układ lista + szczegóły; dowody jako komendy i wyniki | kolumna „Znalezisko” zawija się w 3-4 linie, bo panel zwęża tabelę; brak skanów sekretów (tylko Trivy, Semgrep, OSV, pentest) | 44% | nie |
| E05 PSIRT | sprawa poufna i zgłoszenie CRA | SEC (PSO) | baner poufności, lista spraw, nagłówek sprawy, zegar CRA 24 h / 72 h / 14 dni, szkic pól ENISA SRP z kopiowaniem, checklista, zadanie poufne, klienci do powiadomienia | zegar CRA - najlepszy element zestawu: wysłane, następny termin z odliczaniem, warunek startu 14 dni | 2,3 ekranu; lista spraw i szczegół sprawy na jednej stronie; brak wariantu „poważny incydent”; advisory tylko jako punkt checklisty | 44% | nie |
| E06 Pentest | zlecenie pentestu | SEC | pasek dni okna, zakres, testerzy (konto czasowe), plan WSTG/ASVS (86 przypadków), retest, import raportu PDF | plan testów i retest w jednym miejscu | inny pentester niż w D02 | 44%, 2,1 ekranu | nie |
| E07 Wydania i SBOM | SBOM i dowody wersji | SEC, RM | karty 3 linii wersji (komponenty, sprawdzenie, baza, bramki, SBOM/VEX/Paczka), różnice SBOM, paczka dowodowa z podpisem, komponenty ręczne | diff SBOM, paczka z podpisem i retencją 10 lat, manifest dla `wwwroot/lib` | bramki powtórzone z B05 w innym stanie; tylko CycloneDX (brak SPDX); brak historii SBOM per build | 44% | nie |
| E08 Wyjątki i obowiązki | rejestr wyjątków i kalendarz obowiązków | SEC, PM | tabela wyjątków (właściciel, zatwierdza, wygasa, środki, stan), oś 90 dni, lista obowiązków ze stanem eskalacji | widoczny etap eskalacji przy obowiązku | brak | 44% | nie |

### Grupa F i G - struktura, prywatność, profil (poza samymi Projektami, ale zasilają eskalacje i nieobecności)

| ID | Cel | Rola | Uwagi |
|---|---|---|---|
| F01 Struktura - prezentacja | drzewo organizacji | wszyscy, HR | płótno ze ścieżką do osoby, minimapa; dobre; 46% miejsca, płótno mogłoby zająć cały ekran |
| F02 Struktura - edycja | zmiany z datą | ADM | przeciąganie, inspektor, zmiany od daty; dobre |
| F03 Lista i import | import CSV/XLSX | ADM | tryb próbny z błędami; dobre |
| F04 Historia | stan na dzień | ADM, HR | suwak dat, diff; dobre |
| F05 Prywatność | żądania RODO | DPO | raport per aplikacja z decyzją per kategoria; 11 przełączników na stronie; 2,3 ekranu |
| F06 Widoczność | kto co widzi | ADM | inspektor uprawnień z regułą |
| F07 Do przekazania | przekazanie pracy osoby | PM, kierownik | 3 tryby (odejście, nieobecność, usunięcie z projektu), 2,4 ekranu, wejścia z C04, E08, F01, F02, G01 |
| G01 Mój profil | konta, nieobecności, zastępstwa, powiadomienia | wszyscy | konta GitLab/GitHub, zastępstwa ze zakresem; zakładki profilu są, a sekcje i tak stoją jedna pod drugą |

### Przewodniki

| ID | Cel | Uwagi |
|---|---|---|
| V01 Bezpieczeństwo (CRA, SSDLC) | scenariusze i macierz pokrycia | rzetelny: sam oznacza luki (dokumenty CRA, model zagrożeń, advisory CSAF, incydent, licencje, SAMM); warto utrzymać tę praktykę w nowym zestawie |
| V02 Struktura i prywatność | j.w. | dotyczy grupy F |

---

## 4. Pokrycie wymagań właściciela

Stan: ✓ jest i działa w mockupie, ◐ częściowo lub tylko wzmianka, ✗ brak.

| Wymaganie | Ekrany | Stan | Luki |
|---|---|---|---|
| Zadania, tablica, backlog | A02, A06, A03, A04, A05, B01, A07 | ✓ | lista mało gęsta; karta zadania jako długa strona; brak epików i hierarchii w backlogu; „Do weryfikacji” w dwóch miejscach |
| GitHub i GitLab: konta | G01, D02 | ✓ | |
| GitHub i GitLab: repozytoria, webhooki, tryby | D08 | ✓ | dostawy tylko dla GitLaba; terminologia MR dla GitHuba |
| GitHub i GitLab: commity, MR/PR, pipeline przy zadaniu | A03 (gałąź, MR, pipeline jako pasek), B02 (commity), B05 (git vs plan) | ◐ | brak listy MR/PR projektu, brak widoku pipeline, brak commitów na karcie zadania (tylko zapowiedź w D08), brak „Utwórz gałąź” na karcie |
| SBOM: generowanie, wersje | E07, E03 | ◐ | jest ponowne sprawdzenie i SBOM z buildu rc; brak historii SBOM per build i źródła generowania (krok CI) |
| SBOM: eksport CycloneDX / SPDX | E07 (`sbom.cdx.json`) | ◐ | tylko CycloneDX 1.5; SPDX brak |
| VEX | E04, E07 (`vex.cdx.json`), E03 | ✓ | |
| SSDLC: wymagania bezpieczeństwa | A03 (ASVS przy zadaniu), E06 (ASVS w pentest) | ◐ | brak wymagań bezpieczeństwa na poziomie produktu i wersji |
| SSDLC: threat modeling | A03 (link „Model zagrożeń STRIDE v2”) | ◐ | brak edytora i rejestru modeli |
| SSDLC: przegląd kodu | A03 (bramka MR: review Championa), D01 | ◐ | brak kolejki review i stanu review per MR |
| SSDLC: SAST / SCA / secret scanning / DAST | E04 (Semgrep, Trivy, OSV), E06 (DAST agenta), D06 | ◐ | sekrety brak; przebieg skanów w MR brak; DAST tylko wzmianka |
| SSDLC: pentest | E06 | ✓ | |
| SSDLC: bramki wydania | B05, E07 | ◐ | dwie wersje tych samych bramek w różnym stanie |
| SSDLC: odpowiedź na incydent | E05 | ◐ | tylko podatność aktywnie wykorzystywana; poważny incydent (24 h / 72 h / 1 miesiąc) brak |
| CRA: zgłoszenia 24 h / 72 h / 14 dni | E05 | ✓ | |
| CRA: okres wsparcia | E07 (2.3.6 do 31.12), E08, E03 | ◐ | brak deklarowanego okresu wsparcia produktu i komunikacji do klientów jako obiektu |
| CRA: dokumentacja techniczna (Zał. VII) | - | ✗ | V01 sam to oznacza jako brak |
| CRA: CVD i polityka zgłaszania | E08 (security.txt Expires), E05 (kontakt) | ◐ | brak polityki CVD, skrzynki zgłoszeń od badaczy jako kolejki |
| CRA: deklaracja zgodności UE | - | ✗ | |
| CRA: aktualizacje bezpieczeństwa | E07 (podpis paczki), B05 (wydanie), E05 (2.4.4) | ◐ | brak advisory (CSAF) i dystrybucji informacji do klientów po wydaniu |
| Roadmapa produktu | C02 (wg SPEC dla NextApp, faktycznie DCIM) | ✗ | brak osi wersji/tematów produktu, powiązania funkcji z klientami, Teraz/Następnie/Później dla produktu |
| Roadmapa projektu wdrożeniowego | C01, C02, C03, C05, E01, E02 | ✓ | |
| BPMN: procedura dla podatności z terminami | D01 (paleta: „Wywołanie procesu np. Proces PSIRT”), E05 (zegar poza BPMN) | ✗ | brak gotowego procesu i widoku instancji z terminem kroku |
| BPMN: procedura dla błędów z terminem kroku | D01 (workflow zadań z timerem SLA 24 h) | ◐ | jest definicja; brak widoku „gdzie jest sprawa, kto ma krok, do kiedy” |
| SLA per klient / umowa | D04 (polityki projektu), D09 (wprost „Bez polityk per klient”), A07 | ✗ | brak obiektu umowy, różnych czasów reakcji i naprawy per klient, godzin wsparcia per klient |
| Raport SLA dla klienta | B03 (raport wewnętrzny), D11 (eksport przy końcu) | ✗ | |
| Eskalacje SLA | A03 (ścieżka eskalacji), E08 (eskalacja obowiązków), D04 (przypomnienia 50%/80%) | ◐ | brak konfiguracji eskalacji per umowa i widoku „zagrożone SLA wszystkich klientów” |
| Tester: plan testów | E06 (tylko plan pentestu) | ✗ | stare ekrany t01-t14 z `projekty-20260723` nie są częścią zestawu |
| Tester: rundy | A03 (historia), A02 (runda na karcie), B03 (ping-pong) | ◐ | brak widoku rundy (przypadki x wynik) |
| Tester: środowiska | D06 | ✓ | |
| Tester: przypadki | - | ✗ | tylko przez martwe linki do starych Testów |
| Programista: moje zadania | A01 (wariant PM), A02 filtr „Moje” | ◐ | brak wariantu DEV (SPEC go zapowiadał) |
| Programista: gałąź, MR, review | A03, A01 (review czekające) | ◐ | brak kolejki review i własnych MR/PR |
| PM: portfel | P01 | ◐ | karty z metrykami testów zamiast stanu projektów |
| PM: ryzyka | B03 (sekcja w raporcie), C01 (baner), E08 | ◐ | brak rejestru ryzyk |
| PM: roadmapa | C01-C03 | ◐ | tylko wdrożenie, bez produktu |
| PM: zasoby | C03, C04, B01 | ✓ | |

---

## 5. Spójność i nawigacja

### 5.1 Poziomy nawigacji

Dla ekranu zadań (A02, A06):

1. menu boczne TentaFlow (240 px, zawsze rozwinięte),
2. okruszki,
3. nagłówek projektu z przełącznikiem podprojektów, chipami i 3 przyciskami (w tym „Ustawienia”, które otwierają osobną nawigację),
4. 10 zakładek projektu (5 martwych),
5. przełącznik 7 podwidoków Zadań + „Nowe zadanie”,
6. rząd filtrów 1 (zakres, projekt, typ, waga, wersja, Moje, sortowanie SLA),
7. rząd filtrów 2 (wiersze, więcej filtrów, szukaj).

E02 dodaje zakładki wewnętrzne (4) i chipy filtrów (5) = 8 warstw. B06 ma 3 przełączniki w jednym pasku. Ustawienia (D02-D12) zastępują zakładki projektu paskiem 10 pozycji. D01 przenosi do Flow Buildera (menu boczne zmienia aktywną pozycję).

Łącznie w projekcie: 10 zakładek + 38 podwidoków (Zadania 7, Roadmapa 4, Wydania 2, Testy 6, Bezpieczeństwo 6, Wiedza 3, Ustawienia 10).

### 5.2 Powtórzenia

- Nagłówek projektu na 40 ekranach (150-176 px).
- `.screen-header` z opisem ekranu na każdym ekranie (59-75 px) - to dokumentacja mockupu, nie UI, ale zjada miejsce w ocenie.
- Bramki wydania w B05 i E07.
- „Do weryfikacji” jako kolumna A02 i podwidok A05.
- Oś miesięcy i tygodni dwa razy w C03.
- Tryb integracji pokazany dwa razy na karcie D08.
- Zależności w C01 jako strzałki i jako lista tekstowa.
- D09, D10, D11 to ta sama strona (D10 i D11 tylko dodają okno).

### 5.3 Niespójności

| Co | Gdzie | Problem |
|---|---|---|
| Stan bramki bezpieczeństwa 2.5.0 | B05 vs E07 | zielona „0 Critical i High” vs „2 znaleziska High, 1 w triage”, bramka „czeka” |
| Liczba High | E03 (3 High, wersje 2/3/3), B03 (0 High), B05 (0) | trzy różne odpowiedzi |
| Pentester zewnętrzny | D02 vs E06 | Bartosz Krawiec (Cyber Audit, do 30.10) vs Kacper Bielecki (RedCell, do 24.10) |
| Termin SLA NA-231 | A01, A03, A06 (10:10) vs B03 (14:00) | |
| Roadmapa NextApp | zakładka Roadmapa w NextApp | prowadzi do C01 podprojektu Wdrożenie DCIM |
| C02 | SPEC vs ekran | SPEC: roadmapa NextApp; ekran: Wdrożenie DCIM |
| D07 | SPEC vs pliki | w SPEC profil Marka „D07”, w zestawie globalny G01; wariant A01 dla Marka nie powstał |
| E01 | SPEC vs plik | `e01-przygotuj-plan.html` w SPEC, `e01-wiedza-plan.html` w zestawie (w Wiedzy, a propozycja w Roadmapie) |
| „funkcja” | D02 vs D03 | rola osoby vs obszar projektu |
| MR / PR | D08, A03, G01 | GitHub ma PR |
| Tablica pod oknem A04 | A04 vs A02 | inne zadania i kolumny |
| Zalogowana osoba | większość ekranów Anna (PM), E05 Marek (PSO), G01 Marek | zmienia się bez zaznaczenia w UI (jest w opisie mockupu) |

### 5.4 Co z `projekty-20260723` ograniczało układ

- **Zasada „rozszerzaj, nie projektuj od nowa”** (SPEC §0) - wymusiła zachowanie `detail-header`, `.page-head`, kolejności i wyglądu zakładek, oryginalnej listy i kanbanu.
- **Szkielet `.screen` z `.screen-header` i `.screen-frame`**, `max-width: 1440px`, `.app { min-height: 820px }`, przewijana strona zamiast obszaru roboczego. Okna rysowane jako część strony (`.screen-frame:has(.window-backdrop) .app { min-height: 1180px }`).
- **Stałe menu boczne 240 px** z pełnymi etykietami (bez zwijania do ikon, jak w Notatkach).
- **Projekty jako aplikacja testów i dokumentacji** - stąd metryki kart w P01 i podwidoki Testów (Przypadki, Zestawy, Przebiegi, Harmonogramy, Raporty), których nowy zestaw nie przeprojektował; zakładka Testy prowadzi tylko do Środowisk.
- **Konwencje list z oryginału** (dwuwierszowe komórki, stopka pod tabelą, rząd KPI z pełnych kart) - czytelne, ale niskiej gęstości.
- **Zakaz zmian w `shared/`** - każdy ekran dopisywał własne style lokalnie, co sprzyjało różnicom (np. różne wysokości nagłówka: 148, 173, 176 px).

---

## 6. Rekomendacje dla nowego zestawu

### Co zachować (wzorce sprawdzone)

- „Na dziś” z A01 (maks. 5 pozycji, jedna akcja przy pozycji).
- Pierścień SLA, odróżnienie agenta, toast z „Cofnij”, akcje „⋯” ze wspólnego menu.
- Podgląd przeliczenia terminu SLA z D04.
- „Co naprawdę weszło” (git vs plan) z B05.
- Zegar CRA z E05 i szkic pól z kopiowaniem.
- Układ lista + panel szczegółów z E04.
- Płótno, paleta, inspektor, pasek stanu z D01.
- Plan vs prognoza i baner skutku z C01; okno przesunięcia C05.
- Cytaty ze źródłem z E02.
- Przewodnik z macierzą pokrycia (V01) jako stały element zestawu.

### Rekomendacje

1. **Szkielet pełnoekranowy jak Notatki.** Bez `.screen-header` w ramce, bez marginesów zewnętrznych, wysokość 100% okna, przewijają się tylko panele (lista, treść, panel boczny). Menu boczne TentaFlow zwijane do ikon. Opis mockupu w `index.html` albo w małym przycisku „i”, nie nad aplikacją. Cel: treść od Y≤90 px i co najmniej 80% powierzchni na pracę.

2. **Jeden pasek kontekstu zamiast nagłówka projektu (40-48 px).** Przełącznik produktu, klienta i podprojektu z wyszukiwarką, okruszki, paleta poleceń (Ctrl+K), Nowe zadanie, dzwonek. Chipy stanu (otwarte, po SLA, wersja, rola) przenieść do panelu „Info” po prawej albo do Przeglądu.

3. **Nawigacja na najwyżej dwóch poziomach.** Pionowa szyna obszarów projektu (ikony z etykietą po najechaniu): Praca, Plan, Kod, Jakość, Wydania, Bezpieczeństwo, Klienci i SLA, Wiedza, Ustawienia. W obszarze tylko jeden pasek widoków w górnym pasku. Filtry w jednym wierszu z zapisanymi widokami („Moje”, „Po SLA”, „Do review”), reszta w panelu filtrów. Ustawienia jako obszar szyny, nie jako przycisk zastępujący zakładki. Edytor procesu otwierany w obrębie projektu (pełny ekran z powrotem do miejsca, z którego wszedł użytkownik).

4. **Karta zadania jako panel, nie strona.** Lista albo tablica po lewej, panel zadania po prawej (zmienna szerokość, zapamiętana). W panelu przypięty nagłówek (klucz, tytuł, status z jedną akcją, pierścień SLA z terminem i umową) i karty: Opis, Aktywność (komentarze i historia z rundami), Kod (gałąź, commity, MR/PR, pipeline, „Utwórz gałąź”), Testy (przypadki rundy, werdykty, środowisko), Bezpieczeństwo (wpływ, model zagrożeń, ASVS, bramka review), Czas. Pełny ekran zadania jako opcja z jednego przycisku.

5. **„Moja praca” jako jeden ekran z układami ról.** Programista: moje zadania, gałąź i MR/PR każdego zadania, kolejka review, czerwone pipeline'y. Tester: bieżąca runda, przypadki do wykonania, środowisko z kontami, zadania czekające na werdykt. PM: decyzje, zagrożone SLA klientów, kamienie, ryzyka. Security: triage, terminy CRA, wyjątki. RM: bramki najbliższego wydania. Rola wybierana automatycznie z funkcji osoby, przełączalna.

6. **Nowy obszar „Klienci i SLA”.** Obiekt umowy: klient, produkt i wersja u klienta, okres, godziny wsparcia i kalendarz klienta, czasy reakcji / obejścia / naprawy per priorytet, kanały zgłoszeń, kontakty, ścieżka eskalacji, kary i wyjątki. Podprojekt utrzymania wskazuje umowę zamiast „katalogu NextApp”. Przekrojowy widok „SLA zagrożone” (wszyscy klienci, sortowane po czasie do terminu) i raport SLA dla klienta (miesięczny, z naruszeniami i przyczynami pauz, eksport PDF / link). Nowe zadanie (A04) wybiera klienta i z niego bierze politykę.

7. **Procedury BPMN w działaniu, nie tylko edytor.** Dwa gotowe procesy: „Obsługa podatności” (triage, ocena CVSS i VEX, decyzja, poprawka, wydanie, advisory; terminy z polityki podatności i z CRA, wywołanie PSIRT przy aktywnym wykorzystaniu) i „Obsługa błędu” (weryfikacja, analiza, realizacja, test, odbiór u klienta; terminy z umowy SLA). Widok instancji: oś kroków z właścicielem, terminem kroku, licznikiem i stanem eskalacji; widok zbiorczy „sprawy w procedurach” z kolumną „termin bieżącego kroku”. D01 zostaje jako edytor dla administratora.

8. **Bezpieczeństwo uporządkowane wokół SSDLC i CRA.** Pulpit z osią faz SSDLC per wersja (wymagania bezpieczeństwa, model zagrożeń, review, SAST/SCA/sekrety/DAST, pentest, bramka wydania, utrzymanie i incydenty) i stanem każdej fazy. Dodać: rejestr modeli zagrożeń, skany sekretów, przebiegi skanów w MR/PR, incydent w zegarze CRA (24 h / 72 h / 1 miesiąc), edytor advisory (CSAF + wersja czytelna). Nowy widok „Zgodność CRA”: dokumentacja techniczna (Zał. VII), ocena ryzyka produktu, deklaracja zgodności UE, polityka CVD i security.txt, okres wsparcia per produkt, stan każdego dokumentu i właściciel.

9. **Jedno źródło prawdy dla wydania.** Scalić B05 i bramki z E07 w jeden obiekt „Wydanie” z sekcjami: zawartość (git vs plan), testy (runda i werdykty), bezpieczeństwo (SBOM, znaleziska, VEX, wyjątki), changelog, checklista, zatwierdzenie RM. SBOM per build: źródło (krok CI), historia, diff, eksport CycloneDX i SPDX, VEX, podpis, paczka dowodowa. Bezpieczeństwo pokazuje tę samą bramkę, a nie własną kopię.

10. **Roadmapa produktu oddzielona od harmonogramu wdrożenia.** Przełącznik „Produkt | Wdrożenia”. Produkt: oś wersji i tematów (2.5, 2.6, 3.0), Teraz / Następnie / Później z epikami, postęp z zadań, kto z klientów czeka na funkcję (z umów i zgłoszeń), powiązanie z okresem wsparcia wersji. Wdrożenia: Gantt jak C01 z alokacjami (C03) i przesunięciem (C05). Zakładka nie przenosi do innego projektu.

11. **Obszar „Kod” w projekcie.** Lista MR/PR (GitLab i GitHub z własną terminologią), pipeline'y z wynikiem, gałęzie z zadaniem, commity bez zadania (jak „weszło bez planu”), stan webhooków. Konfiguracja integracji zostaje w Ustawieniach, konta w profilu.

12. **Obszar „Jakość” dla testera.** Plan testów wydania, rundy (macierz przypadek x środowisko x werdykt, z werdyktem człowieka i agenta), przypadki, środowiska (D06), kolejka „Do weryfikacji” (A05) jako jedyne miejsce triage, także dla zgłoszeń od klientów. Nie odsyłać do starych ekranów Testów.

13. **Usunąć lub scalić.** Kolumnę „Do weryfikacji” z tablicy (zostaje licznik i kolejka). Daily i Raport tygodniowy przenieść do obszaru „Raporty” (z raportem SLA klienta). Ewidencję czasu do panelu zadania i „Mojej pracy”. Tekstową listę zależności C01 zamienić na dymek. Siatkę subagentów E01 schować pod „Szczegóły”. Powitanie i stałe `.hint-card` usunąć (wskazówki tylko przy pierwszym użyciu). P01 zamienić na portfel: stan projektów, wydań, SLA, ryzyk, kamieni.

14. **Gęstość i progresywne ujawnianie.** Wiersze tabel 36-44 px, karty tablicy w dwóch trybach (zwarte: typ, klucz, tytuł, SLA, osoba; pełne po najechaniu lub w panelu), najwyżej 3-4 znaczniki na karcie. Liczby i szczegóły „dla programisty i testera” w panelu, nie na twarzy. Ważne liczby nadal duże, ale jako jeden pasek, nie rząd 4-5 kart po 140 px.

15. **Spójne dane, słownik i kontrola.** Jedna historia danych z jednym zestawem liczb (High, pentester, terminy) i automatyczna kontrola spójności w skrypcie weryfikacji, obok kontroli martwych linków. Słownik: „rola” dla osób, „obszar” dla włączanych części projektu, „MR” dla GitLaba i „PR” dla GitHuba (albo neutralne „zmiana”). Preferencje właściciela z poprzednich prac: minimum chromu, linki otwierane w nowej karcie, zapamiętany układ paneli, nieprzezroczyste rozmyte okna i menu.

### Proponowany szkielet pełnoekranowy

```
+--+-------------------------------------------------------------------------------+
|TF| NextApp v / Energetyka Centrum v | Praca > Tablica        [Ctrl+K] [+ Nowe] [o]|  <- pasek kontekstu 44 px
+--+--+----------------------------------------------------+-----------------------+
|  |Pr| Tablica  Lista  Backlog  Moja praca | Moje  Po SLA v| Filtry   [Szukaj]     |  <- widoki + zapisane filtry 40 px
|  |Pl+----------------------------------------------------+-----------------------+
|  |Ko|  kolumny tablicy / lista / Gantt / płótno            | Panel zadania / Info  |
|  |Ja|  (przewija się tylko ten obszar)                     | nagłówek: klucz, SLA, |
|  |Wy|                                                      | status, 1 akcja       |
|  |Be|                                                      | Opis|Aktywność|Kod|   |
|  |Kl|                                                      | Testy|Bezp.|Czas     |
|  |Wi|                                                      | (szerokość zapamięt.) |
|  |Us|                                                      |                       |
+--+--+----------------------------------------------------+-----------------------+
 menu    szyna obszarów projektu (ikony)
 TF zwinięte
```

---

## 7. Zrzuty, które najlepiej pokazują problemy

Katalog: `/private/tmp/claude-501/-Users-critix-repos-rust/60708f1e-9d49-4157-8dd8-d0bfddc869dc/scratchpad/old-shots/`

| Zrzut | Co pokazuje |
|---|---|
| `a02-tablica.png` | tablica od Y≈550, 4,3 z 6 kolumn, 3 rzędy przełączników i filtrów |
| `a03-zadanie-full.png` | karta zadania na 3,3 ekranu, 9 kart w prawej kolumnie, historia na dole |
| `a06-lista.png` | 4,5 wiersza tabeli na ekranie |
| `c01-roadmapa.png` | Gantt dopiero od Y≈640, nagłówek podprojektu 176 px |
| `d04-sla-kalendarz.png` | pasek 10 pozycji Ustawień zamiast zakładek, polityki tylko per projekt |
| `e05-psirt-full.png` | dobry zegar CRA, ale 2,3 ekranu i lista spraw z detalem na jednej stronie |
| `e04-znaleziska.png` | dobry wzorzec lista + panel, ale tabela zawija się przy wąskim obszarze |
| `p01-lista.png` | portfel z metrykami testów zamiast stanu projektów |
| `d01-edytor-workflow.png` | najlepszy obecny układ roboczy |
| `../notatki-shots/n01-obszar-roboczy.png` | wzorzec pełnoekranowy do porównania |

Pliki pomocnicze audytu: `scratchpad/texts.txt` (treść ekranów), `scratchpad/old-shots/metrics.json` (metryki układu), `scratchpad/shots.cjs` i `scratchpad/texts.cjs` (skrypty).
