# Weryfikacja poprawek: mockupy Projekty (cykl 20261203)

Data: 04.12.2026. Sprawdzałem samodzielnie, w przeglądarce (headless Chromium z `tests/e2e/node_modules`). Raportu autora nie czytałem.

Metoda:
- `v2/s*.json` + `probe.cjs`: klikanie operacji, okien i Cofnij.
- `v2/layout.json`: 169 scen × 1600 i 1280, 338 przebiegów.
- `v2/dom.json`: tekst wszystkich scen.
- `v2/projswitch2.cjs`: 9 projektów × wszystkie moduły panelu. Pusty stan `data-out-of-scope` liczony osobno.
- `v2/p12close.cjs`.
- Ponownie odtworzone skrypty z pierwszego przeglądu (`v2/re_*.out`).
- `pj-build/consistency.cjs`: „256 widoków, bez rozbieżności”.
- `clickall --menus`: przeklikane ekrany zmienione przez autora (`v2/regr.out`). Do chwili zapisania raportu P01-P06: 0 kontrolek bez efektu, 0 błędów konsoli. Ekrany P08-P34 sprawdziłem skryptami operacji i pomiarem układu, bez błędów.

## Stan ustaleń

| ID | Stan | Dowód |
|---|---|---|
| K1 | naprawione | P10, menu wiersza i panelu: „Usuń” przygaszone, nie ma „Przenieś do projektu” ani „Archiwizuj”. „Edytuj…” ma pola tytuł, ważność, CVSS, komponent, linie. „Zamknij…”: licznik 7 → 6, Cofnij → 7. P12: „Usuń” przygaszone, „Zamknij sprawę…” i „Otwórz ponownie…” działają (W toku 2 → 1 → 2) |
| W1 | naprawione | P07 TF: wersja 0.4.0-beta.2, linia 0.4, inicjatywy platformy |
| W2 | naprawione | P11 TF: 300 / 46 / 254, „brak propozycji VEX”, bez błędu |
| W3 | naprawione, z uwagą | Chat ma rozmowy EN, TF i Przetargów; pozostałe projekty mają pusty stan „Brak rozmów” z „Nowa rozmowa”. P23 i P25 mają dane TF, EN i WD. Uwaga: P09 „Runda” dla TF nadal pokazuje pusty stan, mimo planowanego 0.4.0-beta.2 (drobne) |
| W4 | naprawione | Akceptacja budżetu: 1 instancja (Oferta v2, MK, 07.12), nowa scena `akceptacja`. Wydanie: 3 instancje, „TentaFlow 0.4.0-beta.2” |
| W5 | naprawione | `?rola=wlasciciel`: „Utwórz kopię dla projektu…” i „Wycofaj wersję v2…” z oknem skutków. Procedura obowiązkowa: kopia przygaszona, wycofanie zablokowane („Najpierw nowsza wersja”). Dla PM obie pozycje przygaszone |
| W6 | naprawione, ale nowe błędy N1 i N2 | Scena `reczne` i „+ Nowe → Znalezisko” działają (F-1045, Otwarte 8). „Otwórz ponownie…” dla F-1028 wymaga uzasadnienia |
| W7 | naprawione | P09: „wygasa 22.12”, Edytuj (adres, TTL, konta), „Przedłuż o 7 dni” (→ 29.12), „Zwolnij” z oknem skutków i Cofnij. P08: „Utwórz środowisko” |
| W8 | naprawione | P34: pełny cykl firmy bez umowy (dodaj → archiwizuj → widok „Zarchiwizowane 1” → „Przywróć firmę”). P15: archiwizacja zgłoszeń usunięta. P23: stopka „Zarchiwizowane: 1” → „Przywróć plan”. „+ Nowe → Zgłoszenie” prowadzi do P15 `nowe` z projektem (`?projekt=wm` → WM-44) |
| W9 | naprawione | P28, P08 (linia 2.3, nowa linia), P04, P14, P16, P12 opisują wymagania jako „polityka organizacji i zobowiązania umowne, wzorem art. 13; jako przepis od 11.12.2027 (art. 69 ust. 2)”, a zgłoszenia jako „art. 14 (art. 69 ust. 3)”. Jedyna blokada prawna to otwarta sprawa PSIRT. Resztka: N6 |
| W10 | naprawione | P03 Graf, P04 Dane i P28 podają 59 032 fakty. „164 / 171 z grafem / gotowe z treścią” wobec 172 gotowych ma teraz podpis |
| W11 | naprawione | Firma z projektem: „Firma ma już projekt klienta WO. Utwórz podprojekt” + toast blokujący „Dalej”; kreator przełącza się na podprojekt |
| W12 | naprawione | §9 ma wiersze Firma, Osoba, Szansa, Oferta, Aktywność, Koszt i faktura; sceny istnieją |
| W13 | naprawione | Ucięcia przy 1280: P05 lista 14 → 1, P13 14 → 2, P10 tabela mieści tytuły i stany. P01: 3 kolejki + zwinięte „Więcej” |
| D1 | częściowo | Poprawione oprócz P23 „4 ekranów · 1 konto” (`p23.js:78`) |
| D2-D20 | naprawione | Sprawdzone w DOM i kodzie: tool osv-scanner w CI; tylko „2.4.3-hotfix.1”; daty DD.MM; „37,9% → 32,7%”; brak wygasłego KW; „68% wykonano · 138 zdanych”; „2.3.10 11.12, backport w planie”; typy zadań bez Akceptacji budżetu; etykiety P07; P13 i P34 przy 1280; „Wersja przykładowa” trivy 0.77.1; UM-2024-012 „brak szansy odnowienia”; liczniki 14 i „Agenci 7”; „historia: 50 ostatnich wiadomości”; Rodzic (epik) i Relacje w P06; notka SRP 72 h; opisy scen (`data-scenario`); „18 otwartych (26 razem)” |

