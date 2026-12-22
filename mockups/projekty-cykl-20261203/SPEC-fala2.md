# Fala 2 - kompletność operacji i brakujące moduły (2026-12-03)

Uzupełnienie `SPEC.md`. Wiążą wszystkie zasady SPEC 1-8. Powód: właściciel wskazał, że w zestawie
brakuje podstaw: listy i usuwania projektów, usuwania plików, przeglądu projektu i ekranów modułów,
które dziś pokazują tylko komunikat „nie ma ekranu”.

## 9. Macierz kompletności (lista kontrolna)

Każdy obiekt ma pełny cykl życia. Komórka mówi, gdzie operacja jest pokazana (ekran i scena albo
okno). Puste miejsce oznacza błąd zestawu.

| Obiekt | Lista | Dodaj | Szczegóły | Edytuj | Usuń / archiwizuj | Przywróć | Uwagi |
|---|---|---|---|---|---|---|---|
| Projekt | P02 (grupowanie: szablon, klient, dział) | P35 kreator (`dokumenty`, `realizacja`, `rnd`, `brak-rol`, `podsumowanie`) | P02 (panel projektu) | P04 Podstawowe | P02 `archiwizuj`, P28 `usun-projekt`, P28 `blokada` | P02 `archiwum` | trwałe usunięcie: blokada prawna tylko przy otwartej sprawie PSIRT (CRA art. 14); dowody wydań to polityka organizacji i zobowiązania umowne; wymaga wpisania nazwy; 30 dni w koszu organizacji |
| Podprojekt | P02 (drzewo), przełącznik projektu | P35 `realizacja` (`?rodzic=`), P30 `przekaz` (w tym samym projekcie) | P02 | P04 | jak projekt | jak projekt | przeniesienie pod innego rodzica w P04 Podstawowe |
| Członek projektu | P04 `dostep` (warstwa 2: funkcje) | P04 `zapros` | karta osoby (`data-peek`), „Dlaczego widzi?” | P04 `dostep` (funkcje) | P04 `dostep` (usuń, przekazanie zadań) | - | agenci osobno w P25 |
| Udostępnienie (dział, grupa, osoba) | P04 `dostep` (warstwa 1) | P04 „Udostępnij” | „Dlaczego widzi?” | P04 menu wiersza (poziom, z jednostkami podrzędnymi) | P04 „Usuń udostępnienie”, w podprojekcie „Wyłącz tutaj” | Cofnij, „Przywróć” w podprojekcie | dział daje dostęp także nowym osobom |
| Moduł projektu | P04 `moduly` | P04 (włącz) | P04 panel | - | P04 `wylacz` | P04 (włącz ponownie, dane wracają) | |
| Element danych | P03 | P03 `dodawanie` | P03 `podglad` | P03 `edytuj` (nazwa, etykiety, poufne, nowa wersja pliku) | P03 `usun` (okno skutków) | P28 `kosz` | usunięcie zabiera fragmenty, wektory i graf; cytowania w starych odpowiedziach zostają z dopiskiem „źródło usunięte” |
| Zadanie | P05 `lista` | P05 `nowe` | P06 | P06 (pola w miejscu) | P05 `usun` (archiwizuj; usuń tylko bez historii git i bez powiązań klienta) | P28 `kosz` | przeniesienie do innego projektu: P05 `przenies` (klucz dostaje alias) |
| Zgłoszenie klienta | P15 | P15 `nowe` (kanał e-mail / telefon / monitoring; umowa i projekt utrzymania do wyboru, „+ Nowe” podaje projekt panelu: `?projekt=wm` → WM-44, `?projekt=sw` → SW-19) | P15 `zgloszenie` | P15 `zgloszenie` (menu: Edytuj, Zmień priorytet) | P15 `zamknij` (powód, odbiór; `&klucz=` z menu innych ekranów) | P15 (otwórz ponownie) | brak usuwania i archiwizacji - zgłoszenie jest dowodem SLA; zamknięte zostaje w widoku Zamknięte |
| Firma (klient) | P34 (Wszystkie, Firmy, listy) | P34 „Nowa firma” (NIP z rejestru), P02 `nowy` (Dodaj do Kontaktów) | P34 `domyslna` | P34 menu firmy „Edytuj firmę…” | P34 „Archiwizuj firmę…” (blokada przy aktywnej umowie) | P34 widok „Zarchiwizowane”, menu „Przywróć firmę” | klient = firma z umową; lista umów i SLA w P14 |
| Umowa | P14 `domyslna` | P14 `nowa` | P14 `domyslna` | P14 `aneks` (nowa wersja z datą) | P14 `zakoncz` (koniec umowy: co ze zgłoszeniami, instalacjami, dostępem) | - | brak usuwania - umowa jest podstawą SLA, faktur i dowodów |
| Linia wsparcia | P08 | P08 `nowa-linia` | P08 | P08 | P08 `koniec-wsparcia` (data, komunikat dla klientów, bezpłatne przejście) | - | |
| Wydanie | P08 | P08 `nowe-wydanie` | P08 | P08 | P08 (anuluj wydanie przed publikacją) | - | |
| Repozytorium | P22 | P22 `podepnij` | P22 | P22 | P22 `odepnij` | P22 | |
| Dokument | P21 | P21 `nowy` | P21 `edytor` | P21 `edytor` | P21 (usuń z kosza) | P28 `kosz` | |
| Plan testu agentowego | P23 | P23 `nowy-plan` | P23 | P23 | P23 (archiwizuj) | P23 stopka „Zarchiwizowane: n” → „Przywróć plan” | testy swobodne prowadzone przez agenta w GUI; plany per projekt (NextApp, TentaFlow, Wdrożenie DCIM) |
| Przebieg testu agentowego | P23 | P23 (uruchom) | P23 `przebieg`, `wyniki` | - | P23 (zatrzymaj) | - | znaleziska idą do „Do weryfikacji” (P09) |
| Środowisko testowe | P09 (karta Środowisko), P23 (wybór) | P08 przy kandydacie: „Utwórz środowisko” (nazwa, węzeł, TTL, konta ról) | P09 | P09 menu środowiska „Edytuj środowisko…” (adres, TTL, konta per rola) | P09 „Zwolnij środowisko…” (okno skutków); wygasa z TTL, „Przedłuż o 7 dni” | - (Cofnij w toaście) | konta testowe per rola; TTL widoczny na karcie |
| Znalezisko | P10 | P10 `reczne` (pentest, zgłoszenie; też „Uruchom skan” i „+ Nowe”) | P10 | P10 menu „Edytuj…” (tytuł, ważność, CVSS, komponent, linie) | P10 menu „Zamknij…” (naprawione / VEX / wyjątek, uzasadnienie; licznik „Otwarte” się zmienia) | P10 „Otwórz ponownie…” (np. F-1028) | brak usuwania, przenoszenia i archiwizacji - dowód |
| Sprawa PSIRT | P12 `lista` | P12 `nowa` | P12 | P12 | P12 `zamknij` (przegląd po fakcie; `&klucz=` z menu innych ekranów) | P12 (otwórz ponownie) | brak usuwania, przenoszenia i archiwizacji - dowód (CRA art. 14) |
| Procedura | P13 | P13 `?rola=wlasciciel`, menu „⋯” procedury: „Utwórz kopię dla projektu…” | P13 | Flow Builder (poza zestawem) | P13 `?rola=wlasciciel`, menu „⋯”: „Wycofaj wersję v…” (jedyna opublikowana wersja z instancjami w toku: zablokowane z powodem; zastąpiona wersja: okno skutków z wpisaniem nazwy) | Cofnij w toaście | obowiązkowe zmienia tylko właściciel procesów; obowiązkowa nie ma kopii projektu |
| Agent projektu | P25 | P25 `dodaj` | P25 | P25 | P25 (wyłącz / usuń z projektu) | P25 | |
| Powiązanie ML Studio | P26 | P26 `podepnij` | P26 | - | P26 `odepnij` | - | |
| Wpis czasu pracy | P24 | P24 | P24 | P24 | P24 | - | |
| Powiadomienie | P27 | - | P27 | P27 (przeczytane) | P27 (archiwizuj) | P27 | skrzynka platformy (wszystkie aplikacje); ustawienia kanałów e-mail |
| Usługa bezpieczeństwa | P20 | P20 `kreator` | P20 | P20 `aktualizuj` | P20 `odinstaluj` | - | odinstalowanie blokowane, gdy projekt z modułem Bezpieczeństwo nie ma innego węzła z usługą |
| Osoba | P34 Osoby | P34 „Dodaj osobę…” | P34 `osoba` | P34 menu osoby „Edytuj osobę…” (role umowne w P14) | P34 „Pseudonimizuj (RODO)…” (blokada roli umownej) | - (nieodwracalne) | |
| Szansa | P30 `domyslna`, `lista` | Sprzedaż (aplikacja poza zestawem) | P30 `szansa` | Sprzedaż | Sprzedaż („Oznacz jako przegraną”) | - | dane Sprzedaży; P30 to widok modułu projektu, P30 `przekaz` |
| Oferta | P31 | Sprzedaż („Nowa wersja”) | P31 `domyslna`, `porownanie`, `pdf` | Sprzedaż | - (wersje zostają) | - | P31 `akceptacja` (procedura Akceptacja budżetu, P13), `wysylka` |
| Aktywność | P32 | P32 `wpis` (szybki wpis) | P32 | P32 (Przełóż, Wykonana) | P32 menu „Usuń” (okno skutków; e-mail przyjęcia zgłoszenia zablokowany) | Cofnij w toaście (aktywność nie trafia do kosza; wpis w dzienniku audytu) | |
| Koszt i faktura | P33 `koszty`, `faktury` | Rozliczenia (poza zestawem) | P33 | Rozliczenia („Rozksięguj inaczej”) | - | - | dane Rozliczeń; P33 `bez-rozliczen` |

