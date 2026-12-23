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
- P02 `nowy` i „+ Nowe → Projekt” otwierają P35, `z-szansy` otwiera S02.
- P30 `przekaz`: „Przekaż do projektu” otwiera S02; realizacja trafia pod projekt klienta.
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
przy firmach. Projekt powstaje, gdy zaczyna się praca; wygrana szansa tworzy projekt realizacji przez S02 Przekazanie. P35 zakłada projekty bez sprzedaży.

- Szablon `handlowy` usunięty (dane, macierz, P02, P34, P35, style, scena P35 `handlowy`). Funkcja projektu „Opiekun handlowy” usunięta; rola organizacyjna „Handlowiec” zostaje (Sprzedaż, odczyt w projektach klienta).
- Nowy szablon `klient` („Projekt klienta”): wspólne dane, dokumenty i rozmowa o kliencie (moduły: Dane, Chat, Dokumentacja, Zadania); realizacja i utrzymanie jako podprojekty. Mają go `en`, `wo`, `sz` (dział Realizacja, Sprzedaż z odczytem). Nie jest kartą w kreatorze: realizacja albo utrzymanie klienta trafia pod jego projekt klienta, a pierwszy projekt klienta bez takiego rodzica tworzy go razem ze sobą (nazwa = skrót firmy).
- Projekt `sb` („Szpital - moduł BMS 2027”) usunięty; szansa `sz-bms` zostaje w Sprzedaży (P30, P31, P37) bez projektu. Szansa nie ma projektu do wygranej (pole `project`); aktywność sprzedażowa wskazuje szansę (`deal`), a plik PDF oferty jest polem oferty (`file`).
- P30: usunięte okno „Przekaż do realizacji”; „Przekaż do projektu” otwiera S02. P32 Aktywności: domyślny projekt `wd`; sceny `osoba` i `zgloszenia` na `ec`; scena `podprojekt` usunięta.
- Martwe odnośniki „Otwórz w Sprzedaży” z P08, P14, P33 i P34 prowadzą do P37, P30 lub P31, jeśli jest oczywisty cel.

## O01 Struktura organizacyjna

Ekran platformy (`Zarządzanie → Struktura organizacyjna`), rozdział 1 zestawu. Koncepcja: `docs/KONCEPCJA_ORGANIZACJA_SPRZEDAZ_PROJEKTY.md`.

- Granica: struktura zawiera jednostki, stanowiska, osoby, przełożonych, zastępców, zastępstwa i nieobecności. Kto co zatwierdza, ustawia się w zadaniu procesu BPMN. `ORG.resolve(S, reguła, sprawa)` tylko czyta strukturę, żeby znaleźć osobę.
- Pliki: `shared/org-model.js` (model `window.ORG`, ładowany przed `pj.js`), `shared/o01-canvas.js` (schemat), `shared/o01-windows.js` (okna), `shared/o01-views.js` (lista, zastępstwa, historia, słowniki), `shared/o01.js` (stan, szkic, cofanie, panele), `shared/o01.css`.
- Stan: `localStorage` `pj.org.v4`. Każda zmiana powstaje na kopii (szkic), cofanie to lista stanów. Szkic jest prywatny dla administratora; po powrocie scala się ze zmianami, które w tym czasie zapisał ktoś inny. Zapis od dziś działa od razu, zapis od późniejszego dnia tworzy plan zatwierdzany przez drugiego administratora (`hz` albo `em`, `?jako=em`).
- Zastępstwa i nieobecności są faktami dnia: działają od razu, poza szkicem. Odejście z późniejszą datą jest planem: do tego dnia nic się nie zmienia, a odwołanie planu przywraca wszystko. Plan, który zamyka jednostkę z ludźmi, pyta o ich nowe miejsca.
- Schemat ma trzy poziomy szczegółów (nazwy / kierownik i twarze / wszyscy) dobierane do powiększenia, widok samej gałęzi (dwuklik), układanie najwyższego poziomu w rzędach i zaznaczanie wielu osób. Po zmianie widok przesuwa się tylko tyle, żeby karta była widoczna.
- Zastępstwo ma zakres: wszystkie sprawy, tylko sprawy do zatwierdzenia, tylko eskalacje. Nie daje nowych uprawnień.
- Daty nieobecności widzi ta osoba, jej przełożeni i administratorzy.
- Sceny: `schemat`, `edycja`, `pusta` (bez zapisu), `osoby`, `lista`, `zastepstwa`, `historia`, `role`, `typy`, `pracownik`.

