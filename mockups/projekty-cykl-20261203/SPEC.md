# Projekty - cykl życia oprogramowania i praca z klientami (mockupy 2026-12-03) - kontrakt budowy

Nowy projekt modułu Projekty według `docs/PROJEKTY_ZALOZENIA.md` (wiąże) i analizy
`docs/PROJEKTY_ANALIZA_20261203.md`. Stary zestaw `mockups/projekty-praca-20260929/` zostaje bez zmian.
Kontrakt wizualny i szkielet są te same co w Notatkach 2.0 (`mockups/notatki-20261202/SPEC.md`):
cały ekran pracuje, panele zwijane i zapamiętane, elementy pływające czytelne.

## 1. Zasady zestawu

1. **Cały ekran pracuje.** Bez ramek, marginesów zewnętrznych i przewijania strony. Przewijają się
   tylko panele i tabele. Treść zaczyna się najpóźniej 100 px od góry okna (pasek kart + pasek widoku).
2. **Dwa poziomy nawigacji nad treścią:** panel projektu (lewy) i pasek widoku. Nie ma nagłówka
   projektu, okruszków, drugiego paska zakładek ani drugiego rzędu filtrów.
3. **Szczegóły obok, nie zamiast.** Klik w wiersz albo kartę otwiera panel kontekstu z prawej; lista
   zostaje. „Otwórz w karcie” daje pełny widok w nowej karcie górnego paska.
4. **Spokój:** jedna główna akcja na widok, stopniowe ujawnianie (szczegóły w panelu, w rozwinięciu,
   po najechaniu), ważne liczby duże, reszta 12-13 px w `--text-2/3`. Ekran w stanie domyślnym pokazuje
   to, co potrzebne do decyzji, a reszta jest jedno kliknięcie dalej.
5. **Nic, co dzieje się tylko na ekranie, nie czeka.** Zaznaczenie, filtr, panel, karta, menu: reakcja
   w tej samej klatce, bez kręciołków. Scenariusze rozłożone w czasie tylko tam, gdzie pokazują postęp
   (przetwarzanie danych, zegary).
6. **Jedna prawda o liczbach.** Każda liczba z historii (sekcja 5), która pojawia się na więcej niż
   jednym ekranie, pochodzi z `shared/data.js` przez `data-bind` (sekcja 4). Ekrany nie wpisują tych
   liczb ręcznie.
7. **Linki otwierają nową kartę** (zadanie, sprawa, element danych, PR/MR). Klik w wiersz listy
   otwiera panel kontekstu.
8. **Każdy element, który da się zmienić, ma „⋯”** z menu: Edytuj, Przypisz, Przekaż z komentarzem,
   Przenieś, Archiwizuj/Usuń (toast z „Cofnij”). Każde „⋯” i każdy przycisk coś robi: menu, okno,
   toast, nowa karta albo zmiana stanu. Martwych przycisków i `href="#"` nie ma.

## 2. Pliki

```
mockups/projekty-cykl-20261203/
  SPEC.md                    <- ten plik
  index.html                 <- spis ekranów i scen
  procesy/                   <- procedury BPMN (.bpmn), rysunki (.svg), render.cjs, README.md
  shared/styles.css          <- DOSŁOWNA kopia mockups/notatki-20261202/shared/styles.css - NIE EDYTOWAĆ
  shared/sprite.js           <- ikony: kopia z Notatek + ikony Projektów
  shared/pj.css              <- powłoka i komponenty wspólne
  shared/pj.js               <- zachowanie wspólne (window.PJ)
  shared/data.js             <- dane historii (window.PJ_DATA) - jedyne źródło liczb
  shared/pXX.css, pXX.js     <- style i skrypty JEDNEGO ekranu (tylko gdy potrzebne)
  p01-moja-praca.html ... p20-uslugi-bezpieczenstwa.html
```

Wersjonowanie `?v=N` jak w Notatkach, ta sama wersja we wszystkich plikach HTML. Skrypty klasyczne
bez zależności zewnętrznych; mockup działa z `file://`. Bez `console.log`. Teksty po polsku.
Znak U+2014 zakazany wszędzie (także w komentarzach) - zwykły myślnik.

**Pliki `shared/pj.css`, `shared/pj.js`, `shared/data.js`, `shared/sprite.js` należą do koordynatora.**
Ekran, który potrzebuje czegoś wspólnego, zgłasza to w raporcie, a do tego czasu trzyma kod
w `shared/pXX.*`. Danych historii nie duplikuje: czyta z `PJ_DATA`.

## 3. Szkielet ekranu i układ

```html
<body class="pj-page">
<script src="shared/sprite.js?v=1"></script>
<section class="screen">
  <div class="screen-header"> <span class="num">P01</span><h2>Moja praca</h2>
    <div class="desc">Jedno zdanie.</div> <!-- przełączniki scen mockupu --> </div>
  <div class="screen-frame"><div class="app" data-nt-nav="expanded">
    <aside class="sidebar">… sidebar TentaFlow jak w Notatkach N01, aktywna pozycja „Projekty” …</aside>
    <main class="main">
      <div class="pj-shell" data-side="open" data-ctx="open" data-view="…">
        <aside class="pj-side">… panel projektu …</aside>
        <section class="pj-work">
          <div class="pj-tabs">… karty + lupa + „Nowe” + przycisk kontekstu …</div>
          <div class="pj-toolbar">… przełącznik widoku, chipy filtrów, szukaj, główna akcja …</div>
          <div class="pj-body">… treść widoku …</div>
        </section>
        <aside class="pj-ctx">… panel kontekstu …</aside>
      </div>
    </main>
  </div></div>
</section>
<script src="shared/data.js?v=1"></script>
<script src="shared/pj.js?v=1"></script>
</body>
```

```
| sidebar TentaFlow 240/56 | panel projektu 264 | praca 1fr | kontekst 380 |
```

- **Sidebar TentaFlow**: jak w Notatkach (zwijany do 56 px przyciskiem przy logo, klucz
  `tentaflow.sidebar`). Pozycja „Projekty” aktywna, „Notatki” obok.
- **Panel projektu** `.pj-side`:
  - u góry przełącznik projektu (ikona typu, nazwa, typ i klient drobno, strzałka). Otwiera popover:
    szukaj, ulubione, ostatnie, drzewo projektów pogrupowane po typie, „Wszystkie projekty”;
  - sekcje zwijane:
    - **Dla mnie**: Moja praca, Skrzynka;
    - **nazwa projektu**: włączone moduły z licznikami;
    - **Organizacja**: Projekty, Klienci i umowy, SLA, PSIRT, Procedury, Integracje;
  - na dole „Ustawienia projektu”;
  - przycisk zwijania w nagłówku panelu (`panel-left`, Ctrl+\).
- **Górny pasek** `.pj-tabs` ma od lewej:
  - przycisk panelu projektu (tylko gdy zwinięty),
  - karty (ikona + tytuł + zamknij; aktywna zapamiętana),
  - lupę (paleta Ctrl+K: przejdź do projektu, modułu, zadania po kluczu, klienta, komendy),
  - „+ Nowe” (menu: zadanie, zgłoszenie klienta, element danych, sprawa PSIRT, projekt),
  - przycisk panelu kontekstu (tylko gdy zwinięty).
- **Pasek widoku** `.pj-toolbar` to jeden wiersz:
  - przełącznik widoku `segmented` (jeśli widok ma warianty),
  - chipy filtrów (aktywny filtr ma krzyżyk; „+ Filtr” otwiera menu z pozostałymi),
  - pole szukania w widoku,
  - odstęp,
  - główna akcja (`btn-primary`, jedna).
- **Panel kontekstu** `.pj-ctx`:
  - nagłówek (typ, klucz, tytuł, „Otwórz w karcie”, „⋯”, zwiń `panel-right` Ctrl+Shift+\),
  - zakładki elementu,
  - treść przewijana,
  - pusty stan „Zaznacz wiersz, żeby zobaczyć szczegóły”.
- Uchwyty szerokości obu paneli (przeciąganie, dwuklik = domyślna), zapis w `localStorage`:
  `pj.widths` `{side, ctx}`, `pj.ui.<ekran>` `{side, ctx, tabs, active, filters, ctxTab}`,
  `tentaflow.sidebar`.
- „Przywróć układ” (menu „⋯” w panelu projektu i `?reset=1`) czyści wszystko.
- **Progi** (container queries na `.screen-frame`):
  - poniżej 1360 px kontekst startuje zwinięty i otwiera się jako nakładka z prawej;
  - poniżej 1100 px sidebar TentaFlow jest szufladą;
  - poniżej 900 px panel projektu jest szufladą.
  Ekrany P01-P18 muszą wyglądać dobrze w 1600 × 1000, 1440 × 900 i 1280 × 800 i nie łamać się przy
  1024. Telefon jest osobnym ekranem P19.
- **Elementy pływające** (menu, popovery, karta podglądu, paleta, podpowiedzi, toasty, okna) mają
  jedną powierzchnię `.pj-float` = tokeny `--nt-float-*` z Notatek (około 96% krycia, rozmycie 18 px,
  ramka, duży cień).
- **Ruch**: tylko `opacity`, `transform`, kolor. Czasy 120 / 200 / 300 ms. Okno `scale(.97)->1`.
  Liczby KPI mogą liczyć się od zera przy wejściu (`data-count`, wartość końcowa w HTML).
  `prefers-reduced-motion` wyłącza wszystko.

## 4. Komponenty i zachowanie wspólne (`shared/pj.css`, `shared/pj.js`)

