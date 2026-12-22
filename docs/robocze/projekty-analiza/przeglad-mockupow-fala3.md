# Przegląd mockupów Projekty (fala 1-3), cykl 20261203, przegląd 2

Data: 03.12.2026. Zakres: P01-P34 (bez P29), `shared/`, `procesy/`, 167 scen (`data-scene-set` / `data-rola-set`).

## Metoda

- Headless Chromium z `tests/e2e/node_modules`, `file://`, diagramy przez `python3 -m http.server --bind 127.0.0.1`.
- `probe.cjs` (własny): skrypty kroków (klik, menu, wpis, Cofnij) z zapisem okien, menu, toastów, panelu kontekstu i nowych kart. Każda komórka macierzy była klikana, a po akcji sprawdzany był stan listy lub licznika, potem „Cofnij”.
- `layout.cjs`: 167 scen × 1600×1000 i 1280×800 (334 przebiegi). Mierzy położenie `.pj-body`, przewijanie strony, liczbę `.btn-primary`, ucięte teksty, okruszki, drugi rząd paska i linki w treści. Zrzuty w `review2/shots/`.
- `domdump.cjs`: tekst DOM wszystkich scen, czyli `dom.json`. Na nim sprawdzałem własne fakty.
- `projswitch.cjs`: 12 projektów × każdy moduł z panelu projektu.
- `linkcheck2.cjs` (klik w link w treści), `panels.cjs` (zwijanie, pamięć układu, przezroczystość elementów pływających).
- `pj-build/consistency.cjs`: „sprawdzono: dane PJ_DATA, 176 widoków; bez rozbieżności” (`review2/consistency.out`). Skrypt sprawdza tylko własną listę wzorców i nie wykrył problemów W2, W8 ani W10 z tego raportu.
- Zrzuty oglądane narzędziem Read: P01 pm, P02, P06, P07 wdrożenie, P10, P13, P31, P34 (1280 i 1600), P18/P07/P11/P24 dla innych projektów.

## Podsumowanie

| Waga | Liczba |
|---|---|
| Krytyczny | 1 |
| Ważny | 13 |
| Drobny | 20 |
| Razem | 34 |

Macierz (29 wierszy, 154 komórki bez „-”): **działa 133, pozorne 12, brak 9**.

---

## Problemy krytyczne

### K1. „Usuń” i „Archiwizuj” dla znalezisk i spraw PSIRT: pozorne usunięcie dowodów CRA bez okna i bez blokady
- **Ekran i scena:**
  - P10 `domyslna`: menu „⋯” wiersza i panelu kontekstu;
  - P12 `lista` / `domyslna`: „⋯” w panelu sprawy;
  - P13: „⋯” instancji („Usuń” tam przygaszone, ale „Archiwizuj” i „Przenieś do projektu” działają tak samo).
- **Plik:**
  - `shared/pj.js:2223-2239` (`itemMenu`, ogólne „Usuń” bez okna dla wszystkiego poza `item` i `ticket`);
  - `shared/pj.js:2453` (zapasowe menu `data-ctx-menu`);
  - `shared/p10.js:238` (`PJ.itemMenu('finding:' + key)`).
- **Co jest źle:**
  - Menu znaleziska i sprawy PSIRT ma pozycje „Edytuj…”, „Przenieś do projektu”, „Archiwizuj” i „Usuń”.
  - Klik „Usuń” daje od razu toast „Usunięto: Odczyt poza buforem w libxml2 2.12.6 (obraz bazowy)” z „Cofnij”.
  - Nie ma okna skutków, blokady prawnej ani zmiany stanu: licznik „Otwarte 7” zostaje.
  - „Edytuj…” otwiera okno z jednym polem „Nazwa”.
  - Macierz §9 mówi wprost: znalezisko i sprawa PSIRT „brak usuwania - dowód”. Ten sam zestaw blokuje usunięcie projektu NextApp właśnie z powodu dowodów CRA i otwartej sprawy PSIRT (P28 `blokada`).
  - Właściciel ocenia zestaw po CRUD, więc taki przycisk zobaczy od razu.
- **Dowód:**
  - `probe.cjs` na P10: „⋯” → „Usuń” → `[toast] Usunięto: XSS w jQuery 3.7.0 Cofnij`, licznik nadal „Otwarte 7”;
  - na F-1042 z panelu: `[toast] Usunięto: Odczyt poza buforem…`;
  - P12 `lista`, menu panelu: „Otwórz w karcie | Edytuj… | Przypisz | Przekaż z komentarzem… | Przenieś do projektu | Kopiuj link | Archiwizuj | Usuń”.
- **Waga:** krytyczny.
- **Poprawka:** w `itemMenu` dla `finding:` i `psirt:` zamienić „Usuń” na przygaszone „Nie usuwa się: dowód CRA (zamknij: naprawione / VEX / wyjątek)”. Usunąć „Przenieś do projektu”. „Edytuj…” zastąpić polami tego obiektu: ważność, komponent, linie. Rejestrowanie menu P10 i P12 powinno, tak jak P15 (`p15.js:389`), nie spadać do ogólnego menu.

---

## Problemy ważne

### W1. P07 Roadmapa w projekcie TentaFlow pokazuje roadmapę NextApp
- **Ekran i scena:** P07 `domyslna` z `?projekt=tentaflow` (wejście z panelu projektu TentaFlow → Roadmapa).
- **Plik:** `shared/p07.js` (brak gałęzi dla `tentaflow`); `p07-roadmapa.html` nie ma `data-projects`, więc nie pokazuje się uczciwy pusty stan.
- **Co jest źle:** pod nagłówkiem „TentaFlow · Rozwój produktu · TF” widać:
  - wersje 2.4.4, 2.3.10, 2.5.0 i 2.6;
  - linie 2.3-2.6 z „Wodociągi na 2.3.9”;
  - inicjatywy „Kafelki mocy”, „SSO Entra ID” i zobowiązania wobec Energetyki i Szpitala.

  Narusza to §11: „Nie mogą to być dane NextApp z innym nagłówkiem”.