## Nowe problemy (regresje i braki)

| ID | Ekran i scena | Plik:linia | Co jest źle | Waga | Poprawka |
|---|---|---|---|---|---|
| N1 | P10 `domyslna` | `shared/p10.js:103-106` (stopka liczy `all`) | Stopka tabeli: „8 otwartych znalezisk · Medium 5”, a karta: „Otwarte 7 · Medium 4” (SPEC 7). Zamknięte F-1028 stoi w domyślnej tabeli otwartych bez filtra stanu | ważny | Stopka i tabela tylko otwarte; zamknięte pod filtrem „Stan: zamknięte” |
| N2 | P10, klik wiersza F-1028 (zamknięte) | `shared/p10.js` (panel znaleziska) | `pageerror: Cannot read properties of undefined (reading 'split')`; panel nie ma treści zakładek | ważny | Obsłużyć znalezisko bez terminu i propozycji VEX |
| N3 | P34, „Archiwizuj firmę…” bez umowy | `shared/p34.js` (okno archiwizacji) | Ramka „Da się cofnąć” mówi „Zakończ umowę w Umowach i SLA, a po dacie końca zarchiwizuj firmę” (tekst z wariantu zablokowanego) | drobny | „Przywrócisz w widoku Zarchiwizowane” |
| N4 | P13 `?rola=wlasciciel`, „Utwórz kopię dla projektu…” | `shared/p13.js` | Domyślnie wybrany projekt to „Szpital - rozbudowa o moduł BMS 2027” (projekt handlowy bez zadań), nie bieżący i nie „wybierz” | drobny | Domyślnie bieżący projekt albo pusty wybór |
| N5 | P12 `lista`, „Otwórz ponownie…” | `shared/p12.js:486` | Mimo wielokropka sprawa otwiera się od razu, bez powodu (P10 i P15 wymagają uzasadnienia) | drobny | Okno z powodem albo etykieta bez „…” |
| N6 | P12 `nowa`, aktywnie wykorzystywana = „nie” | `shared/p12.js:540` | „Obsługa według Załącznika I część II” jako obowiązek; dla wydań sprzed 11.12.2027 to polityka (niespójne z W9) | drobny | „Obsługa według polityki organizacji (wzorem Załącznika I cz. II)” |
| N7 | P13 `?rola=wlasciciel` `sla`, „Wycofaj wersję v2…” | `shared/p13.js` | Można wycofać jedyną wersję procedury SLA; nowe zgłoszenia nie dostaną procedury ani zegarów. Okno to mówi, ale niczego nie blokuje i nie wymaga wpisania nazwy | drobny | Blokada jak dla procedur obowiązkowych albo wpisanie nazwy |
| N8 | P09 `?projekt=tentaflow` | `p09-testy.html` (`data-projects="nextapp"`) | Runda wydania dla TF pokazuje pusty stan, choć 0.4.0-beta.2 jest planowane (reszta W3) | drobny | Runda 0.4.0-beta.2 albo „Runda startuje po kandydacie” |

Regresje w ekranach zmienionych przez autora: poza N1 i N2 nie znalazłem żadnych.
- `layout.json`: 0 błędów konsoli przy wejściu w 338 przebiegów, treść na 100 px, 0 przewijania strony, 0 okruszków, 0 widoków z dwiema głównymi akcjami.
- Wcześniejsze przepływy (P02, P03, P04, P05, P08, P15, P21-P28, P30-P34) dają te same wyniki co w pierwszym przeglądzie.
- `consistency.cjs`: bez rozbieżności.

## Reguła „moduły innych projektów nie pokazują danych NextApp”

Sprawdziłem 9 projektów (TF, EN, WD, EC, WM, SW, SB, Przetargi, ML) i wszystkie moduły z panelu, czyli 63 widoki. Szukałem znaczników NextApp: NA-2xx, 186 elementów, specyfikacja NextApp, gitlab nextapp, F-1042, 2.5.0-rc.2. Nie ma ich w żadnym widoku.
- Chat EN pokazuje „10 elementów w zakresie” i rozmowę o UM-2025-031.
- TF ma własne Zadania (TF-142), Wydania, SBOM, Testy i Agentów.
- Wyjątek do przyjęcia: Czas pracy pokazuje tydzień osoby z licznikiem opisanym anonimowo „zadanie w projekcie NextApp” i sumą dla danego projektu („w EC: 1 h 20 min”).

## Macierz §9 (zaktualizowana w SPEC-fala2): 29 wierszy, 155 komórek

| Stan | Liczba |
|---|---|
| Działa | 146 |
| Pozorne | 9 (7 to świadome przekierowania do Sprzedaży i Rozliczeń: Szansa 3, Oferta 2, Koszt 2; Procedura i Aktywność przywracają tylko przez Cofnij w toaście, zgodnie z opisem §9) |
| Brak | 0 |

Wszystkie wiersze, które wcześniej miały braki (Procedura, Znalezisko, Środowisko, Firma, Osoba), mają teraz działające komórki. Cykl Znaleziska działa, ale ma błędy N1 i N2.

## Werdykt

Wszystkie ustalenia K i W są naprawione. Z drobnych częściowo zostało tylko D1.

Przed pokazaniem właścicielowi trzeba poprawić dwie nowe usterki w P10:
- N1: stopka liczy zamknięte znalezisko (8 zamiast 7);
- N2: błąd JS po kliknięciu zamkniętego F-1028.

To praca na godzinę. Po niej zestaw jest gotowy do pokazania. N3-N8 i D1 można poprawić przy okazji.