| Co | Jak |
|---|---|
| Panele, karty, paleta, menu, toasty | wzorem `notatki.js` (`window.PJ`): `PJ.toast(text, {undo})`, `PJ.menu(btn, items)`, `PJ.window(id)`, `PJ.openTab({id, icon, title, href})`, `PJ.ctx(html|node, {title})`, `PJ.palette()` |
| `data-bind="ścieżka"` | `pj.js` wpisuje wartość z `PJ_DATA.facts` (np. `data-bind="sla.atRisk"`); tekst w HTML = wartość końcowa, więc bez JS też jest poprawnie |
| Tabela `.pj-table` | lepki nagłówek, sortowanie po kolumnie, zaznaczanie checkboxem z paskiem akcji zbiorczych, wiersz aktywny podświetlony, klawisze góra/dół + Enter, wirtualizacja dla > 200 wierszy, stopka podsumowania `.pj-table-foot` |
| Komórka dwuwierszowa | `.cell-title` + `.cell-sub` (klucz, skąd) |
| Karta podglądu po najechaniu | `[data-peek="…"]` po 300 ms pokazuje `.pj-float` z treścią z `PJ_DATA` (streszczenie elementu, zadanie, osoba) |
| Zegar | `.pj-clock` pierścień z `--v` (0-1): zielony > 50% pozostało, bursztyn < 50%, czerwony < 10% lub po terminie (puls), szary przerywany = pauza; podpis „zostało 1 h 12 min rob.” albo „po terminie 3 h” |
| Pasek procedury | `.pj-proc` krok po kroku: przebyte (ptaszek), bieżący (osoba lub agent + termin), następne (szare); klik otwiera diagram |
| Diagram procedury | wstawia `procesy/<id>.svg` inline; `PJ.procHighlight(svgRoot, stepId, {deadline})` podświetla bieżący krok po `data-id` |
| Chipy stanów | `.st` z modyfikatorami: `ok`, `warn`, `bad`, `info`, `muted`, `agent`, `conf` (kłódka poufne) |
| Typ zadania | funkcjonalność indygo, błąd czerwony, techniczne szary, bezpieczeństwo różowy, zgłoszenie klienta morski-niebieski `--k-client`, epik fiolet |
| Agent | kolor morski `--agent`, ikona robota, podpis z modelem; nigdy nie udaje człowieka |
| Osoba | awatar z inicjałami w kolorze `av-1..8`; najechanie: karta osoby (funkcje, obciążenie, nieobecność) |
| Przygaszone akcje | akcja niedostępna dla funkcji użytkownika jest przygaszona z podpowiedzią („Wymaga funkcji Release Manager”) |
| Okna | `.window-backdrop` + `.window` jako ostatnie dziecko `.app`; Esc zamyka wierzchnią warstwę |

## 5. Wspólna historia (dokładnie te nazwy i liczby)

**DZIŚ = czwartek 03.12.2026, 10:30, Europe/Warsaw.** Organizacja **Solutio sp. z o.o.** Dwa produkty: **Solutio (NextApp)** - DCIM, zarządzanie nieruchomościami i BMS (monitorowanie i sterowanie urządzeniami przez Modbus, BACnet, SNMP; bez własnych urządzeń), w tekście krótko „NextApp”; **TentaFlow** - platforma AI (przepływy, modele, agenci, mesh), instalowana u klienta
Zalogowana domyślnie: **Anna Kowalska (AK, av-1), PM**. Daty `03.12`, godziny `10:30`, czasy
„2 dni rob.”, „3 h 20 min”.

**Ludzie:**

| Osoba | Inicjały, kolor | Funkcja |
|---|---|---|
| Anna Kowalska | AK, av-1 | PM |
| Marek Nowak | MN, av-2 | Developer |
| Piotr Zieliński | PZ, av-3 | Developer (główny dev: Import OPC) |
| Ewa Wiśniewska | EW, av-4 | Tester |
| Tomasz Lewandowski | TL, av-5 | Designer |
| Karolina Dąbrowska | KD, av-6 | Release Manager |
| Jan Wójcik | JW, av-7 | DevOps |
| Joanna Mazur | JM, av-8 | Security / PSO |
| Robert Krawczyk | RK, av-5 | Koordynator zgłoszeń |
| Krzysztof Wróbel | KW, av-3 | Handlowiec (Sprzedaż) |
| Paweł Szymański | PS, av-2 | Developer (zastępca) |
| Magdalena Kamińska | MK, av-8 | Dyrektor Działu Realizacji |

**Agenci:** Agent testujący (lokalny `qwen3-coder`), Agent security (lokalny), Agent review, Agent
programista, Agent eksplorator.

**Firmy klientów (Kontakty, core) i umowy (usługa Umów, core):** klient to firma z Kontaktów z aktywną
umową (założenia §7.1, §22). Osoby kontaktowe to osoby z Kontaktów przypięte do umowy z rolą umowną.
- **Energetyka Centrum S.A.** (`company:energetyka`): umowa UM-2025-031 typu mieszanego (część serwisowa
  „Premium 24/7” + część wdrożeniowa z Aneksu 2: wdrożenie DCIM). Kontakty umowy: techniczny Tomasz
  Grabowski, eskalacyjny Agnieszka Pawlak, bezpieczeństwa SOC Energetyka (`soc@energetyka-centrum.pl`).
- **Wodociągi Miejskie sp. z o.o.** (`company:wodociagi`): UM-2024-012 serwisowa „Standard 8x5”.
- **Szpital Wojewódzki im. Kopernika** (`company:szpital`): UM-2026-007 serwisowa „Standard 8x5”
  z zobowiązaniem „poprawka podatności krytycznej w 72 h”.

**Sprzedaż (dane aplikacji Sprzedaż, pokazywane w modułach Szanse i Oferty):** handlowiec **Krzysztof
Wróbel (KW, av-3, funkcja Handlowiec)**.
- Szansa **„Szpital - moduł BMS 2027”** (etap: oferta, wartość 509 000 zł = oferta v2, wcześniej 480 000 zł z v1, prawdopodobieństwo 60%,
  zamknięcie planowane 31.01.2027), oferta v1 (12.11) i v2 (28.11, czeka na akceptację budżetu: MK),
  w projekcie handlowym „Szpital - rozbudowa o moduł BMS 2027”.
- Szansa **„Energetyka - odnowienie UM-2025-031”** (etap: kwalifikacja, sygnał 90 dni przed końcem
  części wdrożeniowej; wartość 220 000 zł/rok) w projekcie klienta Energetyka Centrum.
- Szansa **„Wodociągi - migracja 2.3 → 2.4”** (etap: oferta, 64 000 zł, wynika z końca wsparcia linii
  2.3) w projekcie klienta Wodociągi.

**Działy (struktura organizacyjna):**
- Dział Sprzedaży (KW, kierownik MK pełni nadzór);
- Dział Realizacji (dyrektor MK; AK, RK, JW);
- Dział Rozwoju Produktu (MN, PZ, PS, EW, TL, KD);
- Zespół Bezpieczeństwa (JM).

**Projekty i szablony** (decyzja właściciela 2026-12-05: nie ma rodzajów projektów. Szablon ustawia
moduły, wymagane role i macierz uprawnień i zostaje jako etykieta. Klient to pole drugorzędne.
Podprojekty zakłada się według procedur organizacji):

| Projekt | Szablon | Klucz | Klient | Szczegóły |
|---|---|---|---|---|
| NextApp | Rozwój produktu | NA | - | GitLab `gitlab.solutio.pl/dcim/nextapp`, Scrum, Sprint 49 (pn 23.11 - pt 04.12, dziś dzień 9 z 10), Sprint 50 (pn 07.12 - pt 18.12); dział: Rozwój Produktu; PM AK |
| TentaFlow | Rozwój produktu | TF | - | GitHub `github.com/tentaflow/tentaflow`, Kanban, linia 0.4 (wydanie `0.4.0-beta.2`, kanał beta) |
| Energetyka - DCIM | Handlowy | EN | Energetyka Centrum (UM-2025-031) | szansa odnowienia; opiekun handlowy KW, PM AK; działy: Sprzedaż, Realizacja |
| ↳ Realizacja - wdrożenie DCIM | Realizacja | WD | (z rodzica) | go-live 12.01.2027, wymaga NextApp 2.5.0; dział: Realizacja |
| ↳ Utrzymanie NextApp | Utrzymanie | EC | (z rodzica) | zgłoszenia EC-*, plan SLA z umowy; koordynator RK |
| Wodociągi - NextApp | Handlowy | WO | Wodociągi Miejskie (UM-2024-012) | szansa migracji 2.3 → 2.4 |
| ↳ Utrzymanie NextApp | Utrzymanie | WM | (z rodzica) | zgłoszenia WM-* |
| Szpital - NextApp | Handlowy | SZ | Szpital Wojewódzki (UM-2026-007) | |
| ↳ Utrzymanie NextApp | Utrzymanie | SW | (z rodzica) | zgłoszenia SW-* |
| Szpital - moduł BMS 2027 | Handlowy | SB | Szpital Wojewódzki | szansa „Szpital - moduł BMS 2027”, oferty v1-v2; po wygranej w TYM projekcie powstanie podprojekt z szablonu Realizacja (scena „Przekaż do realizacji”) |
| Prognozy zużycia energii | R&D | RD | - | lider PZ, dział Rozwoju Produktu; Repozytoria, Roadmapa |
| Przetargi 2026 | Dokumenty i chat | - | - | 64 elementy danych; udostępniony: Dział Sprzedaży (Współpraca), MK (Zarządzanie) |
| Detekcja anomalii zasilania | ML | - | - | ML Studio włączone |

Identyfikatory projektów w danych zostają bez zmian (`en`, `wd`, `ec`, `wo`, `wm`, `sz`, `sw`, `sb`
itd.). Zmieniają się nazwy, pole `type` przechodzi na `template`, a do danych dochodzą `rd` i działy.

**NextApp: linie wsparcia i wydania**

| Linia | Wydania | Stan | Wsparcie do |
|---|---|---|---|
| 2.3 | 2.3.9, w toku 2.3.10 (bezpieczeństwa) | koniec wsparcia za 28 dni | 31.12.2026 |
| 2.4 | 2.4.3 bieżące, 2.4.4 łatkowe planowane 10.12 | wspierana | 30.06.2029 |
| 2.5 | 2.5.0 w stabilizacji, kandydat `2.5.0-rc.2`, środowisko `test-2.5.0-rc2`, wydanie planowane 15.12 | stabilizacja | 31.12.2031 (5 lat od wydania linii, art. 13 ust. 8) |

Moduły NextApp: Uprawnienia i hasła, OMS / Widok szafy, Import OPC, Procedury zmiany, Integracja SDP,
Dashboard EMI, API raportów.

**Instalacje u klientów:**
- Energetyka: produkcja 2.4.3, test 2.5.0-rc.2.
- Wodociągi: produkcja 2.3.9.
- Szpital: produkcja 2.4.3.