Okno usuwania jest jedno dla całego zestawu (wzór `mockups/projekty-20260723/g01-okno-usun.html`):
- co zniknie, z liczbami (np. „612 fragmentów, 1 840 faktów w grafie, cytowany w 14 odpowiedziach”);
- co zostaje;
- czy da się cofnąć i do kiedy (kosz, liczba dni z ustawień retencji);
- blokady z powodem: prawna (otwarta sprawa PSIRT, CRA art. 14) albo polityka organizacji i zobowiązania umowne (dowody wydań; Załącznik I i art. 13 dotyczą wydań wprowadzonych od 11.12.2027, art. 69 ust. 2-3).

Nieodwracalne usunięcie wymaga wpisania nazwy. Odwracalne działa bez okna, przez toast z „Cofnij”.

## 10. Nowe ekrany fali 2

Wzory treści dla funkcji, które już istnieją, są w starym zestawie `mockups/projekty-20260723/`:
- Testy: `t01`-`t14`;
- Dokumentacja: `d01`, `d02`;
- ML Studio: `x02`;
- powiadomienia: `g02`;
- przegląd: `p03`.

Treść bierzesz stamtąd, układ z nowej powłoki.

| ID | Plik | Treść |
|---|---|---|
| P21 | `p21-dokumentacja.html` | **Dokumentacja** (moduł). Lista dokumentów projektu: typ, stan (szkic, do zatwierdzenia, zatwierdzony), wersja, autor lub agent, źródła. Edytor dokumentu ze źródłami: przypis otwiera element danych w panelu kontekstu. Wersje i zatwierdzanie. Sceny: `domyslna`, `edytor`, `nowy` (z szablonu lub z danych, generowanie przez agenta z postępem), `usun`. |
| P22 | `p22-repozytoria.html` | **Repozytoria** (moduł projektu). Lista podpiętych repozytoriów (dostawca, gałąź domyślna, ostatni commit, otwarte PR/MR, stan CI, ostatni skan). Panel repozytorium z zakładkami Żądania scalenia (PR/MR z checkami, review, powiązanym zadaniem), Gałęzie, Przebiegi CI, Skany. Sceny: `domyslna`, `podepnij` (okno: dostawca, repozytorium z listy integracji, mapowanie gałęzi na linie wsparcia), `odepnij`. |
| P23 | `p23-testy.html` | **Testy agentowe** (zmiana właściciela: zamiast starego menedżera przypadków). Sceny `domyslna`, `nowy-plan`, `przebieg`, `wyniki`. Poprzedni opis (nieaktualny): **Testy** (pełny moduł). `segmented` Przypadki / Zestawy / Przebiegi / Harmonogramy / Środowiska / Raporty. Runda wydania zostaje w P09 (link). Sceny dla każdego widoku oraz `nowy-przypadek` (edytor manualny z krokami i wersjonowaniem) i `generuj` (agent generuje przypadki z danych, postęp, akceptacja). |
| P24 | `p24-czas.html` | **Czas pracy**. Tydzień osoby (dni × zadania, licznik), zatwierdzanie tygodnia, szacunek kontra wykonanie (bez rankingu osób). Projekt klienta pokazuje czas na zgłoszenia według umowy (rozliczenie). Sceny: `domyslna`, `zatwierdzanie` (PM), `rozliczenie` (projekt Energetyka - utrzymanie). |
| P25 | `p25-agenci.html` | **Agenci projektu**. Agenci jako członkowie z funkcją, model i miejsce wykonania (lokalny albo zewnętrzny; zewnętrzny zablokowany dla procedur poufnych), uprawnienia, limity, ostatnie działania z wynikami i decyzjami ludzi, włącz/wyłącz. Sceny: `domyslna`, `dodaj`, `historia`. |
| P26 | `p26-ml.html` | **ML Studio** (moduł, w projekcie „Detekcja anomalii zasilania”). Powiązane projekty ML, modele z metrykami, dane treningowe z modułu Dane, mapowanie uprawnień projekt → ML. Sceny: `domyslna`, `podepnij`, `odepnij`. |
| P27 | `p27-skrzynka.html` | **Skrzynka powiadomień PLATFORMY** (decyzja właściciela: wspólna dla wszystkich aplikacji, nie tylko Projektów). Ekran platformy jak P20, z aktywną pozycją „Skrzynka” w sidebarze TentaFlow. Filtry: Wszystkie, Wymaga działania, Wzmianki, Terminy (SLA, CRA) oraz według aplikacji (Projekty, Kontakty, Sprzedaż, Notatki, Serwisy, System). Każde powiadomienie ma znacznik aplikacji i obiektu, a przejście otwiera obiekt w jego aplikacji. Ustawienia kanałów według aplikacji i rodzaju (w aplikacji, e-mail); eskalacje SLA i CRA idą zawsze e-mailem. |
| P28 | `p28-kosz.html` | **Kosz i usuwanie**. Kosz projektu: usunięte elementy danych, zadania i dokumenty, kto i kiedy usunął, ile dni zostało; przywróć albo usuń trwale. Sceny: `kosz`, `usun-element` (okno skutków dla pliku: fragmenty, graf, cytowania, zadania z odnośnikiem), `usun-projekt` (trwałe usunięcie projektu Przetargi 2026: wpisanie nazwy, 30 dni w koszu organizacji, eksport przed usunięciem), `blokada` (próba usunięcia NextApp: zablokowane, bo dowody CRA są przechowywane 10 lat i jest otwarta sprawa PSIRT; propozycja archiwizacji). |
| ~~P29~~ | ~~`p29-przeglad.html`~~ | **Usunięty decyzją właściciela 2026-12-03** (przegląd projektu nie jest potrzebny). Dawny opis: | **Przegląd projektu**, czyli strona startowa każdego projektu (klik w nazwę projektu w przełączniku albo w P02). Treść zależy od typu i włączonych modułów. Sceny według projektu: `nextapp` (produkt: wydania i linie, zadania według kroków, bezpieczeństwo, zgodność, ostatnia aktywność), `energetyka` (utrzymanie: umowa i plan SLA, zgłoszenia z zegarami, instalacje i wersje, raport SLA miesiąca, kontakty, czas pracy), `wdrozenie` (harmonogram w skrócie, kamienie, ryzyka, zależność od wydania), `przetargi` (baza wiedzy: dane, ostatnie pytania w Chacie, dokumenty), `ml` (projekt ML). Przy włączaniu modułów kafle przeglądu dochodzą same. |