## B01 Flow Builder (Przepływy, Procesy BPMN, Polityki SLA)

Pliki: `b01-procesy.html`, `shared/bpm-model.js` (`window.BPM`, `pj.bpm.v6`), `shared/b01-flow-data.js` i `shared/b01-flow.js` (przepływy i polityki SLA, `pj.flow.v1`), `shared/b01-lib.js` (panel bloków), `shared/b01*.js`, `shared/b01.css`.

- To jest ten sam Flow Builder co w programie, w jednym wyglądzie. Zakładki: **Przepływy**, **Procesy BPMN**, **Polityki SLA**. Żadna funkcja z programu nie znika.
- **Panel bloków** stoi po lewej w obu edytorach: ikona, nazwa, opis, liczba w kategorii, szukanie (także w zwiniętych grupach), zwijanie grup. Klocek przeciąga się na diagram albo klika, wtedy staje za wybranym krokiem. Na telefonie to samo jest pod zakładką „Elementy” na dole. Na górnej belce nie ma bloków.
- Procesy: 8 najczęściej używanych na górze, pozostałe 37 pod „Więcej elementów”. Przepływy: 8 najczęściej używanych i wszystkie 99 bloków w kategoriach.
- **Procesy ze starego edytora** otwierają się bez zmian w działaniu. Przypomnienie i eskalację narysowane jako osobne kroki oraz przyciski ukryte w wyrażeniach da się przenieść do ustawień zadania („Przenieś do ustawień”); obowiązująca wersja zostaje do publikacji.
- Po liniach w przepływach i procesach biegnie światło w kierunku przekazania, tak jak w programie; w przepływie ma kolor danych (tekst, obraz, dźwięk), a w próbie biegnie tylko po przebytej drodze. Przy ograniczonym ruchu w systemie jest wyłączone.
- Strzałki omijają kroki i podpisy, nazwy torów zostają widoczne przy przesuwaniu, a mapa całego diagramu otwiera się przyciskiem przy skali i nie zasłania wybranego kroku.

| W programie | W makiecie |
|---|---|
| Zakładki Flow Buildera | te same trzy: Przepływy, Procesy BPMN, Polityki SLA |
| Lewa lista bloków z opisami | panel „Bloki” / „Elementy” po lewej, na telefonie „Elementy” na dole |
| Bramki, zdarzenia i zadania rzadziej używane | „Więcej elementów” w tym samym panelu |
| Ustawienia bloku | prawy panel, zakładka „Ustawienia” |
| Udostępnianie, zmienne, wersje przepływu | prawy panel, gdy nic nie jest wybrane |
| Kalendarz, zmienne i dane procesu | prawy panel, „Zaawansowane” |
| Historia wykonań | „pokaż historię” w panelu przepływu |
| Polityki SLA | osobna zakładka z listą i oknem edycji |

- **Proces steruje formatką aplikacji.** Aplikacja daje pola, sekcje i przyciski, a proces mówi, co z nimi robić:
  - „Co widzi” (zadanie): każda sekcja jest ukryta, widoczna zawsze albo „tylko gdy”: pole ma wartość albo sprawa przeszła przez wskazany krok (np. „Warsztaty i MVP” tylko po warsztatach). Pola kroku ustawia „Co uzupełnia”.
  - „Bez zadania” (proces): to samo dla osób, które widzą sprawę w aplikacji, ale nie mają zadania. Osobno dla autora sprawy i dla pozostałych. „Może zmieniać” to lista pól, które wolno poprawiać przez cały czas albo „tylko gdy” (np. „Następny krok” zawsze, „Wartość szacowana” przed decyzją techniczną); reszta jest tylko do odczytu. Pole, które właśnie wypełnia osoba z zadaniem, jest na ten czas zablokowane. Tu też włącza się przyciski formatki.
  - „Bieżąca praca” (sekcja aplikacji): następny krok, termin i komentarze. Kto widzi komentarze, może dopisać własny; usuwa tylko swoje. Zmiany pól trafiają do historii sprawy.
  - „Cała formatka” (`?scene=formatka`): sekcje kontra kroki w jednej tabeli. Wybór drogi pokazuje, co wtedy widać, i wygasza kroki, których na niej nie ma. Na telefonie ta sama tabela krok po kroku.
  - Warunek bez wartości albo na usunięty krok blokuje publikację. Serwer nie wysyła ukrytych sekcji i odrzuca zapis pól spoza kroku.