- **Dowód:** zrzut `review2/x_p07_tf.png`; `projswitch.out`: „Roadmapa [p07-roadmapa.html?projekt=tentaflow] … Wersje 2.4.4 · 2.3.10 · 2.5.0”.
- **Waga:** ważny.
- **Poprawka:** roadmapa TentaFlow (linia 0.4, 0.4.0-beta.2 17.12, tematy platformy) albo `data-projects="nextapp"` z pustym stanem.

### W2. P11 SBOM TentaFlow: błąd JS i karta KPI z liczbami NextApp
- **Ekran i scena:** P11 `domyslna` z `?projekt=tentaflow`.
- **Plik:** `shared/p11.js:46` (`data-bind="sbom.total"`, `sbom.direct`, `sbom.transitive` nadpisywane przez `PJ.hydrate` faktami NextApp); błąd `Cannot read properties of undefined (reading 'id')`.
- **Co jest źle:**
  - Karta „Komponenty” pokazuje „412 · 38 bezpośrednich · 374 przechodnich” (NextApp).
  - Stopka tej samej tabeli podaje „300 komponentów · 46 bezpośrednich · 254 przechodnich”.
  - Karta „Podatności” pokazuje „1 · 2 propozycje VEX”, a P10 TentaFlow ma „Propozycje VEX 0”.
  - W konsoli jest błąd strony. Poprzedni przegląd (K3) poprawiono więc tylko częściowo.
- **Dowód:** `review2/x_p11_tf.png`; `probe.cjs`: `[BŁĘDY] pageerror: Cannot read properties of undefined (reading 'id')`.
- **Waga:** ważny.
- **Poprawka:** w trybie `IS_TF` nie dawać `data-bind`, tylko liczby z `D.sbomOf('tentaflow')`. Naprawić odwołanie do `.id` (prawdopodobnie znalezisko NextApp szukane w SBOM TF).

### W3. Chat, Testy (P09, P23) i Agenci istnieją tylko dla NextApp; w pozostałych projektach jest pusty stan
- **Ekran i scena:** P18, P09, P23, P25 z `?projekt=en|wd|ec|wo|wm|sz|sw|sb|przetargi|ml-anomalie|tentaflow`.
- **Plik:** `p18-chat.html:35`, `p09-testy.html:31`, `p23-testy.html:34`, `p25-agenci.html:33` (`data-projects="nextapp"`); `shared/pj.js:2516-2526`.
- **Co jest źle:**
  - Energetyka Centrum ma włączony Chat i 10 elementów danych, a ekran Chat mówi: „Projekt nie ma jeszcze danych w tym module. Moduł pokazujemy w zestawie na projekcie NextApp”.
  - To samo dotyczy Przetargów 2026 (baza wiedzy, której jedynym sensem jest Chat), TentaFlow (Testy, Agenci) i projektu ML.
  - §11 wymaga, żeby każdy moduł projektu klienta pokazywał dane tego projektu. Dane NextApp nie przeciekają, ale funkcja jest niewidoczna.