## 11. Nowe sceny w istniejących ekranach

| Ekran | Sceny |
|---|---|
| P02 | `archiwum` (projekty zarchiwizowane, przywróć), `archiwizuj` (okno skutków), `usun` → P28 |
| P03 | `edytuj` (zmiana nazwy, etykiety, poufne, „Wgraj nową wersję pliku” z historią), `usun` (okno skutków, potem toast z „Cofnij” i informacją o koszu) |
| P04 | `czlonkowie` (lista z funkcjami), `zapros` (zaproszenie osoby z organizacji albo agenta, wybór funkcji, poziom dostępu, poufne) |
| P05 | `nowe` (pełne okno nowego zadania: typ → procedura, pola, wersje, powiązania), `usun` (archiwizuj; usunięcie zablokowane przy historii git lub powiązanym zgłoszeniu klienta), `przenies` (do innego projektu, alias klucza) |
| P08 | `nowe-wydanie`, `nowa-linia`, `koniec-wsparcia` |
| P12 | `lista` (wszystkie sprawy PSIRT organizacji), `nowa` |
| P14 | `nowy-klient`, `edytuj`, `aneks`, `zakoncz` |
| P15 | `nowe` (rejestracja zgłoszenia przez koordynatora z e-maila: szkic z treści wiadomości, kwalifikacja P1-P4 z macierzy), `zamknij` |
| P20 | `aktualizuj` (nowa wersja narzędzia, suma, zgodność wyników), `odinstaluj` (blokada, gdy usługa jest jedyna dla modułu Bezpieczeństwo) |