- Kto co zatwierdza i do jakiej kwoty, ustawia się TYLKO w zadaniu procesu. Struktura (O01) daje osoby, a nie decyzje.
- Zadanie człowieka: **kto** (reguła czytana ze struktury, progi kwot, bez autora; przy kilku osobach: kto pierwszy, każda swoją część albo przełożony wskazuje), **co widzi** (grupy pól, tylko do końca zadania), **co uzupełnia** (wymagane, można, wymagane gdy, tylko odczyt oraz przyciski kończące), **do kiedy** (dni robocze, przypomnienie, przekazanie wyżej).
- Gdy każda osoba robi swoją część, ma własny formularz i zespół jest ustalony na początku zadania. Na końcu liczby się sumują, teksty i pliki są zbierane, z listy wygrywa odpowiedź najdalsza. Miejsce osoby bez zastępstwa czeka na przydzielenie. Różne decyzje rozstrzyga ustawienie zadania: wystarczy jeden sprzeciw (domyślnie) albo większość, przy remisie ostrzejsza. Kolejność odpowiedzi nie ma znaczenia. Godziny i wydatki na przygotowanie narastają przez całą sprawę.
- Brak kwoty nie wybiera najniższego progu: sprawa trafia do kolejki bez wykonawcy.
- Szkic i wersje: sprawa kończy się na wersji, na której ruszyła. Błędy blokują publikację, uwagi nie.
- Próba prowadzi sprawę krok po kroku i niczego nie zapisuje. Sprawa bez wykonawcy trafia do kolejki właściciela procesów.
- Sprawa zakończona ręcznie zostaje na liście zakończonych z powodem i historią.
- Proces zmienia właściciel procesów (Magdalena Kamińska), reszta ogląda i próbuje (`?jako=kw`). `?proces=<id>` otwiera proces.
- Własny plik BPMN wraca bez strat. Z obcego pliku kroki bez odpowiednika są wypisane przed wczytaniem.

## B02 Połączenia aplikacji

Pliki: `b02-polaczenia.html`, `shared/links-model.js` (`window.LNK`, `pj.links.v2`), `shared/b02.js`, `shared/b02.css`.

- **Korzysta z**: przypisane procesy, agenci i flow, struktura, inne aplikacje, wzory dokumentów. Bez przypisania dostępu nie ma. Proces ma wersję (obowiązująca albo przypięta) i skutek w aplikacji po każdym wyniku.
- **Udostępnia procesom**: zdarzenia, czynności i pola. Tego, czego używa proces, nie da się wyłączyć. Wyłączone znika z wyboru w B01.
- **Pokazuje w aplikacjach**: miejsca (karta i lista firm, projekt, szansa, wyszukiwarka) i wkłady (liczba, sekcja, przycisk, wynik). Kolejność ustala właściciel miejsca, użytkownik może ukryć i przestawić u siebie.
- **Co kto widzi**: podgląd oczami osoby. Brak prawa = miejsca nie ma wcale. Suma liczy się po sprawdzeniu praw i jest podpisana „widoczne dla Ciebie”, chyba że osoba jest na liście widzących sumę całej firmy. Gdy oglądana osoba ma szersze prawa niż administrator, liczby, kolejność i samo istnienie danych są zakryte tak samo dla każdej firmy; widać tylko wiersze dostępne dla obojga. Kto nie jest administratorem, ogląda tylko swój widok.
- Cofnięcie zdejmuje tylko własną zmianę. Gdy ktoś zmienił to samo w międzyczasie albo proces już z tego korzysta, nic się nie cofa. Nazwę szkicu, którego nikt nie opublikował, widzi tylko właściciel procesów.
- Awaria dostawcy psuje tylko jego sekcję, brak aplikacji usuwa ją bez śladu.
- Propozycja procesu z aplikacji (np. „Akceptacja faktury”) powstaje jako szkic bez wskazanej osoby. Tę decyzję podejmuje firma w procesie.
- Administratorzy: `mk`, `em`; `?jako=kw` pokazuje podgląd bez zmian, `?need=<id>` otwiera połączenie.