**Zadania NextApp:**

| Klucz | Typ | Tytuł | Kto | Krok procedury |
|---|---|---|---|---|
| NA-231 | błąd, krytyczny | Import OPC zawiesza się przy arkuszu > 100 tys. wierszy | PZ | Code review (MR !481, pipeline zielony, review MN) |
| NA-228 | funkcjonalność | Nakładka Góra szafy - kafelki mocy | MN | Testy, 2/3 werdyktów |
| NA-226 | funkcjonalność | Nowy widok struktury przełożonych | TL | Projekt UI |
| NA-224 | błąd, istotny | Zegar SLA nie pauzuje w statusie Czeka na informacje | Agent programista | Code review, MR !482 |
| NA-220 | techniczne | Aktualizacja jQuery 3.7.0 → 3.7.1 | MN | Do zrobienia; zamyka F-1039 |
| NA-219 | bezpieczeństwo, poufne | Poprawka SEC-2026-014 | PS | backport per linia |
| NA-215 | błąd, mało istotny | Literówka w oknie Procedury zmiany | - | Do zrobienia |
| NA-233 | błąd | Błąd 500 po dwukrotnym kliknięciu Zapisz w Ustawieniach systemowych | Agent eksplorator | Do weryfikacji, 3 wystąpienia |
| NA-235 | funkcjonalność | Eksport raportu SLA do PDF | - | Backlog; zobowiązanie wobec Energetyki do 31.03.2027 |

NA-231 szczegóły:
- dotyka linii 2.3, 2.4 i 2.5;
- backport: 2.5 scalone, 2.4 w review (MR !481), 2.3 do zrobienia;
- gałąź `NA-231-opc-import-batch`;
- termin wewnętrzny pt 04.12;
- rozwiązuje zgłoszenia EC-118 i WM-42;
- priorytet P2 (najwyższy z powiązanych zgłoszeń);
- poprawka trafi do 2.4.4 (10.12) i 2.5.0.

**Zgłoszenia klientów (stan na 10:30):**

| Klucz | Klient | P | Tytuł | Stan zegarów |
|---|---|---|---|---|
| EC-121 | Energetyka | P1 | Brak odczytów EMI z serwerowni B | zgłoszone dziś 09:58; reakcja dotrzymana 10:11 (RK); obejście do 13:58 (24/7), zużyte 13%, **w terminie** (nie zagrożone - próg ostrzeżenia to 75%); krok: Diagnoza (PZ) |
| EC-118 | Energetyka | P2 | Import danych z OPC nie kończy się przy dużych arkuszach | zgłoszone 01.12 08:50; reakcja dotrzymana (14 min); obejście dostarczone 01.12 15:20 (import w paczkach po 50 tys.); rozwiązanie do 08.12 08:50 (5 dni rob. po 10 h, pn-pt 8-18), zużyte 43% (21 h 40 min z 50 h), zostało 2 dni 8 h 20 min rob.; **zagrożone**: rozwiązuje NA-231 w 2.4.4 planowanym na 10.12, czyli po terminie |
| EC-119 | Energetyka | P3 | Raport zmian w szafach pomija przeniesienia | **pauza** od 02.12 14:00, „czeka na klienta: logi z serwera aplikacji”, strona klient; termin rozwiązania wstrzymany, po wznowieniu liczony z kalendarza (24-26.12 i 31.12 popołudnie wolne) |
| WM-40 | Wodociągi | P2 | Raport EMI pokazuje złe jednostki | **przekroczone** o 3 h rob. (rozwiązanie do śr 02.12 15:30, plan Standard pn-pt 8-16: 30 min 02.12 + 2 h 30 min 03.12) |
| WM-42 | Wodociągi | P2 | Import OPC przerywa się bez komunikatu | zgłoszone 01.12 13:10; rozwiązanie do 15.12 13:10 (10 dni rob. po 8 h), zużyte 17% (z kalendarza); rozwiązuje NA-231 w wydaniu 2.3.10 (11.12) - w terminie |
| SW-17 | Szpital | P3 | Brak polskich znaków w eksporcie CSV | w terminie |

Reguła: **zagrożone** = zostało mniej niż 25% czasu celu ALBO prognoza przekroczenia (poprawka zaplanowana po terminie). Pulpit SLA: zagrożone 1 (EC-118), przekroczone 1 (WM-40), w pauzie 1 (EC-119), w terminie 10 (w tym EC-121 P1 wyróżnione jako P1),
razem otwartych 13.

**Plan SLA „Premium 24/7”** (Energetyka):

| P | Reakcja | Obejście | Rozwiązanie | Godziny |
|---|---|---|---|---|
| P1 | 30 min | 4 h | 2 dni rob. | 24/7 (rozwiązanie w dniach rob.) |
| P2 | 2 h | 1 dzień rob. | 5 dni rob. | pn-pt 8-18, kalendarz PL |
| P3 | 8 h rob. | - | 20 dni rob. | pn-pt 8-18 |
| P4 | 2 dni rob. | - | następne wydanie | pn-pt 8-18 |

Plan „Premium 24/7” ma też:
- cel umowny: 95% zgłoszeń P1-P2 w terminie w miesiącu;
- kredyt: 5% opłaty miesięcznej za miesiąc poniżej celu, maksymalnie 20%;
- dozwolone pauzy: czeka na klienta, brak dostępu po stronie klienta, okno serwisowe klienta.

**Plan „Standard 8x5”** (Wodociągi, Szpital):

| P | Reakcja | Obejście | Rozwiązanie |
|---|---|---|---|
| P1 | 2 h rob. | 1 dzień rob. | 5 dni rob. |
| P2 | 4 h rob. | 3 dni rob. | 10 dni rob. |
| P3 | 1 dzień rob. | - | 30 dni rob. |
| P4 | 3 dni rob. | - | następne wydanie |

**Raport SLA Energetyka, listopad 2026:**
- 23 zgłoszenia (P1 2, P2 7, P3 11, P4 3);
- P1-P2 w terminie 8 z 9 (88,9%), czyli poniżej celu 95%;
- przekroczone EC-104: rozwiązanie +6 h, pauza „okno serwisowe” odrzucona, bo opóźnienie było po
  naszej stronie;
- kredyt 5%.

**Bezpieczeństwo NextApp (otwarte znaleziska: 7 - Critical 0, High 2, Medium 4, Low 1)**

| Klucz | Znalezisko | Źródło | Ważność | Stan |
|---|---|---|---|---|
| SEC-2026-014 | Obejście autoryzacji w API eksportu raportów (CVE-2026-50114, zarezerwowany) | zgłoszenie SOC Energetyka | High, CVSS 8.1, **aktywnie wykorzystywana** | sprawa PSIRT, poufna |
| F-1042 | Odczyt poza buforem w libxml2 2.12.6 (obraz bazowy) | Trivy | High, CVSS 7.5, EPSS 0,4%, nie w KEV | propozycja VEX agenta: `not_affected` - `vulnerable_code_not_in_execute_path`, czeka na decyzję JM |
| F-1039 | XSS w jQuery 3.7.0 | OSV | Medium | `affected`, poprawka NA-220 |
| F-1036 | Newtonsoft.Json 12.0.3 - głębokie zagnieżdżenie | OSV | Medium | propozycja VEX `not_affected` - `inline_mitigations_already_exist` (limit MaxDepth) |
| F-1044 | Token testowy w `appsettings.Development.json` | skan sekretów | Medium | token unieważniony, czeka na usunięcie z historii |
| F-1040 | Brak nagłówka Permissions-Policy | DAST (ZAP) | Medium | do zrobienia |
| F-1031 | Ujawnienie wersji serwera w nagłówku | DAST | Low | wyjątek do pt 29.01.2027 |

Bramka bezpieczeństwa 2.5.0 **czeka**: 1 High bez decyzji (F-1042). To samo na każdym ekranie.

**Sprawa PSIRT SEC-2026-014** (poufna, prowadzi JM):
- powzięcie wiedzy: 02.12 09:40;
- wczesne ostrzeżenie: termin 03.12 09:40, wysłane 02.12 16:05 przez platformę ENISA, potwierdzenie
  `SRP-26-PL-00871`;
- zgłoszenie: termin 05.12 09:40 (zostało 47 h 10 min);
- środek zaradczy (reguła WAF dla klientów) udostępniony 02.12 18:30, więc raport końcowy do 16.12 18:30;
- linie: 2.5 poprawka scalona (w 2.5.0), 2.4 w testach (2.4.4), 2.3 w toku (2.3.10);
- klienci do powiadomienia (z instalacji): Energetyka (2.4.3), Szpital (2.4.3), Wodociągi (2.3.9);
- TentaFlow: VEX `not_affected` - `component_not_present`;
- koordynator: CSIRT NASK (CERT Polska).

**SBOM 2.5.0-rc.2:**
- 412 komponentów (38 bezpośrednich, 374 przechodnich);
- licencje: MIT 61%, Apache-2.0 22%, BSD 9%, inne 8%, 7 do sprawdzenia (polityka licencji organizacji: m.in. LGPL-2.1, QuestPDF Community, ImageSharp Split License, `LicenseRef-OPC-RCL-1.00`, nieznana);
- względem 2.4.3: +14, -6, zmienionych 23;
- formaty: CycloneDX 1.6 JSON (1.7 do wyboru), SPDX 3.0.1 JSON; SHA-512 i licencja SPDX przy każdym komponencie; VEX jako osobny dokument (CycloneDX VEX i CSAF VEX), bo SBOM według BSI TR-03183-2 nie zawiera podatności;
- podpis cosign i provenance SLSA.

**Dane NextApp:** 186 elementów, w tym 172 gotowe, 9 w toku, 3 błędy, 2 pominięte; razem 1,4 GB.
Przykładowe wiersze:
- „Specyfikacja funkcjonalna NextApp 2.5.pdf” (184 str.);
- repozytorium `gitlab.solutio.pl/dcim/nextapp` (3 412 plików, `main @ a3f9c1e`, synchronizacja 10:05);
- `openapi.yaml` (48 endpointów);
- strona `docs.nextapp.solutio.pl` (34 strony, przetwarzanie 60%);
- „Przegląd architektury 28.11.m4a” (52 min, transkrypcja);
- „Model zagrożeń - API raportów” (notatka, poufne);
- „Wymagania bezpieczeństwa ASVS L2.xlsx”;
- „Raport pentestu 2.4 - SecureLab.pdf” (poufne);
- `schemat-szafy.dwg` (pominięte, rysunek bez tekstu);
- 12 plików „z archiwum dokumentacja-2023.zip”.