Projekty klientów: przełączenie projektu na „Energetyka - utrzymanie NextApp” albo „Wodociągi” musi
w każdym module pokazać dane TEGO projektu: zgłoszenia jako zadania, umowę, instalacje, dane
i czas. Nie mogą to być dane NextApp z innym nagłówkiem.

## 12. Funkcje obecnych Projektów, które muszą zostać (decyzja właściciela 2026-12-03)

Właściciel: „stare rzeczy mają być, tylko z nowym interfejsem, z zachowaniem funkcjonalności”.
Pełny spis z kodu: `docs/robocze/projekty-analiza/funkcje-obecnych-projektow.md`. Mapowanie na nowy
zestaw (puste miejsce lub „brak” oznacza błąd zestawu):

| Funkcja dziś | Nowy zestaw | Stan |
|---|---|---|
| Chat: strumieniowanie, kursor, trzy kropki przed pierwszym tokenem | P18 | sprawdzić |
| Chat: linia statusu etapu RAG (nazwa bloku przepływu, „narzędzie X”), widoczna także po ostatnim tokenie, gdy trwa sprawdzanie przypisów | P18 | **dodać** |
| Chat: wydajność per rozmowa - bieżące tok/s, średnia z n, sparkline, TTFT, podpowiedź z wyjaśnieniem | P18 | **dodać** |
| Chat: przypisy grupowane po pliku („plik · [1] [3]”), okno fragmentów, pseudo-źródło „streszczenie źródła”, podmiana tekstu na wersję z poprawionymi przypisami | P18 (przypis → panel elementu danych) | uzupełnić |
| Chat: lista rozmów (prywatne), nowa, zmiana nazwy, usunięcie, 50 ostatnich wiadomości, Stop zamiast Wyślij, kopiuj, Enter / Shift+Enter, licznik znaków od 50%, ostrzeżenie od 90% (limit 24 000) | P18 | **dodać** |
| Dane: postęp przetwarzania z logiem faz, Anuluj, wznowienie śledzenia po powrocie | P03 `dodawanie` + panel elementu (zakładka Historia: log) | uzupełnić |
| Dane: ponowne przetworzenie, odświeżenie repozytorium git (przyrostowe), token git ustaw/wyczyść bez odczytu | P03 menu wiersza, P22 | uzupełnić |
| Dane: endpointy OpenAPI (tabela, eksport CSV) | P03 panel elementu „openapi.yaml” | **dodać** |
| Dane: Przeszukaj (filtr elementów, wynik, fragment, przejście) | P03 widok `szukaj` albo paleta „Szukaj w danych” | **dodać** |
| Dane: Graf projektu - stan TentaGrafu (dokumenty, pasaże, encje, fakty, synonimy), akcje „zbuduj brakujące / ponów nieudane / przelicz embeddingi” z szacunkiem kosztu, tabela relacji i encji | P03 widok `graf` | **dodać** |
| Dane: pliki repozytorium (drzewo, podgląd w edytorze kodu, kopiuj ścieżkę, usuń z indeksu) | P03 `repo` | sprawdzić |
| Zadania: okno zadania - opis markdown z podglądem, rodzic/epik, relacje, komentarze z @wzmiankami (edycja, usuwanie), czas w statusach, przekazanie z przypiętą notatką, przeniesienie, archiwizacja, link | P05, P06 | uzupełnić |
| Zadania: media - wznawialny upload, wklejanie ze schowka, galeria, podgląd wideo | P06 | **dodać** |
| Zadania: świeżość indeksu zadań, typy zadań, zajętość miejsca załączników | P05 pasek, P04 | uzupełnić |
| ML Studio: karta połączenia (trening, metryki, zbiory, modele, synchronizacja), otwórz, utwórz, podepnij, „synchronizuj teraz”, odłącz z odebraniem dostępu, mapowanie poziomu na viewer / editor | P26 | w budowie |
| Członkowie: grupy (stali, dziedziczeni, czasowi, wygasli), uprawnienia efektywne, funkcje, administrator, data wygaśnięcia, zaproszenia, przekazanie własności, przekazanie pracy przy usunięciu, katalog funkcji z macierzą | P04 `czlonkowie`, `zapros` | **dodać** |
| Ustawienia: nazwa, prefiks klucza (blokowany po użyciu), opis, typy zadań, tagi (zmiana nazwy, usuwanie, liczba użyć), dziedziczenie z podglądem różnic | P04 Podstawowe | uzupełnić |
| Ustawienia RAG: przepływ ingestu, przepływ wyszukiwania, model projektu (aliasy), poziom rozumowania streszczeń, „Ekstrakcja grafu” i „TentaGraf w wyszukiwaniu” z ostrzeżeniem o koszcie | P04 sekcja **Dane i wyszukiwanie** | **dodać** |
| Ustawienia: agenci - 7 funkcji agentów z modelem | P25 | w budowie |
| Lista projektów: filtry aktywne / zarchiwizowane / zakończone / wszystkie, filtr funkcji, drzewo podprojektów, liczniki zadań, menu: podprojekt, przenieś, zakończ / wznów z listą blokujących zadań, import | P02 | uzupełnić |
| Kreator: nazwa, prefiks, szablon; moduły; zespół z funkcjami i datą wygaśnięcia | P02 `nowy` | sprawdzić krok „zespół” |
| Eksport: zakres (węzeł albo z podprojektami), przebiegi, wektory, nazwiska, postęp z logiem, pobranie; import z podglądem drzewa i decyzją o wektorach | P04 Eksport | uzupełnić |
| Powiadomienia z deep linkami do przebiegu, zdarzenia, komentarza | P27 (platforma) | w budowie |
| Deep linki (projekt, moduł, zadanie, zdarzenie, komentarz) | wszystkie ekrany przez adres | sprawdzić |