- **Dowód:** zrzut `review2/x_p18_en.png`.
- **Waga:** ważny.
- **Poprawka:** przynajmniej Chat dla Przetargów 2026 i Energetyki (rozmowa o umowie UM-2025-031). Testy i Agenci dla TentaFlow (GitHub, PR #88).

### W4. P13: lista instancji „Akceptacji budżetu” jest pusta przy liczniku 1, a „Wydanie” ma licznik 2 przy trzech instancjach, w tym błędnie opisanej
- **Ekran i scena:** P13 (dowolna scena → biblioteka „Akceptacja budżetu”); P13 `wydanie`.
- **Plik:** `shared/p13.js:100-109` (filtr `list` i panel „Pozostałe … w projekcie TentaFlow”), `shared/p13.js:154`.
- **Co jest źle:**
  - Akceptacja budżetu: nagłówek „Instancje w toku 1”, treść „Nic nie pasuje · Zmień tekst wyszukiwania” przy pustym polu szukania. Instancja oferty v2 (MK, termin 07.12), widoczna w P31, nie daje się kliknąć ani podświetlić na diagramie.
  - Wydanie: „Instancje w toku 2”, na liście 3 pozycje, w tym „0.4.0-beta.2 · NextApp 0.4.0-beta.2 (funkcjonalne)”. To wydanie TentaFlow opisane jako NextApp.
- **Dowód:** `probe.cjs` (`s_p13b.json`): „Instancje w toku ¶ 1 ¶ Nic nie pasuje ¶ Zmień tekst wyszukiwania.”; scena `wydanie`: „Instancje w toku 2 … 2.5.0 … 2.4.4 … 0.4.0-beta.2 NextApp 0.4.0-beta.2”.
- **Waga:** ważny. Wymaganie „7 procedur widocznych w P13 z diagramem” jest spełnione tylko co do rysunku.
- **Poprawka:** instancja SB oferty v2 na liście z podświetleniem kroku „Akceptacja budżetu”. Licznik wydań 3 (2 NextApp + 1 TentaFlow) albo filtr po produkcie. Etykieta „TentaFlow 0.4.0-beta.2”.

### W5. Procedura: brak „kopii własnej projektu” i „wycofania wersji” z macierzy §9
- **Ekran i scena:** P13 (wszystkie sceny), P04 `procedury`.
- **Plik:** `shared/p13.js:109` (tylko napis „Projekt może mieć własną kopię”). W `p13.js` i `p04.js` nie ma akcji kopii ani wycofania.
- **Co jest źle:** macierz wskazuje „Dodaj: P13 (kopia własna projektu)” i „Usuń: P13 (wycofaj wersję)”. Żaden przycisk ani pozycja menu tego nie robi. „⋯” instancji daje ogólne menu z „Przenieś do projektu” i „Archiwizuj” instancji.
- **Waga:** ważny.
- **Poprawka:** w nagłówku procedury „Utwórz kopię dla projektu…” (okno: projekt, zakres zmian, procedura obowiązkowa zablokowana) i „Wycofaj wersję v…” (okno skutków: instancje w toku kończą starą wersję).

### W6. Znalezisko: brak ręcznego dodania i ponownego otwarcia
- **Ekran i scena:** P10 (scena `reczne` z macierzy nie istnieje), menu „+ Nowe” (Zadanie, Zgłoszenie klienta, Element danych, Sprawa PSIRT, Projekt).
- **Plik:** `p10-podatnosci.html` (sceny `domyslna`, `wyjatek`, `skany`), `shared/p10.js` (brak „Otwórz ponownie”).
- **Co jest źle:** znaleziska z pentestu SecureLab (07-11.12) i ze zgłoszenia nie da się wprowadzić. Zamkniętego znaleziska nie da się otworzyć ponownie (macierz: „P10 (otwórz ponownie)”).
- **Waga:** ważny.
- **Poprawka:** „Dodaj znalezisko ręcznie” w menu „Uruchom skan” i w „+ Nowe” (źródło, komponent, CVSS, dowód, linie). W zamkniętych: „Otwórz ponownie” z powodem.

### W7. Środowisko testowe: tylko podgląd, bez edycji i bez TTL
- **Ekran i scena:** P09 `domyslna` (sekcja „Środowisko”), P23 `nowy-plan`.
- **Co jest źle:**
  - P09 pokazuje adres, 4 konta i „Kopiuj hasło z sejfu”.
  - Macierz obiecuje „Edytuj: P09” i „Usuń: wygasa z TTL”. Nie ma edycji, czasu życia, listy środowisk ani tworzenia z kandydata rc w P08.
- **Waga:** ważny.
- **Poprawka:** panel środowiska z TTL („wygasa 22.12 po wydaniu 2.5.0”), „Przedłuż”, „Zwolnij”, edycją kont per rola. W P08 przy kandydacie: „Utwórz środowisko”.

### W8. Operacje pozorne: toast z „Cofnij” bez zmiany stanu albo z pustym cofnięciem
- **Ekran i scena:**
  - P34 (archiwizacja firmy bez umowy): `shared/p34.js:426`, `onConfirm: toast(..., {undo: function () {}})`.
  - P15 „Archiwizuj” zamkniętego zgłoszenia: `shared/p15.js:385,395`.
  - P23 „Archiwizuj” planu: `shared/p23.js:193`. Plan znika z listy i nie ma widoku zarchiwizowanych, więc przywrócić go można tylko przez „Cofnij” w toaście przez 8 s.
  - „+ Nowe → Zgłoszenie klienta” na dowolnym ekranie: `shared/pj.js:1838-1863`.
    - Klucz `next = 'EC-122'` jest stały, także dla Wodociągów i Szpitala.
    - Okno nie ma zgłaszającego z osób firmy (P15 `nowe` go ma).
    - Toast „Utworzono EC-122” ma puste „Cofnij”.
  - Szansa, Oferta, Koszt: „Utwórz w Sprzedaży”, „Edytuj w Sprzedaży”, „Rozksięguj inaczej” dają toast „(aplikacja … nie ma ekranu w tym zestawie mockupów)”. To świadome, ale w macierzy liczę je jako pozorne.
- **Dowód:** `grep -n "undo: function () {}"` → 41 miejsc. Wybrane wyżej to te, gdzie operacja ma zmienić stan obiektu.
- **Waga:** ważny.
- **Poprawka:** archiwizacja zgłoszenia i planu z widokiem „Zarchiwizowane” i przywróceniem. Klucz zgłoszenia według prefiksu podprojektu (`WM-44`, `SW-19`). W generycznym oknie zgłoszenia pole „Zgłaszający” z osób firmy, jak w P15 `nowe`.

### W9. CRA zastosowane do wydań sprzed 11.12.2027 jako obowiązek prawny
- **Ekran i scena:**
  - P28 `blokada` (i P02 „Usuń trwale” NextApp): „Dowody CRA są przechowywane do 22.10.2036 … muszą istnieć 10 lat od wprowadzenia wydania do obrotu … (CRA art. 13). Ostatnie wydanie: 2.4.3 z 22.10”;
  - P08 `koniec-wsparcia` (linia 2.3): „po 31.12.2026 obowiązki z części II Załącznika I wygasają”, „Aktualizacja 2.3.9 dostępna do 19.08.2036 (art. 13 ust. 9)”, „Dokumentacja techniczna … co najmniej 10 lat (art. 13 ust. 13)”.
- **Plik:** `shared/p28.js:106`, `shared/p08.js:755-757`.
- **Co jest źle:** zgodnie z art. 69 ust. 2 i art. 71 ust. 2 CRA (zestawienie §1.1, wytyczne pkt 210) produkty wprowadzone przed 11.12.2027 podlegają CRA tylko po istotnej modyfikacji. Od 11.09.2026 dotyczy ich jedynie art. 14.
  - 2.4.3 (22.10.2026) i cała linia 2.3 (koniec wsparcia 31.12.2026) nigdy nie podlegały art. 13 ust. 9 i 13 ani części II Załącznika I.
  - Ekran przedstawia firmową politykę przechowywania jako „blokadę prawną”. Prawną podstawą blokady jest tu tylko otwarta sprawa PSIRT.
- **Waga:** ważny (merytoryka prawna, a właśnie tę część właściciel czyta uważnie).
- **Poprawka:** „Polityka organizacji: dowody wydań przechowujemy 10 lat (wzorem CRA art. 13 ust. 13). CRA obejmie wydania wprowadzone od 11.12.2027; art. 14 obowiązuje już teraz”. W P08 2.3: „obowiązki części II nie dotyczą linii 2.3 (produkt sprzed 11.12.2027, wytyczne pkt 210)”.

### W10. Niespójne liczby Danych i TentaGrafu w NextApp
- **Ekran i scena:** P03 `graf` wobec P03 `domyslna`, P04 `dane`, P28 `blokada`.
- **Plik:** `shared/p03.js:833-891` (stan grafu liczony tylko z elementów z grafem), `shared/p04.js:696`, `shared/p28.js:97`.
- **Co jest źle:**

  | Wielkość | P03 `graf` | Inne ekrany |
  |---|---|---|
  | gotowe elementy | „Dokumenty 164 / 171 z grafem / gotowe” | P03 stopka „172 gotowe” |
  | fakty w grafie | „Fakty 59 032” | P04 „Teraz w grafie: 59 800 faktów”, P28 „59 800 faktów w grafie” |
  | pasaże / fragmenty | „Pasaże 19 676” | P04 „20 126 fragmentów w projekcie” (różnica bez wyjaśnienia) |

  Łamie to zasadę SPEC §1.6 „jedna prawda o liczbach”.
- **Waga:** ważny.
- **Poprawka:** jedno źródło w `PJ_DATA.facts.graph` (`facts`, `passages`, `withGraph`, `ready`). Podpisy „fakty w grafie (164 dokumenty z grafem)” wobec „fragmenty w projekcie”.

### W11. Kreator pozwala założyć drugi „Projekt klienta” dla firmy, która już go ma
- **Ekran i scena:** P02 `nowy`, typ „Projekt klienta”, firma „Wodociągi Miejskie sp. z o.o.”.
- **Plik:** `shared/p02.js:895` (sprawdzana jest tylko obecność firmy).
- **Co jest źle:**
  - Utworzono „Test projekt (TP)” jako drugi projekt klienta Wodociągów: toast „Utworzono Test projekt (TP): 5 modułów, 1 osoba”, bez ostrzeżenia.
  - Decyzja właściciela: „klient ma jeden projekt z podprojektami Wdrożenie i Utrzymanie”.
  - Podpowiedź prefiksu w nowym projekcie mówi „Poprzedza numery zadań (NA-1)”.
- **Waga:** ważny.
- **Poprawka:** przy firmie z projektem: „Wodociągi Miejskie mają projekt WO. Utwórz podprojekt (Wdrożenie / Utrzymanie) w WO” z przełączeniem typu.

### W12. Macierz §9 jest nieaktualna wobec fali 3
- **Plik:** `SPEC-fala2.md:21` (wiersz Klient).
- **Co jest źle:**
  - Wiersz „Klient” wskazuje sceny P14 `nowy-klient`, `edytuj` i `archiwizuj`, których nie ma (P14 ma `domyslna`, `nowa`, `aneks`, `zakoncz`). Klient jest teraz firmą w Kontaktach (P34).
  - Brak wierszy: Szansa, Oferta, Aktywność, Firma, Osoba, Koszt i faktura.
  - Wiersz „Znalezisko” wskazuje nieistniejącą scenę `reczne`.
  - Lista kontrolna, której właściciel używa do oceny, prowadzi do martwych miejsc.
- **Waga:** ważny.
- **Poprawka:** zastąpić wiersz Klient wierszem Firma (P34) i dopisać wiersze CRM z tabeli niżej.

### W13. Ucięte teksty przy 1280×800 i przeładowanie „Mojej pracy”
- **Ekran i scena:**
  - P05 `lista` i `usun` (14-29 uciętych tekstów: tytuły zadań);
  - P10 `domyslna` i `wyjatek` (22; chip stanu „czyszczenie histor” ucięty przez krawędź kolumny, karty KPI „Critical 0 · High 2 · Medium…”);
  - P13 `sla` (14), P02 (17 przy 1280, 20-25 przy 1600 w kolumnie „Zdrowie”);
  - P01 `pm`: 5 kart „Na dziś” i 6 paneli, czyli 11 bloków na jednym ekranie.
- **Dowód:** `layout.json` (pole `clipped`); zrzuty `shots/p10-podatnosci_scenedomyslna_1280.png`, `shots/p01-moja-praca_rolapm_1600.png`.
- **Co jest źle:** SPEC §1.4 („spokój”, reszta jedno kliknięcie dalej) i preferencja właściciela „toolbars … should stay simple”. Poprzednie W16 poprawiono tylko częściowo.
- **Waga:** ważny.
- **Poprawka:**
  - przy węższym widoku automatycznie zwijać panel projektu na ekranach tabel;
  - w P10 stan jako kropka z tekstem w podpowiedzi;
  - P01: najwyżej 3 kolumny kolejek, a „Roadmapa”, „Zobowiązania” i „Obciążenie” zwinięte albo w jednym panelu „Więcej”.

---

## Problemy drobne

| ID | Ekran i scena | Plik:linia | Co jest źle | Dowód | Poprawka |
|---|---|---|---|---|---|
| D1 | P28 `usun-projekt`, P24 `szacunek`, P23 `nowy-plan`, P34 `osoba`, P20 `kreator` | `p28.js:153`, `p24.js:363`, `p23.js` (`ekranów`), `p34.js:431`, `p20.js` (toast instalacji) | błędy odmiany: „Baza wiedzy · 64 elementów danych”, „4 zadań · 51 h”, „4 ekranów / 3 ekranów”, „4 zgłoszeń”, „jest kontaktem techniczny”, „Skaner sekretów zainstalowana” | DOM scen | `PJ.plural` wszędzie; „kontaktem technicznym”; „zainstalowany” |
| D2 | P20 `ci` | `p20.js:359` | `osv.sarif` wysyłany z `-F "tool=trivy 0.77.0"` (pozycja „trivy.sarif osv.sarif” ma jedną wersję) | `legal.out:1662` | osobny `tool=osv-scanner 2.7.1` |
| D3 | P06, P18 wobec okna „Poprawka dla klienta” | `pj.js:1715,1725` wobec `p06.js:717` | ta sama poprawka nazywana „2.4.3-hotfix.1” i „2.4.3-hf1” | grep | jedna nazwa |
| D4 | P33 `domyslna`, P30 `energetyka` | `p33.js`, `p30.js` | daty ISO w UI: „oferta zamrożona 2026-09-01”, „Aneks 2 (2026-09-01)” | DOM | `F.date` → 01.09.2026 |
| D5 | P33 `domyslna` | `p33.js:86` | „Marża: plan → prognoza 32,7% z 37,9%”: kolejność odwrotna do podpisu | DOM | „37,9% → 32,7%” |
| D6 | P05 `przenies` | `p05.js` (okno przeniesienia) | „Wgląd traci 5 osób … Krzysztof Wróbel”, a jego członkostwo w NextApp wygasło 30.11 (P04) | DOM P05/P04 | pomijać wygasłych |
| D7 | P08 `domyslna` wobec P09 | `p08.js` | „Runda testów 68% · 138 z 214 zdanych”; 68% to 144 wykonane z 211 wykonalnych (P09) | DOM | „68% wykonano · 138 zdanych” |
| D8 | P06 `domyslna` | `p06.js` (macierz backportu) | linia 2.3: „2.3.10?”, „Wodociągi (2.3.9) czekają na linię 2.3”; SPEC §5: WM-42 rozwiązuje NA-231 w 2.3.10 (11.12), w terminie | DOM P06 | „2.3.10 (11.12), backport w planie” |
| D9 | P04 `procedury` | `p04.js` (typy zadań) | „Akceptacja budżetu v1” (procedura ofert) do wyboru dla typów zadań; „14 w toku” przy Funkcjonalności i przy Technicznych liczone podwójnie | DOM | ograniczyć listę; liczyć per typ |
| D10 | P07 `wdrozenie` 1600 | zrzut `shots/p07-roadmapa_scenewdrozenie_1600.png` | linia „dziś” przecina „30.11” i „gru 2026”; ucięte „Odbiór środowiska test…” i „Weryfikacja danych z klie…” | zrzut | etykieta „dziś” pod osią; dwuwiersz |
| D11 | P13 `sla` 1280 | zrzut `shots/p13-procedury_scenesla_1280.png` | pasek widoku powtarza tytuł procedury („Zgłoszenie klienta pod SLA v2 · 13 w toku”); w instancjach ucięte „Rozwiąza…”, „po terminie 3 h …” | zrzut | usunąć dubel; krok pod tytułem |
| D12 | P34 1280 | zrzut `shots/p34-firma_scenedomyslna_1280.png` | ucięte nagłówki KPI: „Otwarte zgłosze”, „SLA listopad 202”, „Do zafakturowar” | zrzut | krótsze etykiety |
| D13 | P20 `aktualizuj` | `p20.js:25` | trivy 0.77.1 z changelogiem i sumą SHA-256 przedstawione jako realne; w kodzie stoi komentarz, że ta wersja nie istnieje | `p20.js:25` | oznaczyć „przykład” albo użyć realnego wydania |
| D14 | P14 `zakoncz` / UM-2024-012 | `data.js` (umowy) | „Odnowienie: szansa Wodociągi - migracja 2.3 → 2.4”: migracja nie jest odnowieniem umowy kończącej się 31.01.2027 | DOM P14 | osobna szansa odnowienia albo „brak odnowienia” |
| D15 | P15 (otwórz ponownie EC-114), P25 `dodaj` | `p15.js:514`, `p25.js` | po ponownym otwarciu „Otwarte razem” zostaje 13; po dodaniu agenta pasek pokazuje „Agenci 6” (agent jest w tabeli) | `probe.cjs` | przeliczać liczniki |
| D16 | P18 (§12) | `p18.js` | brak informacji o limicie historii „50 ostatnich wiadomości” | grep `p18.js` | dopisek przy długiej rozmowie |
| D17 | P06 `domyslna` (§12) | `p06.js` | brak pola „Rodzic / epik” i ogólnych relacji (są tylko w oknie „Nowe zadanie”); są tylko powiązane zgłoszenia | DOM P06 | sekcja „Relacje” w prawej kolumnie |
| D18 | P12 `domyslna` | `p12.js` | brak notki, że SRP liczy dziś 72 h od złożenia wczesnego ostrzeżenia (FAQ ENISA 17.11.2026, zestawienie §1.4); poprzednie D9 nienaprawione | DOM P12 | notka przy zegarze 72 h |
| D19 | P04 `wylacz`, P24 `rozliczenie` / `?projekt=ec` | `p04.js`, `p24.js` | scena po cichu przełącza projekt (P04 `wylacz` → TentaFlow) albo zalogowaną osobę (P24 → Marek Nowak), bez podpisu w scenie | `probe.cjs` | opis sceny w nagłówku |
| D20 | P02 wobec P28 `blokada` | `p02.js`, `p28.js:120` | NextApp: tabela „18” zadań, okno blokady „26 zadań”, bez rozróżnienia otwarte / wszystkie | DOM | „18 otwartych, 26 razem” |

---

## Macierz kompletności (stan każdej komórki)

Legenda:
- **D**: działa (klik zrobiony, stan sprawdzony, a gdzie dotyczy: okno skutków z liczbami i Cofnij);
- **P**: pozorne (toast bez zmiany stanu, puste Cofnij albo przekierowanie „poza zestaw”);
- **B**: brak;
- **-**: nie dotyczy.

| Obiekt | Lista | Dodaj | Szczegóły | Edytuj | Usuń / archiwizuj | Przywróć | Uwagi z testu |
|---|---|---|---|---|---|---|---|
| Projekt | D P02 | D kreator 3 kroki | D panel | D P04 | D archiwizacja + Cofnij; usunięcie z wpisaniem nazwy (P28); blokada NextApp | D P02 `archiwum` | W11, W9 |
| Podprojekt | D drzewo, przełącznik | D „Podprojekt czego” | D | D P04 „Przenieś pod…” | D | D | |
| Członek projektu | D P04 | D `zapros` | D karta `data-peek` | D „Edytuj dostęp” | D usunięcie z przekazaniem 3 zadań + Cofnij (10 → 9 → 10) | - | |
| Moduł | D | D (ML: pozycja w panelu) | D panel modułu | - | D `wylacz` (3 moduły, Cofnij) | D | |
| Element danych | D | D `dodawanie` | D `podglad` | D `edytuj` (wersje pliku) | D okno: 612 fragmentów, 1 840 faktów, 14 cytowań; 186 → 185 → 186 | D P28 (8 → 7 pozycji) | |
| Zadanie | D | D NA-237 w tabeli, Cofnij usuwa | D P06 | D opis, przekazanie | D NA-215 do kosza; NA-231 zablokowane (git + SLA), „Archiwizuj zamiast” | D P28 | |
| Zgłoszenie klienta | D | D `nowe` (EC-122) | D | D menu | D `zamknij` (odbiór milczący) | D otwórz ponownie | licznik nie rośnie (D15); generyczne „+ Nowe” (W8) |
| Klient = Firma (P34) | D Firmy 3 | D okno z walidacją NIP | D karta | D „Edytuj firmę” | P blokada dla aktywnej umowy działa, potwierdzenie bez umowy pozorne (`p34.js:426`) | B | W8, W12 |
| Umowa | D P14 | D `nowa` (szkic) | D | D `aneks` (wersja 4) | D `zakoncz` | - | |
| Linia wsparcia | D | D `nowa-linia` (walidacja) | D | D „Zmień koniec wsparcia” | D `koniec-wsparcia` (wpisanie nazwy) | - | W9 |
| Wydanie | D | D 2.4.5 pojawia się w linii | D | D | D `anuluj` z powodem + Cofnij | - | |
| Repozytorium | D | D 2 → 3 | D panel | D mapowanie gałęzi | D 2 → 1 → Cofnij 2 | D „Ostatnio odpięte” | |
| Dokument | D | D generowanie z postępem | D `edytor` | D zatwierdzanie v3 | D do kosza + Cofnij | D P28 | |
| Plan testu agentowego | D | D zapisz / zapisz i uruchom | D | D „Edytuj plan” | D archiwizacja | P tylko Cofnij w toaście | W8 |
| Przebieg testu agentowego | D | D (#43 w kolejce) | D `przebieg`, `wyniki` | - | D zatrzymaj | - | |
| Środowisko testowe | D (jedno, P09) | P brak tworzenia z kandydata | D | B | B (TTL niewidoczne) | - | W7 |
| Znalezisko | D | B ręczne | D panel z VEX | P ogólne „Edytuj” (tylko nazwa) | D VEX / wyjątek (Anna: przygaszone) | B otwórz ponownie | K1: pozorne „Usuń” |
| Sprawa PSIRT | D `lista` | D `nowa` (walidacja e-mail) | D | D moment wiedzy z uzasadnieniem | D `zamknij` (decyzja, przegląd po fakcie) | - | K1: pozorne „Usuń” |
| Procedura | D 7 w bibliotece | B kopia własna | D diagram (http) | D Flow Builder (przygaszone dla PM) | B wycofaj wersję | - | W4, W5 |
| Agent projektu | D | D (w tabeli) | D | D model, limity | D usuń, wyłącz | D „Przywróć: …” | licznik (D15) |
| Powiązanie ML Studio | D | D | D | - | D + Cofnij | - | |
| Wpis czasu | D | D | D | D (komórka) | D „Usuń wiersz” | - | |
| Powiadomienie | D | - | D | D przeczytane | D archiwizuj | D „Przywróć do skrzynki” | |
| Usługa bezpieczeństwa | D | D kreator 4 kroki, instalacja, test | D | D `aktualizuj` (zgoda Security) | D `odinstaluj` (blokada jedynej instancji) | - | D13 |
| *Szansa (nowy)* | D tablica / lista | P „Utwórz w Sprzedaży” | D panel | P „Edytuj w Sprzedaży” | P „Oznacz jako przegraną” → Sprzedaż | B | dane Sprzedaży |
| *Oferta (nowy)* | D wersje v1-v2 | P „Nowa wersja w Sprzedaży” (toast) | D kalkulacja, porównanie | P „Edytuj w Sprzedaży” | - | - | |
| *Aktywność (nowy)* | D | D szybki wpis + Cofnij | D | D Przełóż, Wykonana | D okno usunięcia | P tylko Cofnij w toaście | |
| *Osoba (nowy)* | D Osoby 9 | D „Dodaj osobę” | D `osoba` | B brak „Edytuj” w menu osoby | D pseudonimizacja RODO z blokadą roli umownej | - | |
| *Koszt i faktura (nowy)* | D P33 | P Rozliczenia (toast) | D panel | P „Rozksięguj inaczej” (toast) | - | - | dane Rozliczeń |

Suma: **133 działa, 12 pozornych, 9 brak** (154 komórki). Siedem z dwunastu pozornych to świadome przekierowania do aplikacji bez ekranu: Sprzedaż (6) i Rozliczenia (1). Właściciel zobaczy jednak toast „nie ma ekranu w tym zestawie”.

---

## Funkcje obecnych Projektów (§12 i spis funkcji)

| Funkcja | Gdzie | Stan |
|---|---|---|
| Chat: strumień, kursor, trzy kropki | P18 `odpowiedz` | działa (kropki przed pierwszym tokenem, Stop zamiast Wyślij) |
| Chat: linia statusu etapu RAG, także po ostatnim tokenie | P18 | działa („Osadzanie zapytania (rag-embeddings)”, „Pisanie odpowiedzi (agent rag-odpowiedz)”, potem „Przypisy sprawdzone…”) |
| Chat: tok/s, średnia z n, sparkline, TTFT, podpowiedź | P18 | działa |
| Chat: przypisy po pliku, fragmenty, „streszczenie źródła”, podmiana tekstu | P18 `przypis` | działa |
| Chat: lista rozmów, nowa, zmiana nazwy, usunięcie, Stop, kopiuj, Enter / Shift+Enter, licznik 50% / 90% | P18 `historia`, `limit`, `usun` | działa; **brak informacji o 50 ostatnich wiadomościach (D16)**; **Chat tylko dla NextApp (W3)** |
| Dane: postęp z logiem faz, Anuluj, wznowienie śledzenia | P03 `przetwarzanie` | działa (`p03.js:264` „Wznowiono śledzenie…”) |
| Dane: ponowne przetworzenie, odświeżenie przyrostowe git, token ustaw / wyczyść | P03, P22 | działa |
| Dane: endpointy OpenAPI + CSV | P03 `openapi` | działa (48 endpointów, Eksport CSV) |
| Dane: Przeszukaj | P03 `szukaj` | działa |
| Dane: Graf (stan, akcje z kosztem, relacje i encje) | P03 `graf` | działa; liczby niespójne (W10) |
| Dane: pliki repozytorium (drzewo, podgląd, kopiuj ścieżkę, usuń z indeksu) | P03 `repo` | działa |
| Zadania: opis md, rodzic / epik, relacje, komentarze z @, czas w statusach, przekazanie, przeniesienie, archiwizacja, link | P05, P06 | częściowo: brak rodzica i relacji w P06 (D17); reszta działa |
| Zadania: media (wznawialny upload, schowek, galeria, wideo) | P06 `media` | działa |
| Zadania: świeżość indeksu, typy zadań, zajętość załączników | P05 pasek, P04 | działa (2,4 GB z 20 GB) |
| ML Studio: karta, otwórz, utwórz, podepnij, synchronizuj, odłącz, mapowanie | P26 | działa („Otwórz” to toast poza zestawem) |
| Członkowie: grupy, efektywne, funkcje, admin, wygaśnięcie, zaproszenia, przekazanie własności i pracy, katalog z macierzą | P04 `czlonkowie`, `zapros` (dziedziczeni: `?projekt=ec`) | działa |
| Ustawienia: nazwa, prefiks blokowany, opis, typy zadań, tagi, dziedziczenie z podglądem różnic | P04 `podstawowe`, `tagi`, `dziedziczenie` | działa |
| Ustawienia RAG (przepływy, model, rozumowanie, dwa przełączniki grafu z kosztem) | P04 `dane` | działa |
| Agenci: 7 funkcji z modelem | P25 | częściowo: 6 agentów; 4 funkcje generatorów przypadków odpadły razem ze starym menedżerem testów (decyzja właściciela); dla projektów innych niż NextApp jest pusty stan (W3) |
| Lista projektów: filtry, filtr funkcji, drzewo, liczniki, podprojekt, przenieś, zakończ / wznów z blokującymi, import | P02 | działa |
| Kreator: krok „zespół” z funkcjami i datą wygaśnięcia | P02 `nowy` | działa (W11) |
| Eksport i import | P04 `eksport`, P02 `import` | działa |
| Powiadomienia z deep linkami | P27 | działa (obiekty innych aplikacji tylko toastem) |
| Deep linki (projekt, moduł, zadanie, zdarzenie, komentarz) | `?projekt=`, `?comment=` (`p06.js:110`), `event=` (`pj.js:1474`) | działa |

Funkcje brakujące albo działające tylko pozornie:
- limit 50 wiadomości w Chacie;
- rodzic / epik i relacje w widoku zadania;
- Chat, Testy i Agenci poza NextApp (pusty stan).

---

## Spójność: fakty z próbki (DOM wszystkich scen)

| Fakt | Gdzie zgodny | Rozbieżność |
|---|---|---|
| SLA 1 / 1 / 1 / 10 / 13 | P05, P15, P13, P01 („wymagające uwagi 3”), P19 | po ponownym otwarciu zgłoszenia licznik się nie zmienia (D15) |
| Szansa Szpital 509 000 zł, 60%, ważona 305 400, zamknięcie 31.01.2027; v1 480 000 (12.11), v2 28.11 | P02, P30, P31 | - |
| Szansa Energetyka 220 000 zł/rok, kwalifikacja, 40%, ważona 88 000 | P30, P32, P34, P02 | - |
| Szansa Wodociągi 64 000 zł, 70% (ważona 44 800) | P08, P30 `?projekt=wo` | P14 umowa UM-2024-012 też „64 000 zł/rok”, a jako odnowienie wskazana migracja (D14) |
| UM-2025-031 01.04.2025-31.03.2028 Premium 24/7; UM-2024-012 do 31.01.2027; UM-2026-007 do 28.02.2029 | P14, P30, P34 | - |
| Kontakty umowy Energetyki (Grabowski techniczny, Pawlak eskalacyjny, SOC) | P14, P15 `nowe`, P32, P34 | - |
| Drzewo EN → WD, EC; WO → WM; SZ → SW; SB handlowy | P02, przełącznik, P04 (dziedziczeni), P05 `?projekt=en` (zadania z podprojektami) | - |
| Budżet WD 380 000 (koszt 236 000, marża 144 000), faktury 114 000 + 76 000 + 190 000 = 380 000; czas 735 h = 118 400 zł | P33, P14, P34 („Do zafakturowania 266 000”) | sumy się zgadzają (sprawdzone ręcznie) |
| Kamienie WD: 17.11, 08.12, 12.01.2027 | P02, P07, P14, P33 | faktura go-live 15.01.2027 (po kamieniu, poprawnie) |
| Dane NextApp 186 / 172 / 9 / 3 / 2 | P03, P04, P28 | P03 `graf`: 171 gotowe; fakty 59 032 wobec 59 800 (W10) |
| SBOM 412 / 38 / 374 | P08, P11 | P11 TentaFlow pokazuje te same liczby (W2) |
| Runda 2.5.0-rc.2 | P09 „68% · 144 z 211” | P08 „68% · 138 z 214 zdanych” (D7) |
| Wydania w toku: 2 | P13 licznik | lista 3, w tym TF opisane jako NextApp (W4) |

Przełączanie projektu (`projswitch.out`):
- Moduły Dane, Zadania, SLA, Umowa, Szanse, Oferty, Aktywności, Finanse i Ustawienia pokazują dane właściwego projektu dla EN, WD, EC, WO, WM, SZ, SW i SB (zadania EC-* i WD-*, szanse projektu, plik umowy projektu, oś z osobami firmy).
- Wyjątki:
  - P07 Roadmapa i P11 SBOM w TentaFlow (W1, W2);
  - Chat, Testy i Agenci tylko z pustym stanem (W3);
  - P24 Czas pracy pokazuje tydzień osoby ze wszystkich projektów, z dostępnym filtrem „Tylko EC” (tak może zostać).
- TentaFlow ma Zadania z GitHuba (TF-142, PR #88), Wydania 0.4, Bezpieczeństwo (0 High) i Zgodność CRA.

---

## Zasady i preferencje (SPEC 1-3, pamięć właściciela)

| Zasada | Wynik |
|---|---|
| Treść ≤ 100 px od góry | OK: 334 przebiegi, `.pj-body` zawsze na 100 px (P19 bez powłoki) |
| Brak okruszków, nagłówka projektu, drugiego rzędu filtrów | OK (pasek widoku zawsze jeden wiersz; P13 przy 1280 ma listę rozwijaną zamiast drugiego rzędu) |
| Jedna główna akcja | OK: żaden widok nie ma 2 widocznych `.btn-primary`. 14 widoków ma 0 (P04 sekcje, P17 webhooki, P21 edytor, P28 kosz), tak może zostać |
| Linki w nowej karcie | OK: 11 z 12 sprawdzonych linków w treści otwiera nową kartę. Przez własną nawigację działają tylko „Otwórz projekt” w panelu P02 i baner raportu w P15 (zmiana sceny) |
| Panele zwijane z pamięcią | OK: Ctrl+\, sidebar, stan po przeładowaniu zachowany; przyciski otwarcia na pasku kart (`side`, `ctx`) |
| Elementy pływające | OK: menu `… / 0.96` + `blur(18px) saturate(1.3)` |
| Przeładowanie | W13 (P01 PM, 1280×800) |
| Błędy konsoli | tylko P11 `?projekt=tentaflow` (W2); w 334 przebiegach scen domyślnie żadnych |
| Znak U+2014, `href="#"`, `console.log` | brak |

---

## Merytoryka i prawo

Potwierdzone, zgodne z `regulacje-cra-ssdlc-sbom.md`:
- **Daty CRA:** 11.06.2026, 11.09.2026, 11.12.2027; liczniki „od 175 dni”, „od 83 dni”, „za 373 dni” przeliczone dla 03.12.2026.
- **Art. 14 dla produktów sprzed 2027:** obowiązuje, bez zgłoszeń wstecz.
- **SEC-2026-014:** 24 h, 72 h oraz 14 dni od środka łagodzącego (WAF 02.12 18:30 → 16.12 18:30).
- **INC-2026-003:**
  - 24 h: 16 h 45 min;
  - 72 h;
  - raport 1 miesiąc od 16.10 14:30, wysłany 12.11 (4 dni przed terminem);
  - art. 14 ust. 4 lit. a/b/c i ust. 5 lit. b.
- **Okres wsparcia:** 2.5 do 31.12.2031 (≥ 5 lat od 15.12.2026). Wytyczne pkt 126: 5 lat to zabezpieczenie, nie wartość domyślna. Art. 13 ust. 10 opisany poprawnie: łatanie tylko najnowszej wersji, gdy przejście jest bezpłatne (pkt 130).
- **Art. 13 ust. 8, 9 i 19** w oknie nowej linii.
- **Klasy i moduły oceny:**
  - kl. I pkt 6 i 7 (zarządzanie siecią, SIEM) jako pytania dla TF;
  - NextApp z oceną „do potwierdzenia”;
  - moduł A / B+C / H z warunkiem „substantial”;
  - normy EN 40000 oznaczone jako źródło wtórne.
- **SBOM i VEX:** CycloneDX 1.6/1.7, SPDX 3.0.1, BSI TR-03183-2 v2.1, CISA 2026; VEX osobno (CycloneDX / CSAF).
- **Licencje:**
  - `LicenseRef-OPC-RCL-1.00`, QuestPDF Community i ImageSharp Split jako „do sprawdzenia”;
  - opengrep-rules jako „LGPL-2.1 z Commons Clause (bez prawa sprzedaży)”;
  - Semgrep Rules License v1.0 (poprzednie K1 naprawione).
- **GitHub i GitLab:** tylko kod, zdarzenia, stan PR/MR i CI; SBOM i skany własne (P17, P20, P22).

Do poprawy: W9 (CRA dla wydań sprzed 11.12.2027), D18 (logika 72 h w SRP), D13 (fikcyjna wersja trivy 0.77.1).

WebSearch nie był użyty. Twierdzenia porównano z zestawieniem z 03.12.2026, które cytuje teksty źródłowe.

---

## Pokrycie wymagań właściciela

| Wymaganie | Stan |
|---|---|
| Zadania z GitHub i GitLab | jest: P05 NextApp (GitLab, MR !481) i TentaFlow Kanban (TF-142, PR #88); P22 obu dostawców |
| SBOM, SSDLC, CRA | jest: P11, P16 (4 widoki + TF), P12, P08 fazy; usterki W2, W9 |
| Roadmapa produktu | jest dla NextApp i wdrożenia; dla TentaFlow pokazuje NextApp (W1) |
| 7 procedur BPMN z terminami w P13 z diagramem | 7 rysunków w bibliotece (przez http), legenda terminów; lista instancji Akceptacji budżetu pusta (W4); brak kopii i wycofania (W5) |
| SLA z konkretnym klientem | jest: P14 Premium 24/7, P15 pulpit, EC-118, raport listopada, P24 rozliczenie |
| Widoki testera, programisty, PM | jest: P01 (6 ról), P09, P06, P23 |
| CRM z podziałem na aplikacje, moduły projektu i platformę | jest: Kontakty P34 (platforma), Szanse, Oferty, Aktywności i Finanse (moduły projektu z danymi Sprzedaży i Rozliczeń), Umowy i SLA (organizacja), Skrzynka P27 (platforma). Zapis w Sprzedaży i Rozliczeniach tylko toastem |
| Projekt jednocześnie handlowy i wytwórczy | jest: Energetyka Centrum ma Szanse, Aktywności i Umowę oraz podprojekty Wdrożenie i Utrzymanie; SB przechodzi w realizację przez „Przekaż do realizacji” (P30 `przekaz`) |

---

## Stan ustaleń poprzedniego przeglądu (`przeglad-mockupow-fala1.md`)

- **Naprawione:**
  - K1, K2;
  - W1-W2, W4-W12, W14, W15, W17-W20;
  - D1, D2, D3 (brak dat w formacie US), D6, D8, D10, D11, D12 („operator klienta”), D16, D17, D19, D20.
- **Częściowo:**
  - K3 (P10 i P08 TF poprawne; P11 TF nadal ma KPI NextApp i błąd: W2);
  - W3 (D8);
  - W13 (2 linie jeszcze nawigują);
  - W16 (W13);
  - D4 (D10);
  - D7 (D3).
- **Nienaprawione:** D9 (D18).
- **Nie sprawdzane w tym przebiegu:** D5 (funkcje AK/KD w `data.js`), D13-D15 (pokryte przez W13).

---

## Pliki przeglądu

`/private/tmp/claude-501/-Users-critix-repos-rust/60708f1e-9d49-4157-8dd8-d0bfddc869dc/scratchpad/review2/`:
- skrypty: `probe.cjs` (+ `s_*.json`), `layout.cjs`, `domdump.cjs`, `projswitch.cjs`, `linkcheck2.cjs`, `panels.cjs`;
- wyniki: `layout.json`, `dom.json`, `projswitch.out`, `consistency.out`, `many.out`, `crm.out`, `s12.out`, `legal.out`;
- zrzuty: `shots/`, `x_*.png`.