**Roadmapa NextApp:**
- tematy: Pomiary i energia, Integracje, Bezpieczeństwo i zgodność, Wydajność;
- Teraz (2.5, Q4 2026): kafelki mocy NA-228, wydajność importu OPC, zgodność CRA;
- Następnie (2.6, Q1 2027):
  - eksport raportu SLA do PDF (obiecane Energetyce do 31.03.2027),
  - SSO Entra ID (obiecane Szpitalowi do pt 26.02.2027),
  - integracja SDP v2;
- Później: prognozy zużycia energii (ML), aplikacja mobilna.

**Wdrożenie DCIM - Energetyka:**
- strumienie: Infrastruktura, Migracja danych, Integracje, Szkolenia, Odbiory;
- kamienie milowe: Odbiór środowiska testowego 17.11 (dotrzymany), Szkolenia administratorów 08.12,
  Go-live 12.01.2027;
- Migracja danych opóźniona o 3 dni rob. (przyczyna: klient, brak dostępu do bazy źródłowej);
- zależność: NextApp 2.5.0 (15.12).

**Zgodność CRA NextApp:**
- kategoria: produkt domyślny (procedura: moduł A, kontrola wewnętrzna), uzasadnienie, przegląd 14.11;
- okres wsparcia: 5 lat od wydania linii;
- punkt kontaktowy: `security@solutio.pl`, `security.txt`;
- Załącznik I dla 2.5.0: 21 wymagań, w tym spełnione 15, częściowo 4, brak 2:
  - automatyczne aktualizacje bezpieczeństwa domyślnie włączone z możliwością rezygnacji,
  - bezpieczne trwałe usunięcie danych użytkownika;
- dokumentacja techniczna 2.5: 9 sekcji, 6 gotowych;
- fazy SSDLC 2.5.0: Wymagania, Projekt i Implementacja gotowe; Weryfikacja w toku (pentest 2.5:
  07-11.12, SecureLab); Wydanie czeka; Utrzymanie trwa;
- samoocena SAMM 2026: 1,8 (cel 2,2).

**Procedury (biblioteka organizacji) i instancje w toku:**

| Procedura | Instancji w toku |
|---|---|
| Rozwój funkcji | 14 |
| Obsługa błędu | 9 |
| Zgłoszenie klienta pod SLA | 13 |
| Podatność (PSIRT, CRA) | 2 |
| Poważny incydent (CRA) | 0 |
| Wydanie | 2 |

**Integracje git:**
- GitLab self-managed `gitlab.solutio.pl` (plan Premium: webhooki projektu i grupy, approval rules;
  funkcji bezpieczeństwa GitLaba nie używamy - SBOM i skany są własne); konta połączone przez domenę: 9 z 11;
- GitHub App „TentaFlow Solutio” w organizacji `tentaflow`: repozytoria `tentaflow`, `tentaflow-docs`;
  konta połączone 3 z 5;
- ostatnie doręczenie webhooka 10:29; jedno nieudane doręczenie 09:12, doręczone ponownie.

**Decyzje właściciela 2026-12-03 (wiążą wszystkie ekrany):**
- Klient NIE ma dostępu do TentaFlow (bezpieczeństwo, separacja). Nie ma modułu „Dostęp klienta”
  ani funkcji „Klient”. Zgłoszenie klienta ma kanał przyjęcia: e-mail, telefon, monitoring. Do klienta
  wychodzą e-maile, raport SLA w PDF, advisory i pliki (changelog, SBOM). Osobny panel klienta może
  powstać w przyszłości jako odrębna aplikacja przez API - ekrany go nie pokazują.
- SBOM, skany podatności, sekretów i SAST są własne (syft lub cdxgen, trivy lub grype, osv-scanner,
  gitleaks, semgrep, ZAP), niezależne od GitLaba i GitHuba. Od dostawcy git bierzemy tylko kod,
  zdarzenia oraz stan PR/MR i CI.

## 6. Ekrany

Każdy ekran ma sceny w parametrze `?scene=` (spis w `index.html`). Wspólne parametry: `?reset=1`.