Testy: stary menedżer przypadków (przypadki, zestawy, edytory, generowania, harmonogramy, raporty)
nie przechodzi do nowego zestawu. Decyzja właściciela: testy będą wynikać z procedur i flow. Zostają
runda wydania (P09) i testy agentowe w GUI (P23). Kod modułu testów zostaje do decyzji przy wdrożeniu.


## 13. Ekrany fali 3: Klient i sprzedaż, Kontakty (decyzje właściciela 2026-12-03)

Podstawa: założenia §2 (grupa modułów „Klient i sprzedaż”, projekt klienta z podprojektami), §7.1,
§22 oraz `docs/robocze/projekty-analiza/crm-kontakty-projekty-integracja.md` (§3, §5.4, §6.2).
Moduły Szanse i Oferty pokazują dane aplikacji Sprzedaż; Projekty ich nie kopiują.

| ID | Plik | Treść |
|---|---|---|
| P14 | `p14-umowy.html` (zastępuje `p14-klienci.html`) | **Umowy i SLA** (Organizacja): lista UMÓW, nie klientów. Firma jest odnośnikiem do Kontaktów, a najechanie pokazuje kartę firmy. Umowa ma części: handlową (tylko odczyt, „Edytuj w Sprzedaży”), serwisową (plan SLA, kalendarz wsparcia, kontakty umowy wybierane z osób firmy, eskalacje, zobowiązania) i wdrożeniową. Do tego aneksy jako wersje oraz projekty i instalacje. Sceny: `domyslna`, `nowa` (wybór firmy z Kontaktów, typ umowy, szablon planu SLA), `aneks`, `zakoncz`. |
| P30 | `p30-szanse.html` | **Szanse** (moduł projektu): szanse aplikacji Sprzedaż (od 2026-12-11 bez projektu handlowego). Szanse jako lista albo tablica etapów (lead, kwalifikacja, oferta, commit, wygrana, przegrana), wartość ważona, panel szansy (firma, osoby klienta z rolami decydent/influencer, zespół szansy z rolami z katalogu, następny krok jako zaplanowana aktywność), „Otwórz w Sprzedaży”. Scena `przekaz`: stan po akceptacji budżetu i wygranej, przycisk „Utwórz projekt” otwiera kreator P35 wypełniony z szansy. Scena `energetyka`: szansa odnowienia Energetyka Centrum. |
| P31 | `p31-oferty.html` | **Oferty** (moduł): wersje v1 i v2 z porównaniem, kalkulacja (pozycje, koszty i przychody planowane, marża; marża widoczna tylko funkcjom z dostępem do finansów), PDF z szablonu, wysyłka e-mailem jako aktywność, akceptacja budżetu jako pasek procedury BPMN „Akceptacja budżetu” (zatwierdzająca MK z łańcucha struktury, w aplikacji). |
| P32 | `p32-aktywnosci.html` | **Aktywności** (moduł): oś projektu klienta Energetyka Centrum z podprojektami: e-maile (także zgłoszenia przyjęte e-mailem), spotkania, telefony, notatki z rozmów, zaplanowane kroki (stan: zaplanowana, wykonana, pominięta), filtr po osobie klienta i podprojekcie. Dodanie aktywności (szybki wpis). |
| P33 | `p33-finanse.html` | **Finanse** (moduł): podprojekt Wdrożenie DCIM: budżet bazowy z oferty, koszty i faktury z Rozliczeń, czas pracy wyceniony stawką, marża plan kontra wykonanie, harmonogram faktur z umowy. Scena `bez-rozliczen`: moduł przygaszony z podpowiedzią „Wymaga aplikacji Rozliczenia”. |
| P34 | `p34-firma.html` | **Kontakty → karta firmy** Energetyka Centrum (ekran aplikacji Kontakty w tej samej powłoce; sidebar: aktywne „Kontakty”; panel aplikacji: Wszystkie, Firmy, Osoby, Listy). Nagłówek firmy (NIP, kraj, strefa, grupa kapitałowa), sekcje od właścicieli: Osoby i role (w tym role umowne), Szanse, Umowy, Projekty (projekt klienta z podprojektami), Zgłoszenia SLA (wynik SLA miesiąca), Instalacje (wersje, koniec wsparcia linii), Faktury, Aktywności, Dokumenty. Każda sekcja prowadzi do aplikacji-właściciela w nowej karcie. Scena `bez-uprawnien`: użytkownik bez dostępu do Sprzedaży i Rozliczeń nie widzi tych sekcji wcale. |