## S01 Kwalifikacja szansy

Pliki: `s01-kwalifikacja.html`, `shared/case-model.js` (`window.CASE`), `shared/case-ui.js` (`window.CSUI`), `shared/newdeal.js`, `shared/people.js`, `shared/s01.js`, `shared/s01.css`.

- Sprawa to przebieg procesu z B01 na wersji, na której ruszyła. Kto, co widzi, co wpisuje i do kiedy, zawsze wynika z procesu. Ekran niczego o tym nie ustala.
- Handlowiec bez zadania widzi sprawę tak, jak ustawiono w procesie („Bez zadania”): wszystko, do czego ma prawo, a wskazane pola zmienia dalej (`?scene=podglad`, „Zmień” przy sekcji); w „Bieżącej pracy” dopisuje komentarze i następny krok. Sekcja, która pokaże się później, jest nazwana i mówi, po którym kroku. Po zakończeniu sprawy widzi całość. Osoba, która ma tylko zadanie, widzi grupy pól wskazane w zadaniu i tylko do jego końca.
- Oferta powstaje z kwoty w sprawie albo z kalkulacji P31. Zgoda to osobny proces wywołany z kwalifikacji. Zmiana zakresu cofa sprawę do ekspertów i unieważnia zgodę.
- Czat odpowiada tylko z dokumentów i podaje źródło. Bez źródła proponuje pytanie do klienta.
- Koszty przygotowania się zapisuje, nie ma limitu ani akceptacji.
- Zadanie można oddać komuś innemu z powodem. Decyzję mogą dostać tylko osoby z reguły w procesie, ich zastępcy i przełożeni. Gdy reguła nikogo nie znajdzie, osobę wskazuje właściciel procesu (`CASE.mayTake`, okno `CSUI.assignWin`).
- P30, P31, P36 i P37 czytają te same sprawy. Etap szansy zmienia się razem ze sprawą. Ręczna zmiana jest możliwa dopiero, gdy żadna sprawa nie trwa.

## S02 Przekazanie do projektu

Pliki: `s02-przekazanie.html`, `shared/handover.js` (`PJ.projectSales`, `PJ.salesView`), `shared/handplan.js` (`PJ.handPlan`), `shared/s02.js`, `shared/s02.css`.

- Przechodzą: przyjęta oferta jako budżet, zakres, wymagania, wybrane dokumenty (te same pliki), etapy z kwotami. Nie przechodzą: marża, notatki handlowe, czat i dostęp zespołu szansy.
- Wgląd w sprzedaż: Brak, Zakres (bez kwot), Budżet, Pełny (także wcześniejsze wersje oferty). Marży nie ma na żadnym poziomie. Ustawia się osobno dla kierownika projektu, zespołu i wybranych osób. Podgląd pokazuje projekt ich oczami.
- Kierownik projektu przyjmuje albo zwraca z listą braków. Braki trzeba uzupełnić przed ponownym wysłaniem.
- Po przyjęciu projekt ma zakładkę „Ze sprzedaży” (P02), wymagania i pytania (P39), szkic harmonogramu (P07), zadania (P05) i budżet (P33). `D.plan(pid)` przechowuje zatwierdzony plan.
- Projekt bez sprzedaży zakłada się w P35. P35 nie zna szans.
- Brak i Zakres ukrywają kwoty wszędzie: S02, P02, P33 i R01 pytają o to `D.seesMoney(pid, kto)`.
- Analiza dokumentów w P39 trwa po zamknięciu karty, a niezatwierdzony plan zostaje (`D.planDraft`).