| ID | Plik | Treść |
|---|---|---|
| P01 | `p01-moja-praca.html` | **Moja praca** w układzie funkcji (`?rola=pm` domyślnie, `dev`, `tester`, `security`, `release`, `koordynator`), układy według założeń sekcja 14. U góry „Na dziś” (najwyżej 5 pozycji z terminem i zegarem), pod spodem 2-3 kolumny kolejek wypełniające ekran. Klik w pozycję otwiera panel kontekstu. Przełącznik funkcji tylko dla osób z kilkoma funkcjami. Zalogowany zmienia się z rolą: pm AK, dev MN, tester EW, security JM, release KD, koordynator RK. |
| P02 | `p02-projekty.html` | **Projekty (portfel)**: tabela wszystkich projektów: szablon jako etykieta, klient jako pole drugorzędne, moduły jako ikony, zdrowie (SLA, wydania, bezpieczeństwo, harmonogram) jednym zdaniem i kropką, następny kamień milowy, PM. Grupowanie według szablonu, klienta albo działu (podprojekt zostaje pod projektem głównym). „Nowy projekt”, „Dodaj podprojekt” (`?rodzic=<id>`), „Nowy projekt z wygranej szansy” (`?szansa=sz-bms`), „+ Nowe → Projekt” i „Nowy projekt” w przełączniku otwierają kreator P35; P02 nie ma już własnego okna kreatora, a stare adresy `?scene=nowy` i `?scene=z-szansy` przekierowują do P35. Projekt utworzony w kreatorze (`PJ_DATA.addProject`) pojawia się w tabeli, drzewie i przełączniku. |
| P03 | `p03-dane.html` | **Dane** (NextApp) według założeń sekcja 4: tabela elementów, filtry typu i stanu jako chipy, karta streszczenia po najechaniu, panel kontekstu elementu z zakładkami Streszczenie / Podgląd / Fragmenty / Graf / Historia / Użycie. Sceny: `domyslna`, `podglad` (panel z podglądem PDF), `dodawanie` (upuszczanie plików: nakładka, nowe wiersze z postępem, który się wypełnia), `bledy` (filtr Błąd z akcjami naprawy), `repo` (panel repozytorium: drzewo plików, synchronizacja, gałąź), `wiedza` (projekt typu Baza wiedzy: panel projektu ma tylko Dane, Chat, Dokumentacja). |
| P04 | `p04-ustawienia.html` | **Ustawienia projektu**. Lewa kolumna sekcji: Podstawowe (z polem Szablon jako etykietą), Moduły, Dostęp i role, Procedury, Kalendarz, Integracje, Retencja, Eksport. Domyślnie **Moduły**: grupy jak w założeniach 2.1, przełączniki z opisem, zależności, Dane zablokowane („zawsze włączone”), ML Studio wyłączone w NextApp. Sceny: `wylacz` (okno wyłączenia Wydań z listą zależnych modułów i tym, co się zatrzyma), `ml` (włączenie ML Studio: od razu nowa pozycja w panelu projektu, toast z „Cofnij”), `procedury` (typ zadania → procedura z wersją, podgląd), `kalendarz` (godziny, święta, podgląd przeliczenia terminu), `blokada` (próba wyłączenia Bezpieczeństwa przy otwartej sprawie PSIRT: przełącznik zablokowany z powodem). Scena `narzedzia`: włączenie modułu Bezpieczeństwo pokazuje kartę „Wymagane usługi”: Generator SBOM (działa, węzeł `helios`, Docker, syft 1.57.2), Skaner podatności (działa, natywnie, trivy 0.77.0 + osv-scanner 2.7.1, baza z 03.12 06:00), Skaner sekretów (brak), Analiza kodu (brak), Skaner aplikacji (opcjonalny, brak); przycisk „Zainstaluj brakujące” otwiera P20. Scena `dostep` (podprojekt WD): sekcja **Dostęp i role** w trzech warstwach (SPEC-fala2 §14): udostępnienie (działy, grupy, osoby z poziomem; dziedziczone z rodzica z wyborem „Jak w rodzicu / Tylko odczyt / Wyłącz tutaj”, ta sama reguła co w P35: `PJ_DATA.accessOf`), funkcje (dawna sekcja „Członkowie i funkcje”, teraz jej środkowa część; sceny `czlonkowie` i `zapros` otwierają tę samą sekcję), wymagane role szablonu, macierz funkcja × moduł z szablonu (klik zmienia poziom, „Przywróć z szablonu”) i „Dlaczego widzi?” na `PJ_DATA.effectiveAccess`. Zmiany zapisują się od razu z toastem „Cofnij”, bez przycisku „Zapisz”. |
| P05 | `p05-zadania.html` | **Zadania** (NextApp): `segmented` Tablica / Lista / Backlog i sprint. Tablica: kolumny z kategorii kroków procedur, limity WIP, swimlane „Zgłoszenia klientów z SLA” na górze, karta (typ, klucz, tytuł, osoba lub agent, zegar, krok, PR/MR, poufne). Przeciąganie działa: jeśli są dwa przepływy, popover pyta, którym iść; po upuszczeniu toast z „Cofnij”. Klik w kartę: panel kontekstu z zadaniem (pasek procedury, zegary, Kod, powiązane zgłoszenia). Sceny: `tablica`, `lista` (tabela 9 kolumn, grupowanie po kroku), `backlog` (backlog z lewej, Sprint 50 z pojemnością z prawej, ostrzeżenie o przekroczeniu). |
| P06 | `p06-zadanie.html` | **Zadanie NA-231 w karcie**: dwie kolumny wypełniające ekran. Lewa: tytuł, opis, kroki odtworzenia, zrzut, aktywność (komentarze, zdarzenia git, przejścia kroków, rundy testów). Prawa: pasek procedury „Obsługa błędu” z bieżącym krokiem i terminem, zgłoszenia klientów EC-118 i WM-42 z ich zegarami (EC-118 zagrożone - podpowiedź „Poprawka w 2.4.4 (10.12) jest po terminie 08.12 - rozważ wydanie poprawki dla Energetyki”), backport (macierz linia × stan), Kod (gałąź, MR !481 z checkami i review, commity), Testy (rundy), Czas. Scena `diagram`: okno z diagramem `procesy/obsluga-bledu.svg` z podświetlonym krokiem. |
| P07 | `p07-roadmapa.html` | **Roadmapa NextApp**: `segmented` Teraz / Następnie / Później | Oś czasu. Oś: kwartały, inicjatywy jako paski w wierszach tematów, wersje jako kamienie, pasy linii wsparcia z końcem wsparcia, znaczniki zobowiązań wobec klientów (najechanie: klient, termin, stan). Panel kontekstu inicjatywy: zadania z postępem, zobowiązania, prośby klientów. Scena `wdrozenie`: projekt Wdrożenie DCIM - harmonogram Gantta (strumienie, kamienie, linia dziś, ścieżka krytyczna, porównanie z planem bazowym, zależność od NextApp 2.5.0); scena `przesuniecie` - okno przesunięcia Migracji danych o 3 dni rob. z przyczyną i propozycją przeplanowania następników. |
| P08 | `p08-wydania.html` | **Wydania NextApp**. Lewa kolumna: linie 2.5 / 2.4 / 2.3 z wydaniami i końcem wsparcia (2.3: „koniec wsparcia za 28 dni, 1 klient na 2.3.9”). Prawa: wydanie 2.5.0: pasek faz SSDLC i bramek (bramka bezpieczeństwa czeka: F-1042), zawartość git kontra plan (trzy listy), backporty, kandydat rc.2 ze środowiskiem, instalacje (kto dostanie), przycisk „Zatwierdź wydanie” (dla Anny przygaszony z podpowiedzią). Scena `changelog`: changelog 2.5.0 w wariantach i językach, zdania z odnośnikami do zadań, niepewne oznaczone, kopiowanie. Scena `lata`: wydanie 2.4.4 (łatkowe) z backportami. |
| P09 | `p09-testy.html` | **Testy: runda 2.5.0-rc.2** (widok testera EW): postęp rundy, przypadki według modułów z wynikami (zdane, niezdane, zablokowane, do retestu), środowisko z kontami testowymi per rola (kopiuj), retesty po poprawkach, kryteria wyjścia. Panel kontekstu przypadku: kroki, wynik, zrzut, zgłoś błąd (tworzy zadanie z powiązaniem). Scena `weryfikacja`: kolejka „Do weryfikacji” (NA-233 od agenta eksploratora: zrzut, nagranie, log, 3 wystąpienia, podobne zadania; Potwierdź / Duplikat / Odrzuć). Karta Środowisko: TTL („wygasa 22.12 po wydaniu 2.5.0”), menu „⋯”: Edytuj środowisko (adres, TTL, konta per rola), Przedłuż o 7 dni, Zwolnij (okno skutków). Środowisko z kandydata tworzy P08 („Utwórz środowisko”). Projekt TentaFlow (`?projekt=tentaflow`): runda 0.4.0-beta.2 na `tf-beta`, 48 przypadków, 31 wykonanych (65%), spójna z bramką regresji w P08. |
| P10 | `p10-podatnosci.html` | **Bezpieczeństwo: znaleziska** NextApp. Tabela 7 otwartych (sekcja 5) z kolumnami: klucz, tytuł i komponent, źródło, ważność (CVSS, EPSS, KEV), linie, termin naprawy (zegar), stan. Panel kontekstu F-1042: propozycja VEX agenta z dowodem z repozytorium (wyniki wyszukiwania wywołań), Przyjmij / Odrzuć (przyjęcie wymaga Security; Anna widzi przygaszone), macierz linia × stan, „Utwórz zadanie”. Sceny: `wyjatek` (okno wyjątku z terminem, środkami kompensującymi i zatwierdzającym), `skany` (przebiegi naszych skanerów - semgrep, gitleaks, trivy, osv-scanner, ZAP - z wersjami narzędzi, czasem, wynikiem i deduplikacją; alerty dostawców git nie są źródłem). Znalezisko jest dowodem: menu ma Zamknij (naprawione / VEX / wyjątek, z uzasadnieniem; licznik „Otwarte” się zmienia) i Otwórz ponownie (F-1028; zamknięte są w filtrze „Stan”, tabela i stopka liczą otwarte), bez Usuń / Przenieś / Archiwizuj; Edytuj otwiera pola (ważność, CVSS, komponent, linie). Scena `reczne`: znalezisko z pentestu lub zgłoszenia (też w „Uruchom skan” i „+ Nowe”). |
| P11 | `p11-sbom.html` | **SBOM**: wybór wydania (2.5.0-rc.2), liczby, tabela komponentów (nazwa, wersja, licencja, dostawca, bezpośredni/przechodni, podatności, VEX), filtry licencji i podatności, panel komponentu (drzewo zależności „kto to wciąga”, podatności z VEX). Scena `porownanie`: różnice 2.4.3 → 2.5.0-rc.2. Eksport: CycloneDX 1.6/1.7, SPDX 3.0.1 i osobno VEX (CycloneDX VEX, CSAF VEX); podpis i provenance (SLSA Build L2) zweryfikowane; zgodność z BSI TR-03183-2 v2.1 i CISA 2026 Minimum Elements jako lista kontrolna. |
| P12 | `p12-psirt.html` | **Sprawa PSIRT SEC-2026-014** (poufna): zegar CRA jako oś (24 h dotrzymane, 72 h za 47 h 10 min, 14 dni od środka zaradczego), procedura „Podatność” jako diagram z podświetlonym krokiem i terminami, szkic pól zgłoszenia do platformy ENISA PO ANGIELSKU (SRP działa tylko po angielsku, bez API, logowanie EU Login z MFA; pola: CVE/EUVD ID, severity and impact, information on the malicious actor, corrective or mitigating measures, Member States concerned; kopiowanie per pole, „Oznacz jako wysłane” z numerem potwierdzenia), macierz linii, klienci do powiadomienia z instalacji (kontakt bezpieczeństwa, stan powiadomienia), advisory CSAF (szkic, embargo do publikacji poprawek). Lista spraw PSIRT organizacji w panelu projektu jako pozycja Organizacja → PSIRT. Scena `incydent`: poważny incydent INC-2026-003 „Nieautoryzowany dostęp do serwera budowania” z osią 24 h / 72 h / raport końcowy 1 miesiąc od zgłoszenia 72-godzinnego. |
| P13 | `p13-procedury.html` | **Procedury**: lewa kolumna biblioteki (7 procedur z liczbą instancji), środek: diagram wybranej procedury (SVG z `procesy/`) z legendą terminów (najechanie na timer: „Termin reakcji z umowy, kalendarz umowy, eskalacja do koordynatora przy 75%”), prawa: instancje w toku (zadanie, bieżący krok, kto, termin, zagrożone na górze). Klik w instancję podświetla jej krok na diagramie. Sceny dla każdej procedury: `rozwoj`, `blad`, `sla` (domyślna), `podatnosc`, `incydent`, `wydanie`. Przycisk „Edytuj w Flow Builder” (otwiera nową kartę z podpowiedzią) tylko dla właściciela procesów; procedury obowiązkowe mają kłódkę. Scena `akceptacja`: instancja oferty v2 SB (MK, termin 07.12). Wydanie: 3 instancje (2 NextApp, 1 TentaFlow 0.4.0-beta.2). Właściciel procesów (`?rola=wlasciciel`), menu „⋯” procedury: Utwórz kopię dla projektu, Wycofaj wersję (okno skutków). |
| P14 | `p14-umowy.html` | **Umowy i SLA** (Organizacja): lista umów, nie klientów. Firma jest odnośnikiem do Kontaktów (karta firmy po najechaniu). Umowa ma części handlową (tylko odczyt, „Edytuj w Sprzedaży”), serwisową (plan SLA, kalendarz wsparcia z przeliczeniem terminu, kontakty umowy z osób firmy, eskalacje, zobowiązania, macierz wpływ × pilność) i wdrożeniową, aneksy jako wersje, projekty i instalacje. Sceny: `domyslna`, `nowa`, `aneks`, `zakoncz`. `?umowa=<numer>`. Dawny `p14-klienci.html` usunięty. |
| P15 | `p15-sla.html` | **SLA**: pulpit wszystkich zgłoszeń klientów: cztery grupy (zagrożone, przekroczone, w pauzie, w terminie) z liczbami z sekcji 5, wiersz zgłoszenia ma trzy małe zegary. Klik: panel zgłoszenia. Scena `zgloszenie`: zgłoszenie EC-118 w karcie: trzy duże zegary, oś zdarzeń z pauzami, powiązany NA-231 z krokiem i wydaniem, rekomendacja „poprawka po terminie”, procedura „Zgłoszenie klienta” z podświetlonym krokiem. Scena `raport`: raport SLA Energetyka listopad 2026 (sekcja 5) jako dokument do zatwierdzenia, szkic modelu, kopiowanie i PDF. |
| P16 | `p16-zgodnosc.html` | **Zgodność CRA i SSDLC** (NextApp): `segmented` Przegląd / Załącznik I / SSDLC / Dokumentacja. Przegląd: profil CRA (kategoria, procedura, okres wsparcia, punkt kontaktowy, CVD, CSIRT), stan wydania 2.5.0, terminy (11.12.2027 pełne stosowanie). Załącznik I: macierz 21 wymagań z kontrolą, dowodem i stanem (2 braki jako zadania). SSDLC: 6 faz 2.5.0 z kryteriami wyjścia i mapą SSDF / SAMM / IEC 62443-4-1, samoocena SAMM. Dokumentacja: 9 sekcji Załącznika VII ze stanem, deklaracja UE, informacje dla użytkownika (Załącznik II). Scena `tentaflow`: profil CRA produktu TentaFlow - kategoria „domyślna, ocena w toku” z listą pytań o podstawową funkcję (tożsamość - klasa I, VPN - klasa I, hypervisor/kontenery - klasa II; przy każdym odpowiedź i uzasadnienie, jedna pozycja „do decyzji”), wyjaśnienie procedur A / B+C / H w podpowiedzi (`docs/PROJEKTY_ZALOZENIA.md` 12.1-12.2). |
| P17 | `p17-integracje.html` | **Integracje git** (Organizacja): dwie karty dostawców (GitLab, GitHub App) z tym, co jest dostępne i skąd (tabela różnic: PR/MR, status zwrotny, webhooki, SBOM, alerty), repozytoria → projekty, stan webhooków (ostatnie doręczenia, nieudane z „Doręcz ponownie”), łączenie kont (kto nie połączył), mapowanie zdarzeń na wiadomości procedur. |
| P18 | `p18-chat.html` | **Chat projektu** w nowej powłoce: rozmowa z danymi NextApp, odpowiedź z przypisami [1] [2]; klik przypisu otwiera element danych w panelu kontekstu (zakładka Fragmenty z podświetlonym fragmentem). Zakres: wszystkie dane / wybrane etykiety. |
| P20 | `p20-uslugi-bezpieczenstwa.html` | **Serwisy → Bezpieczeństwo** (ekran platformy, nie Projektów; sidebar: aktywne „Serwisy”): katalog usług kategorii Bezpieczeństwo (5 kafli z założeń 11.1: stan, węzeł, wariant, wersja narzędzi, ostatnie użycie). Kreator instalacji w oknie, jak dla silników LLM: krok 1 wariant (Docker / Natywnie / Zewnętrzny, z platformami i rozmiarem pobrania), krok 2 węzeł mesh, krok 3 parametry (harmonogram aktualizacji bazy podatności albo lustro wewnętrzne, limity zasobów, zestaw reguł z licencją), krok 4 podsumowanie z wersją i sumą SHA-256, postęp instalacji (pobieranie, weryfikacja sumy, start, test). Scena `ci`: zakładka „Tryb CI” z gotowym fragmentem `.gitlab-ci.yml` i GitHub Actions (te same wersje narzędzi, token projektu), kopiowanie. Scena `offline`: instalacja bez internetu, lustro bazy podatności. |
| P19 | `p19-telefon.html` | **Telefon**: trzy ramki 390 × 844: Moja praca (PM), zgłoszenie EC-121 z zegarem i akcjami, powiadomienie o zbliżającym się terminie CRA 72 h. |
| P21 | `p21-dokumentacja.html` | **Dokumentacja**: Dokumenty projektu generowane z danych i zatwierdzane: stan, wersja, autor lub agent, źródła. Edytor z przypisami do elementów danych, wersje, zatwierdzanie, generowanie szkicu przez agenta i usuwanie do kosza. Sceny: `domyslna`, `edytor`, `nowy`, `usun`. |
| P22 | `p22-repozytoria.html` | **Repozytoria**: Repozytoria podpięte do projektu: dostawca, gałąź domyślna, ostatni commit, otwarte PR/MR, CI i ostatni skan naszymi usługami. Panel repozytorium: żądania scalenia, gałęzie z liniami wsparcia, przebiegi CI, skany. Podpinanie z mapowaniem gałęzi i odpinanie. Sceny: `domyslna`, `podepnij`, `odepnij`. |
| P23 | `p23-testy.html` | **Testy**: Testy agentowe w NextApp: plan testu swobodnego (cel po ludzku, zakres, środowisko i konta, ograniczenia, limity, model lokalny), przebieg na żywo, wyniki z dowodami do kolejki „Do weryfikacji” i mapa pokrycia ekranów. Runda wydania jest w P09. Sceny: `domyslna`, `nowy-plan`, `przebieg`, `wyniki`. |
| P24 | `p24-czas.html` | **Czas pracy**: Tydzień osoby (dni × zadania, licznik), zatwierdzanie tygodni przez PM, szacunek kontra wykonanie bez rankingu osób i rozliczenie czasu na zgłoszenia według umowy w projekcie klienta. Sceny: `domyslna`, `zatwierdzanie`, `szacunek`, `rozliczenie`. |
| P25 | `p25-agenci.html` | **Agenci projektu**: Agenci jako członkowie NextApp: funkcja, model i miejsce wykonania (lokalny albo zewnętrzny, zewnętrzny zablokowany dla procedur poufnych), uprawnienia, limity, historia działań z decyzjami ludzi, włączanie i wyłączanie. Sceny: `domyslna`, `dodaj`, `historia`. |
| P26 | `p26-ml.html` | **ML Studio**: Moduł ML Studio w projekcie „Detekcja anomalii zasilania”: powiązane projekty ML, modele z metrykami i treningiem w toku, dane treningowe z modułu Dane i jednokierunkowe mapowanie uprawnień projekt → ML Studio. Sceny: `domyslna`, `podepnij`, `odepnij`. |
| P27 | `p27-skrzynka.html` | **TentaFlow - Skrzynka**: Ekran platformy: powiadomienia wszystkich aplikacji (Projekty, Kontakty, Sprzedaż, Notatki, Serwisy, System). Znacznik aplikacji i obiektu, przejście otwiera obiekt w nowej karcie, archiwizacja, ustawienia kanałów; eskalacje SLA i CRA zawsze e-mailem. Sceny: `domyslna`, `wymaga`, `kontakty`, `archiwum`, `ustawienia`. |
| P28 | `p28-kosz.html` | **Kosz i usuwanie**: Kosz projektu (elementy danych, zadania, dokumenty: kto, kiedy, ile dni zostało; przywróć albo usuń trwale) i kosz organizacji z projektami. Jedno okno usuwania: co zniknie z liczbami, co zostaje, do kiedy da się cofnąć, blokady prawne. Sceny: `kosz`, `usun-element`, `usun-projekt`, `blokada`. |
| P30 | `p30-szanse.html` | **Szanse**: Szanse projektu z aplikacji Sprzedaż (tablica etapów albo lista, wartość ważona, panel szansy); zapis idzie przez akcje w Sprzedaży. Scena „przekaż”: stan po akceptacji budżetu i wygranej; podprojekt z szablonu Realizacja powstaje w tym samym projekcie SB (nie w innym). Sceny: `domyslna`, `lista`, `szansa`, `przekaz`, `energetyka`. |
| P31 | `p31-oferty.html` | **Oferty**: Wersje ofert szansy z Sprzedaży: kalkulacja z marżą (tylko funkcje z dostępem do finansów), porównanie wersji, PDF z szablonu, akceptacja budżetu jako procedura w aplikacji i wysyłka zapisana jako aktywność. Scena „wysyłka”: stan po akceptacji budżetu przez MK. Sceny: `domyslna`, `porownanie`, `pdf`, `akceptacja`, `wysylka`, `bez-finansow`. |
| P32 | `p32-aktywnosci.html` | **Aktywności**: Oś projektu z podprojektami (np. Energetyka - DCIM): e-maile (także zgłoszenia przyjęte e-mailem), spotkania, telefony, notatki z rozmów i zaplanowane kroki ze stanem; filtr po osobie klienta i podprojekcie, szybki wpis. Sceny: `domyslna`, `osoba`, `podprojekt`, `zgloszenia`, `wpis`, `kroki`. |
| P33 | `p33-finanse.html` | **Finanse**: Podprojekt Realizacja - wdrożenie DCIM: budżet bazowy z zamrożonej oferty, koszty i faktury z Rozliczeń, czas pracy wyceniony stawką, marża plan kontra wykonanie i harmonogram faktur z umowy. Sceny: `domyslna`, `koszty`, `faktury`, `bez-rozliczen`. |
| P34 | `p34-firma.html` | **Karta firmy**: Aplikacja Kontakty w tej samej powłoce. Karta firmy Energetyka Centrum z sekcjami od właścicieli: osoby i role, szanse, umowy, projekty, zgłoszenia SLA, instalacje, faktury, aktywności, dokumenty. Każda sekcja otwiera obiekt w aplikacji-właścicielu w nowej karcie; sekcji bez uprawnień nie ma wcale. Sceny: `domyslna`, `bez-uprawnien`, `osoba`. |