Zmiany w istniejących ekranach wynikające z fali 3:
- **Przełącznik projektu i P02:**
  - drzewo projektu klienta z podprojektami;
  - „Projekt klienta” powstaje sam w kreatorze jako rodzic realizacji i utrzymania klienta (nie jest kartą szablonu);
  - klient wybierany z firm Kontaktów (szukaj, ostatnie, „Nowa firma” z NIP);
  - scena `z-szansy`: projekt tworzony z wygranej szansy.
- **W panelu projektu klienta** firma jest odnośnikiem: najechanie pokazuje kartę firmy, klik otwiera ją w panelu kontekstu.
- **P04 Moduły:**
  - grupa „Klient i sprzedaż”, a w niej Szanse i Finanse z zależnością od aplikacji;
  - „Kalendarz” zmienia nazwę na „Kalendarz pracy”;
  - funkcje to role z katalogu ról.
- **P15 `nowe`:** zgłaszający wybierany z osób firmy z umowy; e-mail zgłoszenia zapisany jako aktywność.
- **Sidebar TentaFlow:** Projekty, Sprzedaż, Kontakty, Notatki, Kalendarz, Rozliczenia, Chat, Skrzynka, Zarządzanie.
- **Ekrany Organizacji:** „Klienci i umowy” zmienia nazwę na „Umowy i SLA”.


## 14. Fala 4: kreator projektu i dostęp (decyzja właściciela 2026-12-05)

Podstawa: założenia §2.2 (szablony zamiast rodzajów, klient jako pole, podprojekty z procedur) i §16
(trzy warstwy uprawnień). Kolejność właściciela: najpierw zwykłe projekty (dokumenty i chat) oraz
realizacyjne (roadmapa, CRA). Handel i zgoda na budżet stopniowo.