## R01 Rozliczenia

Pliki: `r01-rozliczenia.html`, `shared/billing-model.js` (`window.RB`, `pj.billing.v1`), `shared/r01.js`, `shared/r01.css`.

- Pieniądze projektu są w jednym miejscu: R01, P33 i P34 czytają te same faktury, a `RB.sync()` przelicza `D.budgets`.
- Faktura sprzedaży powstaje z etapu, który kierownik projektu potwierdził jako odebrany (P33 albo R01), z terminu umowy albo ręcznie. Jednego etapu nie da się zafakturować dwa razy.
- Po wystawieniu: numer KSeF, wpłaty częściowe, przypomnienie, korekta z różnicy, nadpłata do zwrotu. Sumy we wszystkich ekranach są po korektach (`RB.realNet`).
- „Przelewy” pobiera plik CSV do banku i niczego nie opłaca. Zapłatę oznacza się osobno, gdy bank ją wykona.
- Faktura kosztowa idzie przez proces podłączony w B02 (`r-faktura`): podział kosztu, potwierdzenie kierowników projektów z podziału, zgoda według kwoty. Progi i osoby ustawia się tylko w procesie.
- Podział: projekty, szanse, jednostki albo cała firma; w złotych lub procentach; musi dać całą kwotę. Podpowiedź pokazuje, skąd się wzięła.
- Koszt trafia do budżetu projektu dopiero po zgodzie. Odrzucenie wraca do dostawcy z powodem.
- Ta sama firma i numer: pytanie o duplikat, zanim faktura pójdzie do akceptacji.
- Finanse (`em`, `zk`) i zarząd widzą wszystko; kierownik projektu i handlowiec swoje projekty i klientów. Osoba bez aplikacji widzi tylko fakturę, w której ma zadanie.
- `?widok=`, `?faktura=`, `?plan=`, `?koszt=`, `?szukaj=`, `?jako=` otwierają konkretne miejsce. Pierwsze wejście instaluje aplikację w przykładzie; w B02 można ją wyłączyć.

## Przykład od zapytania do faktury

Pliki: `przyklad.html`, `shared/przyklad.js`. Pasek „Szpital, moduł BMS 2027” w `index.html`.

- `?krok=` prowadzi przez jedną, ciągłą sprawę: zapytanie, klasyfikacja, dobor, oferta, zgoda, klient, przekazanie, przyjecie, wymagania, zadania, etap, faktura, finanse. Wpisane dane przechodzą dalej.
- Pominięte kroki uzupełniają się przykładem przez osoby wskazane w procesie, a ekran mówi, które to były. `&od=nowa` zaczyna sprawę od początku.
- Sceny na ekranach (`?scene=`) to osobne, przygotowane stany do obejrzenia jednego ekranu.

## Telefon

Pliki: `shared/phone.css` (dokleja go `pj.js` po stylach ekranu), `shared/p19.css` (P19 nie ma wspólnej ramki, więc ma własny blok).

- Na telefonie działa wszystko, także rysowanie struktury i procesów. Żadna funkcja nie jest „tylko na komputerze”.
- Warunek telefonu jest jeden: `(max-width: 767px), (max-height: 500px) and (pointer: coarse)`. Zmienia się go razem w `phone.css`, `p19.css` i `PHONE` w `pj.js`.
- Edytory (O01, B01) jak Flow Builder: zakładki na dole, Cofnij i Ponów, Zapisz zawsze widoczne, stuknięcie otwiera ustawienia, dwa palce przybliżają, przytrzymanie przenosi (`PJ.dock`, `PJ.touch`).
- Tabela staje się listą kart: `PJ.table` robi to sam, zwykła tabela dostaje podpisy z nagłówków (`data-l`).
- Okno wysuwa się od dołu, pola w jednej kolumnie, przyciski zawsze na widoku. Panel boczny otwiera się na cały ekran.
- Komunikat dostaje własne miejsce na dole (`--toast`), a ekran i okno skracają się o jego wysokość. Nie zasłania żadnego przycisku.