| P35 | `p35-nowy-projekt.html` | **Nowy projekt** (fala 4): kreator na całej szerokości strefy pracy; kroki Szablon, Podstawowe (klient opcjonalnie), Ludzie albo Udostępnienie, Moduły i uprawnienia, Podsumowanie. Opis i sceny: SPEC-fala2 §14. |

P29 (przegląd projektu) został usunięty decyzją właściciela 2026-12-03.

## 7. Lista jakości (przed oddaniem ekranu)

- Brak błędów w konsoli, brak poziomego przewijania strony, każda scena się ładuje.
- Zrzuty 1600 × 1000, 1440 × 900 i 1280 × 800 obejrzane; treść zaczyna się najpóźniej 100 px od góry.
- Liczby z sekcji 5 zgodne (przez `data-bind` albo dane).
- Każde „⋯” i każdy przycisk coś robi.
- Nie ma `href="#"`, emoji ani znaku U+2014.
- Kolory tylko z tokenów `styles.css`, `pj.css` i Notatek.
- Panele zwijają się, szerokości i stan zapamiętują się po przeładowaniu.
- Elementy pływające są czytelne nad treścią.

## 8. API powłoki (dla autorów ekranów)

Wzór: `p03-dane.html` + `shared/p03.js` + `shared/p03.css` (tabela, filtry, panel elementu, dodawanie, akcje
zbiorcze) i `p01-moja-praca.html` + `shared/p01.*` (kolejki, karty, przełącznik funkcji). Opis w nagłówku `shared/pj.js`.

**Szkielet.** Jak w sekcji 3, ale puste kontenery renderuje `pj.js`: `<aside class="sidebar" data-active="projekty">`,
`<aside class="pj-side">`, `<div class="pj-tabs" data-home-title="Dane" data-home-icon="database" data-tabs="task:NA-231">`
(karta widoku + karty startowe), `<aside class="pj-ctx">`. Na `.pj-shell`: `data-side`, `data-ctx` (start), `data-nav`
(aktywna pozycja panelu: `moja-praca`, `skrzynka`, `mod:<moduł>`, `org:<pozycja>`, `ustawienia`), `data-project`.
Pasek widoku `.pj-toolbar` i treść `.pj-body` pisze ekran. Skrypty: `data.js`, `pj.js`, potem `shared/pXX.js`.
Wysokości: nagłówek 30 + karty 34 + pasek widoku 36 = treść od 100 px.