| ID | Plik | Treść |
|---|---|---|
| P35 | `p35-nowy-projekt.html` | **Nowy projekt**: kreator na całej szerokości strefy pracy (nie małe okno), otwierany z „+ Nowe → Projekt”, z P02 i z „Dodaj podprojekt”. Kroki, każdy na jednym ekranie bez przewijania strony: 1) **Szablon**: 7 kart z modułami i wymaganymi rolami, w tym „Dokumenty i chat” na pierwszym miejscu (szablon „Projekt klienta” nie jest kartą: powstaje sam); 2) **Podstawowe**: nazwa, klucz (podpowiedź z nazwy, kontrola zajętości), opis, **klient opcjonalnie** (firma z Kontaktów, umowa tej firmy), rodzic, jeśli to podprojekt (dziedziczenie ludzi i modułów z podglądem); 3) **Ludzie**: wymagane role szablonu (PM, opiekun handlowy, handlowcy, osoby realizacji, koordynator), **działy** ze struktury (np. Dział Realizacji, „z jednostkami podrzędnymi”) z poziomem dostępu, osoby i grupy z poziomem (Odczyt, Współpraca, Zarządzanie), data wygaśnięcia; w szablonie Dokumenty i chat ten krok nazywa się **Udostępnienie** i nie ma ról; 4) **Moduły i uprawnienia**: moduły z szablonu do zmiany, podgląd macierzy funkcja × moduł z szablonu; 5) **Podsumowanie**: co powstanie, kto zobaczy projekt (liczba osób z rozwinięciem „dlaczego”), czego brakuje. Sceny: `dokumenty` (domyślna), `realizacja` (podprojekt projektu „Energetyka - DCIM”, ludzie dziedziczeni), `rnd`, `brak-rol` (kreator blokuje bez PM i działu, z podpowiedzią), `podsumowanie`. |
| P04 | scena `dostep` | **Dostęp i role** projektu w trzech warstwach: udostępnienie (osoby, grupy, działy z poziomem), funkcje (z katalogu ról), macierz funkcja × moduł z szablonu z możliwością zmiany. Do tego „Dlaczego widzi?”: wybór osoby pokazuje źródła dostępu (dział, funkcja, udostępnienie, dziedziczenie z rodzica). Podprojekt: zawężenie i poszerzenie względem rodzica. |

Zmiany w istniejących ekranach:
- P02 grupuje po szablonie, kliencie albo dziale (nie po „typie”).
- P02 `nowy`, `z-szansy` i „+ Nowe → Projekt” otwierają P35.
- P30 `przekaz`: „Utwórz projekt” otwiera kreator P35 z szansy; realizacja trafia pod projekt klienta.
- Przełącznik projektu pokazuje szablon jako etykietę.
- Szablon „Projekt klienta” (`klient`) grupuje podprojekty klienta; „projekt handlowy” nie istnieje.

Stan (2026-12-05): dane według kontraktu fali 4 (`D.templates`, `D.orgUnits`, `D.groups`, pola projektu `template`, `client`, `contract`, `access`, `functions`, `narrow`, `D.effectiveAccess`, `D.templateOf`, projekt `rd`); P02, P04 `dostep`, P30 `przekaz` i przełącznik projektu są przestawione. Sekcja §13 opisuje stan przed tą decyzją.

Stan (2026-12-07): wspólne funkcje danych dla P35 i P04: `D.accessOf(szkic)` (te same reguły co `D.effectiveAccess`, w tym zawężenie do poziomu: `narrow: [{ kind, ref, level: 'read' }]`; bez `level` źródło jest wyłączone), `D.addProject(p)` i `D.removeProject(id)` (projekt z kreatora trafia do indeksu, do dzieci rodzica i do ostatnich, więc widać go w drzewie, przełączniku, P02 i P04 na każdym ekranie; `?reset=1` go usuwa), `D.registryLookup(nip)` (rejestr firm po NIP: 10 cyfr albo `null`, `inKontakty` dla firmy już w Kontaktach) i grupa „Zarząd” w `D.groups`. Stary kreator w oknie P02 usunięty: każde wejście prowadzi do P35. P35 korzysta tylko ze wspólnych funkcji: podsumowanie „Kto zobaczy projekt” to `D.accessOf` na szkicu, utworzenie to `D.addProject` (projekt ma w P04 `dostep` dokładnie ten dostęp), firma po NIP pochodzi z `D.registryLookup` i trafia do Kontaktów przez `D.addCompany`. Zawężenie osoby w szkicu może dotyczyć tylko jej funkcji z rodzica (`only: 'function'`) albo tylko udostępnienia (`only: 'person'`). Właściciel projektu z kreatora zajmuje rolę PM bez osobnej funkcji.

## Fala 5: narzędzia PM-a (2026-12-11)

Przeniesione ze starego zestawu `projekty-praca-20260929` (daily, weekly, sprint, plan z wymagań, alokacje), dopasowane do szablonów i macierzy uprawnień.

| Ekran | Moduł | Co robi |
|---|---|---|
| P38 Rytm zespołu | `rytm` (wymaga `zadania`) | Daily (podsumowanie do akceptacji, karta osoby, blokady, tryb prowadzenia z licznikiem), raport tygodniowy (szkic, zatwierdzenie, wysyłka, archiwum), sprint (cel, spalanie, prędkość, zmiany zakresu, zamknięcie z przeniesieniem zadań, retro), rejestr ryzyk z macierzą 3×3. |
| P39 Wymagania | `wymagania` (wymaga `zadania`) | Ścieżka w trzech krokach: Dokumenty (PDF, Word, Excel, kilka naraz) -> Wymagania (cytat i adres; domyślnie tylko te do decyzji, pytania do klienta jako filtr) -> Szkic harmonogramu (edytowalny: przeciąganie i rozciąganie pasków, okno zadania, dodawanie i usuwanie zadań i strumieni, zależności przesuwają się same, terminy umowne jako linie) -> Zatwierdzenie. Dopiero zatwierdzenie tworzy zadania, Harmonogram (P07) i plan bazowy; szkic znika, a dalsze zmiany terminów robi się w P07. Po zatwierdzeniu ekran trzyma wymagania, pytania, ślad wymaganie -> zadanie i różnicę po zmianie dokumentu. |
| P40 Zasoby | brak (widok organizacji `org:zasoby` i `?projekt=` jako Obsada) | Udział osób w projektach w % na 8 tygodni, nieobecności, przeciążenia, nieobsadzone funkcje, wolne moce. |

Szablony: `realizacja` ma `rytm` i `wymagania`; `utrzymanie`, `produkt`, `rnd` mają `rytm`. Pozostałe mogą włączyć moduły w Ustawieniach projektu.

Uprawnienia (`FN_BASE`, odczyt przez `PJ.level(moduł)`): PM ma A w obu modułach. `rytm`: zapis (własna karta daily, blokady, ryzyka) dla Developer, Tester, Designer, DevOps, Security / PSO, Release Manager, Koordynator zgłoszeń; reszta odczyt. `wymagania`: zapis (przegląd wymagań, odpowiedzi na pytania) dla funkcji z zapisem w macierzy; analizę uruchamia i plan zatwierdza tylko A. P40: kierownik jednostki widzi swoją jednostkę i podległe, PM członków prowadzonych projektów, pozostali własny wiersz; udział w projekcie zmienia jego PM albo kierownik jednostki projektu.

Zasady AI w P39: model lokalny; dokument jest danymi, nie poleceniem; model nie przydziela osób (podaje funkcję) i nic nie zapisuje przed zatwierdzeniem; szacunki są przedziałami; każde zadanie ma ślad do wymagania.

Wejścia: Dane (akcja zbiorcza „Przygotuj plan projektu”), kreator P35 (po utworzeniu projektu z modułem), Harmonogram P07 (Wymagania, Obsada), Zadania P05 (Rytm sprintu), Moja praca P01 (Rejestr ryzyk, Zasoby), nawigacja Organizacja → Zasoby. Dane makiety: `shared/data-pm.js` (`D.pm`), ładowane na P38-P40.

## Karta zadania dla każdego zadania (2026-12-11)

- P06 otwiera dowolne zadanie: `p06-zadanie.html?zadanie=<klucz>` (bez parametru NA-231). Każde zadanie w panelu bocznym ma „Pełny ekran” do tej karty.
- Lewa kolumna: treść zgłoszenia klienta (kto, kanał, kiedy, załączniki klienta, obejście), opis, wymagania z dokumentów (zadania wdrożenia), testy, załączniki, aktywność.
- Testy: przypadki z krokami i oczekiwanym wynikiem; wynik przebiegu (zdany, niezdany, zablokowany) z uwagą i dowodami (nagranie ekranu robione w oknie, zrzut, plik lub film). Niezdany test może cofnąć zadanie do developera z powiadomieniem. Dowody trafiają też do załączników i aktywności.
- Zadania utworzone w sesji są zapisywane (`pj.data.tasks`), widać je na tablicy po przeładowaniu i mają własną kartę; `?reset=1` je usuwa.
- Scena `testy` na P06.

## Bez projektów handlowych (2026-12-11)

Decyzja właściciela: nie ma projektów handlowych (szablon „Handlowy”). Szanse, oferty i aktywności sprzedażowe żyją tylko w aplikacji Sprzedaż,
przy firmach. Projekt powstaje, gdy zaczyna się praca; wygrana szansa tworzy projekt realizacji przez P35 „Nowy projekt” (`?szansa=`).

- Szablon `handlowy` usunięty (dane, macierz, P02, P34, P35, style, scena P35 `handlowy`). Funkcja projektu „Opiekun handlowy” usunięta; rola organizacyjna „Handlowiec” zostaje (Sprzedaż, odczyt w projektach klienta).
- Nowy szablon `klient` („Projekt klienta”): wspólne dane, dokumenty i rozmowa o kliencie (moduły: Dane, Chat, Dokumentacja, Zadania); realizacja i utrzymanie jako podprojekty. Mają go `en`, `wo`, `sz` (dział Realizacja, Sprzedaż z odczytem). Nie jest kartą w kreatorze: realizacja albo utrzymanie klienta trafia pod jego projekt klienta, a pierwszy projekt klienta bez takiego rodzica tworzy go razem ze sobą (nazwa = skrót firmy).
- Projekt `sb` („Szpital - moduł BMS 2027”) usunięty; szansa `sz-bms` zostaje w Sprzedaży (P30, P31, P37) bez projektu. Szansa nie ma projektu do wygranej (pole `project`); aktywność sprzedażowa wskazuje szansę (`deal`), a plik PDF oferty jest polem oferty (`file`).
- P30: usunięte okno „Przekaż do realizacji”; „Utwórz projekt” otwiera P35 z szansy. P32 Aktywności: domyślny projekt `wd`; sceny `osoba` i `zgloszenia` na `ec`; scena `podprojekt` usunięta.
- Martwe odnośniki „Otwórz w Sprzedaży” z P08, P14, P33 i P34 prowadzą do P37, P30 lub P31, jeśli jest oczywisty cel.