**Sceny.** Linki w nagłówku: `<nav class="pj-scenes"><a href="?scene=x" data-scene-set="x">` (P01: `data-rola-set`).
`PJ.scene()` → `{scene, rola, param(name)}`; domyślne z `body[data-scene-default]` / `body[data-rola-default]`.
Ekran ustawia scenę w swoim skrypcie po załadowaniu `pj.js` (jawne ustawienia sceny wygrywają z zapisanym stanem).
`?projekt=<id>` wybiera projekt panelu; `?reset=1` czyści układ.

**Funkcje `window.PJ`:**
- `PJ.toast(text, {undo, tone: 'info'|'warn'|'danger', icon, duration, action: {label, run}})`
- `PJ.menu(anchor, items, {align})`, pozycja: `{label, icon, kbd, end, checked, disabled: 'powód', danger, href,
  run(ev), items: [...] (podmenu), keepOpen, sep: true, header: 'Tekst', note: 'Tekst'}`;
  `PJ.registerMenu(name, fn(anchor, ref) -> items)`; `PJ.itemMenu(ref)` = standardowe „⋯” (Otwórz w karcie, Edytuj,
  Przypisz, Przekaż z komentarzem, Przenieś, Kopiuj link, Archiwizuj, Usuń; z „Cofnij”)
- `PJ.window(id)` otwiera `.window-backdrop[data-window-host=id]`; `PJ.window({title, icon, body, foot, size: 'sm'|'lg',
  onOpen(el)}) -> {el, close}`; `PJ.closeWindow()`; `PJ.newItem('task'|'ticket'|'item'|'psirt', preset)`
- `PJ.openTab({ref})` albo `({id, icon, title, href})`, `PJ.closeTab(id)`, `PJ.activateTab(id)`; karta encji pokazuje
  widok encji na całą szerokość (te same zakładki co panel) i „Pełny ekran”, jeśli encja ma swój ekran
- `PJ.ctx(html|node|null, {title, type, icon, key, sub, ref, menu, open})` albo `PJ.ctx({type, icon, key, title, sub,
  ref, tabs: [{id, label, n, render(host) -> html|node}]}, {tab, open})`; `PJ.ctxTab(id)`
- `PJ.showEntity(ref, {tab, highlight, open})` - panel kontekstu dla `task:`, `ticket:`, `finding:`, `psirt:`,
  `item:` (Streszczenie / Podgląd / Fragmenty / Graf / Historia / Użycie; `highlight` = numer fragmentu), `release:`,
  `mr:`, `person:`, `agent:`, `client:`, `project:`, `risk:`, `commitment:`, `milestone:`, `roadmap:`, `env:`,
  `round:`, `verify:`, `install:`, `duty:`, `component:`, `proc:`; `PJ.entityInfo(ref)` → `{icon, label, key, title,
  sub, screen, e}`; `PJ.viewOf(ref)` → widok z zakładkami
- `PJ.palette(text)`, `PJ.command(id, {title, icon, kbd, href | run(arg, ev)})`, `PJ.runCommand(id)`
- `PJ.setProject(id)`, `PJ.project()`, `PJ.setMe(personId)`, `PJ.me()`, `PJ.setNav(key)`, `PJ.bp()` (`wide|mid|narrow`)
- `PJ.toggleSide(force)`, `PJ.toggleCtx(force)`, `PJ.toggleNav(force)`, `PJ.resetLayout()`
- `PJ.table(host, opts)`: `opts = {name, label, rows, id(row), columns: [{key, label, title, width | flex (+ ideal, grow),
  priority: 1..5 (1 = nigdy nie chowaj; przy braku miejsca najpierw znika najwyższy numer, przy remisie kolumna
  późniejsza; dawna nazwa `pri` działa nadal), align: 'end'|'center', sort: fn(row) | false,
  render(row) -> html}], selectable, onOpen(row, ev), onEnter(row), search(row) -> text, rowClass(row),
  foot(widoczne, wszystkie) -> html, empty() -> html, bulk: [{label, icon, danger, run(rows) | menu(rows) -> items}],
  rowHeight}`. Kontroler: `setRows, addRows(rows, {top, flash}), update(id), refresh, setFilter(fn), setSearch(q),
  select(ids), clearSelection, selected, activate(id, {open, scroll}), active, visible, all, row(id), fit,
  columnsMenu(anchor), focus`. Wirtualizacja powyżej 200 wierszy; klawisze ↑ ↓ (aktywny wiersz i panel), Enter,
  Spacja (zaznacz), Ctrl+A; Esc czyści zaznaczenie. Sortowanie i ukryte kolumny zapisują się w `pj.ui.<ekran>`.
- `PJ.filterChips(host, {name, defs: [{key, label, icon, pinned, options: [{v, label, count}]}], value, onChange})` →
  `{values(), set(key, v), clear()}`; stan w `pj.ui.<ekran>.filters[name]`
- Fragmenty HTML: `PJ.clock(def | 'ticket:EC-118/resolve', {size: 'md'|'lg', label})`, `PJ.clockCards(ticket)`,
  `PJ.procHtml({proc, step, who, due, note})`, `PJ.procDiagram(procId, stepId, {due, deadline, allDone})`,
  `PJ.procHighlight(svgRoot, stepId, {deadline, done})`, `PJ.avatar(id, {size: 'sm'|'lg'})`, `PJ.who(id)`,
  `PJ.st(tone, text, icon)`, `PJ.typeBadge(type)`, `PJ.prio('P2')`, `PJ.confBadge()`, `PJ.rowHtml(ref, {why, clock,
  due, active})`, `PJ.icon(name)`
- `PJ.hydrate(root)` po wstawieniu HTML (data-bind, data-clock, data-count, kbd); `PJ.ui.get(k, fb)` / `PJ.ui.set(k, v)`;
  `PJ.on(name, fn)`: `project`, `me`, `tab`, `ctx`, `layout`, `filters`, `palette`, `created` ({kind, title, sub}),
  `action` ({action: assign|move|edit|archive|delete|labels|fix|retry (+ `-undo`), ref, value})
- Pomocnicze: `PJ.esc`, `PJ.fold`, `PJ.fuzzy`, `PJ.highlight`, `PJ.plural`, `PJ.copy(text, label)`, `PJ.el(html)`, `PJ.D`

**Panel kontekstu na ekranach z tabelą lub listą.** Gdy nic nie jest zaznaczone, panel nie zajmuje miejsca. Zaznaczenie
wiersza (`PJ.showEntity` / `PJ.ctx` z treścią) otwiera go, a `PJ.ctx(null)` znów zwija, chyba że użytkownik sam otworzył
panel przyciskiem: wtedy zostaje z pustym stanem. Esc, przycisk i Ctrl+Shift+\ to jawna decyzja użytkownika i tylko ona
zapisuje się w `pj.ui.<ekran>.ctx` (`open` / `closed`); stan wymuszony zaznaczeniem nie zapisuje się, więc po
przeładowaniu panel jest zwinięty, dopóki użytkownik nie otworzył go sam. Atrybut `data-ctx` w HTML nie wymusza już
otwarcia. Ekran nie zaznacza nic na starcie, chyba że scena pokazuje szczegóły (np. P03 `podglad`, `repo`, `bledy`).
Wzór priorytetów kolumn: P03 (Nazwa, Typ, Stan, Dodano `priority: 1`; potem Poufne 2, Zmieniono 3, Fragmenty 4,
Rozmiar i Etykiety 5).

**Atrybuty (działają same):** `data-bind="sla.atRisk"` (z `PJ_DATA.facts`), `data-count`, `data-clock="ticket:EC-118/resolve"`
(+ `data-clock-size`, `data-clock-label`), `data-peek="item:d-spec"` (karta po 300 ms), `data-entity="ref"` (panel),
`data-open-tab="ref"` (nowa karta), `data-menu="name"` + `data-ref`, `data-window="id"` / `data-window-close`,
`data-toast="tekst"` (+ `data-toast-undo`, `data-toast-tone`), `data-cmd="id"` (+ `data-arg`), `data-copy="tekst"`,
`data-pj-toggle="side|ctx|nav"`, `data-pj-search="nazwaTabeli"`, `data-proc-open="procId:stepId"`, `data-palette-open`,
`aria-disabled="true"` + `data-tip="Wymaga funkcji Release Manager"` (przygaszone, klik pokazuje powód),
`data-tip` (+ `data-kbd`, `data-tip-pos`, `data-tip-wide`).

**Style ekranu.** `shared/pXX.css` po `pj.css`, tylko tokeny (`styles.css`, `--k-*`, `--agent`, `--av-1..8`,
`--nt-float-*`, `--ease*`, `--dur*`). Komponenty z `pj.css`: `.pj-table`, `.cell-2/.cell-title/.cell-sub/.cell-ico`,
`.st` (`ok warn bad info muted agent conf accent`, `busy`), `.pj-type[data-t]`, `.pj-prio`, `.pj-label`, `.pj-clock`,
`.pj-clocks/.pj-clock-card`, `.pj-proc`, `.pj-diagram`, `.pj-card[data-t]`, `.pj-kpis/.pj-kpi`, `.pj-panel`, `.pj-row`,
`.pj-load`, `.pj-progress` (`--p` 0-1), `.pj-box` (`is-warn is-bad is-agent`), `.pj-props`, `.pj-matrix`, `.pj-empty`,
`.pj-form`, `.pj-fchip`, `.pj-float`. Rodzaje: `--k-feature --k-bug --k-tech --k-sec --k-client --k-epic`, `--agent`.

**Procedury.** Krok w `PJ_DATA.procedures[].steps` ma `id` (np. `code-review`), `label`, `cat` (kolumna tablicy:
`todo|doing|review|done`) i `bpmn` = `data-id` węzła w `procesy/<file>.svg` (np. `Fix_Review`). Terminy procedury są
w `procedures[].terms` (`note`, `items: [{ids, step, kind: 'timer'|'sla', label, value, tip}]`). Jedna przeglądarka rysunków
dla wszystkich ekranów:
- `PJ.diagramView(host, procId, {step, deadline, allDone, onReady})` → `{highlight(step, {deadline, allDone, focus, anim}),
  fit(), clear(), focusId(dataId), markTerms(ids, on), find(dataId), setProc(id, {step, deadline}), proc(), el}`:
  przesuwanie (przeciąganie, strzałki), przybliżanie (kółko wokół kursora, + / - / 0, dwuklik), „Dopasuj”,
  „Bieżący krok”, podpowiedzi timerów na rysunku. `host` to pusty element, któremu wysokość daje rodzic.
- `PJ.procLegendHtml(procId)` + `PJ.bindProcLegend(host, procId, viewer)`: legenda terminów; najechanie podświetla
  zdarzenia na rysunku, klik przybliża ostatnie z nich.
- `PJ.procDiagram(procId, stepId, {due, deadline, allDone})` → `{el, close, viewer}`: okno z przeglądarką i legendą.
- `PJ.procHighlight(svgRoot, id, {proc, deadline, done})` przyjmuje `data-id` albo `id` kroku z `proc`, nadaje
  `is-active` / `is-done` (styl rysunków z `procesy/`) i `pj-proc-current`; rysunku w przeglądarce nie przewija
  (przeglądarka przesuwa transformacją i sama centruje krok).
Rysunek przychodzi przez `fetch` (serwer http, pamięć podręczna); pod `file://` przeglądarka rysuje kroki i timery
z danych z tymi samymi `data-id`. Ekrany nie dokładają własnego przesuwania ani przybliżania.

**Wspólne okna i karty.** Okno `data-window="poprawka"` (wariant poprawki dla klienta, otwierane z widoku zgłoszenia)
istnieje na każdym ekranie. `PJ.setHomeTab({title, icon})` zmienia tytuł i ikonę karty widoku ze sceny (P07
„Harmonogram”). Ekran platformy ustawia na `.pj-tabs` atrybuty `data-new="off"` (bez „+ Nowe”) i `data-side-tip`
(podpis przycisku panelu, P20 „Pokaż kategorie usług”). `PJ.newItem(kind, {type, client, kind, title})` wypełnia pola okna.

**Dane wspólne dla ekranów** (nie trzymać lokalnych kopii): `D.holidays` (`[[data, nazwa]]`, kalendarz PL) oraz
`D.time.holiday(iso)` / `D.time.isWorkday(iso)`; `D.incidents` / `D.incident('INC-2026-003')` (zegary CRA, oś i znaczniki
P12; encja `incident:`); funkcja „Właściciel procesów” (Magdalena Kamińska); `D.securityServices[].catalog` (obraz,
warianty, platformy, rozmiary) i `D.meshNodes` (Docker, RAM, rdzenie); `D.sbom.components` - wszystkie 412 komponentów
(`parents`, `hash`, `noCreator`), więc `PJ.showEntity('component:…')` działa wszędzie; wydanie ma `author` (autor
kandydata, JW), `lead` i `approver` (KD); fakt `testRound.progress` (68).

**Projekt panelu i dane modułu.** Każdy moduł pokazuje dane projektu z panelu (`PJ.project()`, parametr `?projekt=`) albo
uczciwy pusty stan; nigdy danych innego projektu. Źródła: `D.tasksOf(id, zPodprojektami)`, `D.ticketsOf(id, zPodprojektami)`,
`D.findingsOf(id)`, `D.sbomOf(id)`, `D.releasesOf(id)`, `D.linesOf(id)`, `D.documentsOf(id)`, `D.reposOf(id)`, `D.ml[id]`.
Wybór innego projektu w przełączniku na ekranie modułu (`data-nav="mod:…"`) otwiera ten moduł wybranego projektu (albo jego
Dane, gdy modułu nie ma); na pozostałych ekranach zmienia tylko panel. Projekty z szablonu Handlowy `en`, `wo`, `sz` mają podprojekty
(`children`, `parent`, `fullName`); Zadania (P05) i SLA (P15) pokazują go „z podprojektami”. Przełącznik projektu rysuje
drzewo (`D.projectTree()`), a klient projektu (pole `client`, `company:<id>`) jest w panelu odnośnikiem (`data-peek` i `data-entity="company:…"`).
Ekran, którego treść w zestawie istnieje tylko dla niektórych projektów, ustawia `data-projects="nextapp"` na `.pj-shell`;
dla innych projektów `pj.js` pokazuje uczciwy pusty stan z przejściem do projektu z danymi.

**Linki w treści.** Odnośnik `<a href>` w obszarze pracy, panelu kontekstu, oknie, karcie podglądu albo tooście do INNEGO
ekranu otwiera się w nowej karcie przeglądarki (pj.js robi to sam); nawigacja panelu projektu, sidebaru, menu i palety
zostaje w miejscu. `data-same-tab` wyłącza to dla pojedynczego odnośnika. Odnośnik do tego samego ekranu (scena) nie otwiera karty.

**Karty z własną treścią.** `PJ.openTab({id, icon, title, render(host, tab)})`; po przeładowaniu kartę odtwarza
`PJ.tabRenderer('prefiks:', fn)` zarejestrowany przez ekran (P21 `doc:`).

**Usuwanie i skutki.** Jedno okno: `PJ.effectsWindow({title, target, gone, stays, undo, blocks, noLocks, confirmName,
foot z [data-del="go"], onConfirm})`, w słowniku ekranów modułów `PJ.impactWindow({title, icon, name, kicker, gone,
stays, goneTitle, extra, undo, blocks, blockTip, alt, confirm, typeName, onConfirm})`, a dla elementu danych
`PJ.deleteItemWindow(item, {onConfirm})` (to samo robi „Usuń” w `PJ.itemMenu`). Nieodwracalne kroki wymagają wpisania nazwy.

**Sidebar i skrzynka.** Sidebar TentaFlow renderuje `pj.js`: Skrzynka (dzwonek z licznikiem, `PJ.setInboxCount(n)`),
Aplikacje (Projekty, Sprzedaż, Kontakty, Notatki, Kalendarz, Rozliczenia, Chat, ML Studio, Agenci, Flow Builder) i Zarządzanie
(Użytkownicy, Struktura organizacyjna, Uprawnienia, Serwisy, Dziennik audytu). Pozycje bez ekranu w zestawie pokazują toast.
Panel projektu: „Dla mnie → Skrzynka” prowadzi do `p27-skrzynka.html?projekt=<id>`, stopka ma „Ustawienia projektu” i „Kosz”.
Ekran dwukolumnowy ustawia `data-side-auto="mid"` na `.pj-shell`: poniżej 1360 px panel projektu startuje zwinięty, dopóki
użytkownik sam nie zdecyduje.

**Dane (stan po przebudowie 03.12).** Klient to firma z Kontaktów (`D.companies`, alias `D.clients`; osoby `person:` rodzaju
`contact`). Umowa ma części `commercial` (z `billing`), `service` (kontakty z rolą umowną) i `implementation`. Zgłoszenia
liczą terminy z planu i kalendarza (`D.time.addWork`), stan z zegarów (zagrożone: mniej niż 25% czasu albo poprawka po
terminie), `nextClock` to najbliższy cel. Sprzedaż: `D.deals`, `D.offers` (kalkulacja), `D.activities`, `D.budgets.wd`.
Skrzynka platformy `D.platformInbox`; kosz `D.trash`, `D.orgTrash`, `D.retention.trash` (30 dni); `items[].graphFacts`.
Moduły z ekranami: `D.modules[].screen` (Dokumentacja P21, Repozytoria P22, Testy P23, Czas pracy P24, Agenci P25, ML P26);
moduł z `app` pokazuje dane innej aplikacji (Szanse, Oferty: Sprzedaż; Finanse: Rozliczenia).

**Fala 3: wspólne widoki i dane.**
- Panel kontekstu ma wspólne widoki encji `company:`, `person:` (osoba z Kontaktów), `deal:`, `offer:`, `activity:`;
  `entityInfo().screen` prowadzi do P34 (`?firma=`, `?osoba=`), P30 (`?szansa=`), P31 (`?oferta=`), P32, P14 (`?umowa=`).
- `PJ.impactWindow` przyjmuje też `intro`, `blocksTitle`, `confirmTone: 'primary'` (krok odwracalny), `validate(bd) -> komunikat`
  (wymagane pole przed potwierdzeniem) i `onOpen(bd, w)`; przycisk `alt` zamyka okno sam.
- `PJ.registerItemTabs(fn(view, item) -> view)`: ekran dokłada zakładki widoku elementu danych; panel i karta pokazują te same.
- `PJ.md(tekst, {mentions, mentionClass})`: Markdown opisów i komentarzy.
- `PJ.canApp('sprzedaz'|'rozliczenia')` i `D.person(D.me).apps`: sidebar nie pokazuje aplikacji bez uprawnień.
- `PJ.newItem('ticket')` prowadzi do P15 `?scene=nowe`, `PJ.newItem('psirt')` do P12 `?scene=nowa`; „Organizacja → PSIRT” do
  `p12-psirt.html?scene=lista`; „Usuń” zgłoszenia jest zawsze wyłączone z powodem (dowód SLA).
- Dane w jednym miejscu: `D.roles` (katalog ról z grantami `obszar:R|W|A`), `D.financeFunctions`, `D.members` (członkowie
  projektów: `[osoba, 'Funkcja,Funkcja' | null, {owner, admin, conf, until, note}]`), `D.inactiveProjects` (zarchiwizowane
  i zakończone, `status`, `lifecycle`, kto, kiedy, dlaczego), `projects[].inherit`, `D.taskTypes` (typ → procedura, typy
  według typu projektu), `D.rag` (`embeddings`, `flows`, `models`, `reasoning`, `of(id)`), `tickets[].reporter`,
  `tickets[].delivered`, `D.closedTickets`, `D.priorityMatrix` (także `contracts[].service.matrix`), `D.intakeMail`, `D.targets`,
  aktywności przyjęcia zgłoszeń (`intake: true`), `budgets.wd.time` i `rates`, procedura `akceptacja-budzetu` w `D.procedures`.

**Sprawdzanie.** Skrypty w katalogu roboczym koordynatora: `shot.cjs` (zrzuty, konsola, przewijanie),
`clickall.cjs <plik> "<query>" --menus` (każdy przycisk i pozycja menu coś robi), `interact.cjs` (powłoka).
