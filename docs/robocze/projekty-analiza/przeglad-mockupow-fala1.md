# Niezależny przegląd mockupów modułu Projekty (projekty-cykl-20261203)

Data przeglądu: 03.12.2026. Zakres: P01-P20 (70 scen z `data-scene-set` / `data-rola-set`), `shared/data.js`, `procesy/`.
Metoda: headless Chromium (Playwright z `tests/e2e/node_modules`, `file://`), tekst DOM każdej sceny w 1600×1000 i 1280×800
(`dom_1600.json`, `dom_1280.json`), zrzuty w `shots/`, porównanie programowe (`facts.py`), testy linków (`linkcheck.cjs`),
elementów pływających i pamięci układu (`floats.cjs`), wejść z panelu dla innych projektów (`tfcheck.cjs`, `errs.cjs`),
`clickall.cjs` dla wybranych ekranów (`clickall.log`). Weryfikacja źródeł: tekst rozporządzenia wykonawczego 2025/2392
(Urząd Publikacji UE), plik LICENSE repozytorium opengrep-rules, GitHub Releases API narzędzi.

Uwaga o równoległej pracy: `shared/data.js` zmieniał się w trakcie przeglądu (wersja z ok. 935 linii urosła do ok. 1090,
doszły `incidents`). Wynik oznaczony „(może być w trakcie zmiany)” pochodzi wyłącznie z tej pracy.

## Podsumowanie

| Waga | Liczba |
|---|---|
| Krytyczny | 3 |
| Ważny | 20 |
| Drobny | 20 |
| Razem | 43 |

## Tabela spójności faktów (DOM, 1600×1000)

| Fakt (SPEC §5) | Zgodne | Niezgodne / uwagi |
|---|---|---|
| 13 otwartych: zagrożone 2, przekroczone 1, pauza 1, w terminie 9 | P02 (13), P05 (pasek 2/1/1/9/13), P13 sla (13 instancji, ten sam zbiór kluczy), P15 (2/1/1/9/13), panel „SLA 13” | P01 pm i P19: „Zgłoszenia zagrożone SLA **4**” (ID W5); P05: „+7 zgłoszeń w terminie” zawiera EC-119 w pauzie, widocznych w terminie 3+7=10 (ID W6) |
| Lista 9 „w terminie” | P15 = WM-43, SW-18, WM-42, EC-117, SW-16, EC-116, EC-120, WM-41, SW-17; P13 sla ten sam zbiór | P01, P19 nie pokazują listy; P05 pokazuje 3 karty i „+7” z EC-119 (W6) |
| EC-118: termin 08.12 08:50, zużyte 52% | P06, P08 lata, P15 zgłoszenie (termin, 52%) | 52% sprzeczne z „zostało 2 dni 8 h rob.” na tej samej karcie (W1) |
| EC-121: obejście 13:58, 13% | P01, P05, P13, P15, P19 („zostało 3 h 28 min”, „zużyte 13%”) | status „zagrożone” bez podstawy w zegarach (W4) |
| WM-40 przekroczone o 3 h (07:30) | P01, P02, P05, P13, P15, P19 | termin 07:30 poza kalendarzem 8-16; 3 h liczone zegarem ciągłym (W2) |
| 7 znalezisk, High 2, F-1042, bramka 2.5.0 czeka | P02, P04, P08, P10, P11, P16, P19 | P10/P11/P08 z `?projekt=tentaflow` pokazują dane NextApp pod TentaFlow, sprzeczne z P02 „TentaFlow: brak otwartych znalezisk High” (K3) |
| SEC-2026-014: 24 h wysłane 02.12 16:05 (SRP-26-PL-00871), 72 h 05.12 09:40 (47 h 10 min), raport 16.12 18:30 | P01 security, P04 blokada, P10, P12, P13 podatność, P16, P19 | - |
| Linie 2.3/2.4/2.5, daty wydań, 2.3 „28 dni” | P01, P02, P08, P12, P16 | `procesy/README.md` przykłady „linie 4.x i 5.x”, „5.4.1” (W20); 2.5 wsparcie ≈4 lata vs „5 lat” w P16 (W8) |
| Instalacje (EC 2.4.3 + test rc.2, WM 2.3.9, SW 2.4.3) | P02, P06, P08, P12, P14 | - |
| Dane 186 (172/9/3/2), 1,4 GB | P03 (stopka), P04, P18, panel | - |
| SBOM 412 (38/374), +14/-6/~23 | P08, P11, P11 porównanie | - |
| Załącznik I 21 = 15/4/2 | P16 | - |
| Raport SLA listopad 88,9%, 8 z 9, kredyt 5% | P14, P15, P15 raport | P15 raport: EC-119 opisane jako „w toku w terminie”, a jest w pauzie (D18) |
| Procedury 14/9/13/2/0/2 | P13 (wszystkie sceny), panel „Procedury 6” | - |
| Sprint 49 „dzień 8 z 10”, Sprint 50 | P05 (zgodnie z SPEC) | SPEC błędne: 24.11 (wt) - 05.12 (sob) = 9 dni rob. (W7) |
| Osoby i funkcje | P01 (6 ról), P14 eskalacje | `data.js`: AK = PM + Koordynator, KD = RM + Tester, różnie od SPEC (D5) |
| DZIŚ czwartek 03.12.2026 10:30 | P01, P15, P19, P14 (pn 07.12 09:30) | - |
| Nazwy produktów „Solutio (NextApp)”, „TentaFlow”; brak „NextApp Portal” | wszystkie ekrany (grep DOM i źródeł) | - |
| Klient bez dostępu do TentaFlow | brak modułu/funkcji „Klient” i portalu | P09: konto testowe „klient / test.klient” (rola NextApp, D13) |
| SBOM i skany własne, nie od GitLaba/GitHuba | P04, P10, P11, P17, P20 | - |

## Problemy krytyczne

### K1. Licencja reguł opengrep podana błędnie jako „LGPL-2.1, otwarta licencja”
- Ekran: P20 kreator (krok 3 „Parametry”, zestaw reguł) i podsumowanie; `shared/p20.js:178`, `shared/p20.js:198`.
- Co jest źle: „opengrep-rules · LGPL-2.1 · otwarta licencja, domyślny wybór”. Plik LICENSE repozytorium
  `opengrep/opengrep-rules` to **„Commons Clause” License Condition v1.0 + LGPL 2.1** (licencjodawca Semgrep, Inc.),
  który odbiera prawo „Sell”, w tym świadczenia za opłatą usług, których wartość wynika z oprogramowania (hosting, wsparcie).
  GitHub API klasyfikuje licencję jako `NOASSERTION`. To nie jest licencja otwarta, a ekran ustawia ją jako domyślną
  w produkcie komercyjnym (TentaFlow uruchamia reguły jako usługę).
- Dowód: https://github.com/opengrep/opengrep-rules/blob/main/LICENSE (treść: „Commons Clause … Software: semgrep-rules … License:
  LGPL 2.1”); dokumentacja Semgrep o przejściu z „Commons Clause with LGPL 2.1” na Semgrep Rules License:
  https://semgrep.dev/docs/licensing.
- Proponowana poprawka: etykieta „LGPL-2.1 + Commons Clause (bez prawa odsprzedaży)”, ostrzeżenie jak przy Semgrep Registry,
  domyślnie „Własne reguły” albo zestaw o czystej licencji; decyzja prawna przed wyborem domyślnym.

### K2. P05 Zadania nie działa dla żadnego projektu poza NextApp (pusta strona)
- Ekran: P05 z `?projekt=tentaflow`, `?projekt=ec`, `?projekt=wd` (linki „Zadania” w panelu projektu); `shared/p05.js:167`.
- Co jest źle: `Cannot read properties of undefined (reading 'from')` (sprint `sp` nie istnieje dla projektów bez Scruma);
  `.pj-body` pusty. Martwy koniec z panelu, a przy okazji nigdzie nie widać zadań z GitHuba (TentaFlow).
- Dowód: `errs.cjs` → `p05-zadania.html?projekt=tentaflow ["Cannot read properties of undefined (reading 'from')"]`; zrzut
  `shots/x_p05_zadania_html_projekt_tentaflow.png`.
- Poprawka: warunek na brak sprintu (Kanban dla TF, brak sprintów dla EC/WD), przykładowa tablica TF z zadaniami TF-xxx i PR #88.

### K3. Moduły TentaFlow pokazują dane NextApp
- Ekran: P08, P10, P11 z `?projekt=tentaflow` (panel: Wydania, Bezpieczeństwo, SBOM projektu TentaFlow).
- Co jest źle: pod przełącznikiem „TentaFlow · Rozwój produktu · TF” tabela 7 znalezisk NextApp (SEC-2026-014, F-1042),
  bramka 2.5.0, SBOM 412 komponentów NextApp, linie 2.3-2.5. P02 jednocześnie podaje „TentaFlow: brak otwartych znalezisk High”,
  a P12 „TentaFlow: not_affected - component_not_present”.
- Dowód: `tfcheck.cjs` (tekst `.pj-body`: „Otwarte 7 Critical 0 · High 2 … F-1042”), zrzut `shots/x_p10_podatnosci_html_projekt_tentaflow.png`.
- Poprawka: dane TF (linia 0.4, własny SBOM, 0 High) albo pusty stan „brak danych w mockupie” zamiast cudzych danych.

## Problemy ważne

### W1. EC-118: „zużyte 52%” sprzeczne z „zostało 2 dni 8 h rob.”
- Ekran: P15 `zgloszenie` (karta Rozwiązanie), P06, P08 `lata`; źródło SPEC §5 i `data.js` (`used: 0.52`).
- Co jest źle: plan P2 Premium = 5 dni rob. × 10 h = 50 h; od 01.12 08:50 do 03.12 10:30 w kalendarzu pn-pt 8-18 zużyto 21 h 40 min
  (43%), zostało 28 h 20 min = „2 dni 8 h rob.” (to ekran pokazuje poprawnie). 52% nie wynika z kalendarza.
- Dowód: DOM P15: „ROZWIĄZANIE ¶ zostało 2 dni 8 h rob. ¶ termin 08.12 08:50 ¶ zużyte 52% · pn-pt 8-18”.
- Poprawka: liczyć `used` z `start` (jak EC-121) albo zmienić SPEC na 43%.

### W2. Terminy SLA w historii nie wynikają z planów i kalendarzy (SPEC §5)
- Ekran: P01, P05, P13, P15, P19 (WM-40), P06/P15 (WM-42), dane EC-119; `data.js` tickets.
- Co jest źle:
  - WM-40: termin rozwiązania 03.12 07:30 wypada poza godzinami 8-16 planu Standard; „po terminie 3 h” liczone zegarem ciągłym
    (w czasie roboczym 2 h 30 min); termin reakcji 18.11 16:30 też poza kalendarzem.
  - WM-42: P2 Standard = 10 dni rob. od 01.12 13:10 daje 15.12 13:10, a pokazywane jest 11.12 12:00; „zużyte 31%” vs
    „zostało 6 dni 1 h rob.” (≈39%).
  - EC-119: termin 24.12 11:20 to święto z listy świąt samego `data.js`; 20 dni rob. od 26.11 daje 28.12.
- Dowód: DOM P15 „P2 ¶ WM-42 … 6 dni 1 h rob.”, P06 „rozwiązanie do 11.12 12:00”; obliczenie kalendarzem z `data.js`.
- Poprawka: generować terminy z planu i kalendarza (funkcja już jest w `D.time.work`), nie wpisywać ręcznie; zaktualizować SPEC.

### W3. WM-42 „w terminie”, choć dla linii 2.3 nie ma wydania z poprawką
- Ekran: P06 (backport: 2.3 „do zrobienia”, „2.3.10?”, „Wodociągi (2.3.9) czekają na linię 2.3”), P15, P13.
- Co jest źle: WM-42 rozwiązuje NA-231, który trafi do 2.4.4 i 2.5.0; Wodociągi są na 2.3.9, a 2.3.10 (11.12) niesie tylko
  SEC-2026-014. To ten sam przypadek co EC-118, a zegar jest zielony i brak ostrzeżenia.
- Poprawka: oznaczyć WM-42 jako zagrożone z rekomendacją (backport do 2.3.10 albo przejście na 2.4.4) albo dopisać do 2.3.10.

### W4. EC-121 „zagrożone” bez uzasadnienia w zegarach
- Ekran: P02, P05, P13 sla, P15.
- Co jest źle: reakcja dotrzymana, obejście zużyte 13% (zielone), rozwiązanie „1 dzień 9 h rob.” z 2 dni (zielone), próg ostrzeżenia
  planu 75%. Brak prognozy/przyczyny jak przy EC-118. Status sprzeczny z definicją z P14 („ostrzeżenie przy 75% czasu celu”).
- Poprawka: podać przyczynę zagrożenia (np. prognoza diagnozy) albo przenieść do „w terminie” (wtedy 1/1/1/10) i zmienić SPEC.

### W5. „Zgłoszenia zagrożone SLA 4” vs „Zagrożone 2”
- Ekran: P01 `pm`, P19 ramka 1; `data.js` `work.pm.queues[0]`.
- Co jest źle: kolejka o tej samej nazwie co grupa pulpitu zawiera EC-118, EC-121, WM-40 (przekroczone) i EC-119 (pauza).
- Dowód: DOM P01: „Zgłoszenia zagrożone SLA ¶ 4 ¶ Pulpit SLA”.
- Poprawka: nazwa „Zgłoszenia wymagające uwagi” albo podział na zagrożone/przekroczone/pauza.

### W6. P05 tablica: „+7 zgłoszeń w terminie” zawiera zgłoszenie w pauzie
- Ekran: P05 `tablica`, pas „Zgłoszenia klientów z SLA”.
- Co jest źle: widoczne karty w terminie WM-43, SW-18, EC-116 (3) + „+7” = 10, a w terminie jest 9; EC-119 (pauza) nie ma karty
  i jest liczone w „+7”.
- Poprawka: „+7 zgłoszeń (6 w terminie, 1 w pauzie)” albo pokazać EC-119 jako kartę.

### W7. Daty sprintu i terminów w weekend (SPEC §5)
- Ekran: P05 („24.11-05.12 · dzień 8 z 10”), P06 („termin wewnętrzny 05.12”), P05 karty NA-228/229/230 (05.12).
- Co jest źle: 24.11.2026 to wtorek, 05.12.2026 sobota → sprint ma 9 dni roboczych, dziś jest 8. z 9. Termin wewnętrzny NA-231
  w sobotę. Dodatkowo zobowiązanie SSO 28.02.2027 i wyjątek F-1031 31.01.2027 to niedziele.
- Poprawka: Sprint 49 23.11-04.12 (pn-pt, 10 dni, dziś 9.) albo 24.11-07.12; terminy na dni robocze.

### W8. Okres wsparcia „5 lat od wydania linii” sprzeczny z datami linii
- Ekran: P16 przegląd (profil CRA), P08 („2.5 … wsparcie do 31.12.2030 · jeszcze ok. 4 lata”).
- Co jest źle: linia 2.5 wychodzi 15.12.2026, wsparcie do 31.12.2030 to ok. 4 lata. Art. 13(8) CRA: co najmniej 5 lat
  (zestawienie §1.3). Wytyczne pkt 126: 5 lat to minimum, nie wartość domyślna.
- Poprawka: 2.5 do 31.12.2031 lub później, albo zmienić profil i dopisać uzasadnienie (CRA dla 2.5 i tak nie obowiązuje przed 11.12.2027).

### W9. Błędna wykładnia art. 13 ust. 10 na P08
- Ekran: P08 (pod liniami wsparcia), `shared/p08.js`.
- Co jest źle: „Starszej linii nie trzeba łatać po końcu wsparcia, jeśli przejście na nowszą jest bezpłatne (CRA art. 13 ust. 10)”.
  Art. 13(10) pozwala **w okresie wsparcia** usuwać podatności tylko w najnowszej wersji, jeśli użytkownicy starszych mają do niej
  bezpłatny dostęp bez dodatkowych kosztów (wytyczne pkt 129-131). Po końcu wsparcia obowiązki z cz. II zał. I wygasają same
  (pkt 210), a art. 14 trwa nadal.
- Poprawka: „W okresie wsparcia można łatać tylko najnowszą wersję, jeśli przejście jest bezpłatne (art. 13 ust. 10).
  Zgłoszenia z art. 14 obowiązują także po końcu wsparcia.”

### W10. Procedura „Podatność” startuje 14 dni od wydania, a nie od środka łagodzącego
- Plik: `procesy/README.md:314` (tabela terminów), `procesy/podatnosc-psirt-cra.bpmn` (timer `F_FinalReport_*`).
- Co jest źle: „Raport końcowy … od wejścia po złączeniu ścieżek, czyli po publikacji wydania (środek naprawczy)”. Art. 14(2)(c):
  14 dni od udostępnienia środka **naprawczego lub łagodzącego**. P12 liczy poprawnie od reguły WAF (02.12 18:30 → 16.12 18:30);
  procedura liczyłaby od 15.12 (2.5.0) → 29.12, po terminie.
- Poprawka: timer od zdarzenia „środek naprawczy lub łagodzący udostępniony” (pierwsze z nich), zgodnie z tabelą w README:456.

### W11. P16: ocena kategorii podana zbyt pewnie i niepełna
- Ekran: P16 `domyslna` (NextApp), P16 `tentaflow`; `shared/p16.js:80-87`, `:109`.
- Co jest źle:
  - TentaFlow: brak pytań o „systemy zarządzania siecią” (zał. III kl. I pkt 6: „manage connected network elements, such as
    servers … by monitoring them and controlling their network operations and configuration”) i SIEM (kl. I pkt 7). Mesh TentaFlow
    zarządza węzłami i wdraża na nich usługi, moduł Bezpieczeństwo zbiera i koreluje wyniki skanów. Zestawienie §1.2 wskazuje
    te dwa ryzyka wprost.
  - NextApp: „Odczyt urządzeń przez SNMP nie czyni z produktu systemu zarządzania siecią” podane jako pewnik, choć BMS także
    steruje urządzeniami, a zestawienie oznacza to jako [I] „do potwierdzenia z prawnikiem”.
- Dowód: tekst rozporządzenia wykonawczego (UE) 2025/2392, załącznik, pkt 6 i 7 (https://eur-lex.europa.eu/eli/reg_impl/2025/2392/oj).
- Poprawka: dodać dwa pytania dla TF; przy NextApp stan „ocena wewnętrzna, do potwierdzenia”.

### W12. Powiadomienie na zablokowanym ekranie ujawnia sprawę poufną
- Ekran: P19 ramka 3.
- Co jest źle: opis mówi „nie zdradza treści sprawy poufnej”, a na zablokowanym ekranie widać „Zgłoszenie 72 h do ENISA”,
  „Sprawa poufna SEC-2026-014. Termin 05.12 09:40” i w drugim powiadomieniu pełną treść F-1042 („blokuje bramkę 2.5.0”).
- Poprawka: na zablokowanym ekranie „TentaFlow: termin w sprawie poufnej, odblokuj”; szczegóły po odblokowaniu.

### W13. Linki w treści zmieniają bieżący widok zamiast otworzyć nową kartę
- Ekran: P01 („Pulpit SLA”, „Wydania”, „Testy”, „Kolejka weryfikacji”), P14 („6 otwartych zgłoszeń”, „raport SLA listopad 2026”),
  P08 („SBOM 412 komponentów”), P04 `narzedzia` i P20 („Zainstaluj brakujące”, „Serwisy → Bezpieczeństwo”), P12 („INC-2026-003”),
  P13 („Biblioteka procedur”).
- Dowód: `linkcheck.cjs`: klik „Pulpit SLA” na P01 → `p15-sla.html` w tej samej stronie, brak nowej karty (`popup: false`, `tabs: 1`).
- Preferencja właściciela: „A link inside content opens its target in a NEW tab, never replacing the current one”.
- Poprawka: `data-open-tab` / `target="_blank"` dla linków w treści; nawigacja tylko w panelu projektu i sidebarze.

### W14. Więcej niż jedna główna akcja na widok
- Ekran (widoczne `.btn-primary` w 1600×1000): P20 `katalog` (3: „Zainstaluj brakujące (2)” + 2× „Zainstaluj”), P06 (2: „Dodaj komentarz”,
  „Utwórz wydanie poprawki 2.4.3.1”), P15 `zgloszenie` (2), P16 `tentaflow` (2), P09 `weryfikacja` (2), P03 `bledy` (2), P10 (2 z panelem),
  P18 (2).
- Poprawka: jedna primary w pasku widoku; pozostałe jako zwykłe przyciski lub akcje w panelu.

### W15. P13 pokazuje elementy techniczne mockupu i drugi rząd zakładek przy 1280
- Ekran: P13 wszystkie sceny.
- Co jest źle: w bibliotece pozycja „Luki silnika 15”; pod diagramem „Kroki i terminy z biblioteki (plik:// bez dostępu do rysunku)”.
  Przy 1280×800 biblioteka staje się poziomym paskiem kart pod paskiem widoku (drugi rząd nawigacji), ucięty z lewej („wój funkcji 14”).
- Dowód: zrzuty `shots/p13_sla_1600.png`, `shots/p13_sla_1280.png`.
- Poprawka: usunąć „Luki silnika” z widoku użytkownika (najwyżej w menu właściciela procesów), komunikat file:// tylko w nagłówku sceny,
  przy wąskim ekranie biblioteka jako lista rozwijana w pasku widoku.

### W16. Przeładowanie i ucięte teksty przy 1280×800
- Ekran: P06 (17 uciętych tekstów: „dotrzym…”, „Cod…”, „termin 0…”, tytuł EC-118), P13 sla (18), P09 (17), P05 lista (22), P10 (tytuły znalezisk ucięte już przy 1600 z otwartym panelem).
- Dowód: `dom_1280.json` pole `clipped`; zrzut `shots/p06_domyslna_1280.png`.
- Poprawka: poniżej 1360 px zwijać panel projektu automatycznie na ekranach dwukolumnowych (P06, P13), karty zegarów w jednym wierszu.

### W17. P11: lista licencji „do sprawdzenia” pomija realne ryzyka, a jedno oznaczenie jest błędne
- Ekran: P11 (karta „Licencje 2 do sprawdzenia”, lista kontrolna BSI), `data.js` `sbomSample`, `shared/p11.js:20`.
- Co jest źle: „do sprawdzenia” tylko LGPL-2.1 (libgcrypt20, biblioteka systemowa obrazu) i NOASSERTION. Pominięte:
  QuestPDF (`LicenseRef-QuestPDF-Community` - licencja Community nie dla firm powyżej progu przychodu), SixLabors.ImageSharp (Six Labors Split
  License), OPC UA .NET Standard oznaczony `RCL-1.0` (to nie jest identyfikator SPDX; dla nieczłonków OPC Foundation stos jest na GPL-2.0).
  Dodatkowo pozycja BSI „Licencje jako identyfikatory SPDX: 2 do sprawdzenia: LGPL-2.1” miesza zgodność formatu z polityką licencji:
  `LGPL-2.1-or-later` jest poprawnym identyfikatorem SPDX, a `RCL-1.0` nie jest.
- Poprawka: polityka licencji (dozwolone / do sprawdzenia / zakazane) osobno od zgodności z TR-03183-2; QuestPDF, ImageSharp, OPC UA do sprawdzenia;
  `LicenseRef-OPC-RCL-1.00` zamiast `RCL-1.0`.

### W18. Brak zadań z GitHuba w całym zestawie
- Ekran: P05 (TentaFlow nie działa, K2), P17 (PR #88 tylko w dzienniku webhooków), P01 dev (MR wyłącznie GitLab).
- Co jest źle: wymaganie „zadania z GitHub i GitLab” jest pokryte tylko po stronie GitLaba; zadanie TF-142 / PR #88 nie ma karty ani panelu.
- Poprawka: tablica TentaFlow (Kanban) z kartą TF-142, PR #88 z checkami, ten sam panel „Kod”.

### W19. P16: uproszczenia procedur oceny zgodności
- Ekran: P16 (podpowiedź przy procedurze, okno „Procedury A / B+C / H”), `shared/p16.js:13`, `:303-305`.
- Co jest źle: „klasa I tylko przy pełnym zastosowaniu norm zharmonizowanych” pomija wspólne specyfikacje i certyfikację min. „substantial”
  (art. 32(2)); „Produkty krytyczne: europejski certyfikat” - tylko jeśli Komisja przyjmie akt delegowany, w przeciwnym razie jak klasa II
  (art. 32(4), art. 8; zestawienie §1.8). Stan norm EN 40000 („opublikowane przez CEN 18.11.2026”) pochodzi ze źródeł wtórnych [W],
  a ekran podaje go bez zastrzeżenia.
- Poprawka: uzupełnić warunki; przy normach dopisać „wg źródeł wtórnych, stan 03.12”.

### W20. Przykłady w `procesy/README.md` sprzeczne z historią
- Plik: `procesy/README.md:273` („linie 4.x i 5.x”), `:364-365` („Solutio (NextApp) 5.4.1, wydanie bezpieczeństwa”).
- Co jest źle: NextApp ma linie 2.3/2.4/2.5.
- Poprawka: „linie 2.3, 2.4, 2.5”, „Solutio (NextApp) 2.3.10, wydanie bezpieczeństwa”.

## Problemy drobne

| ID | Ekran / plik | Co jest źle | Dowód | Poprawka |
|---|---|---|---|---|
| D1 | P20 katalog, `p20.js:401` | „1 opcjonalna · 0 działa” obok dwóch kafli „działa” - wygląda na sprzeczność | zrzut `p20_katalog_1600.png` | „2 z 4 wymaganych działa · 1 opcjonalna” |
| D2 | P17 webhooki | „pipeline pipeline !481”: podwojone słowo, numer pipeline z prefiksem MR „!” | DOM P17 | „pipeline #… (MR !481) zakończony” |
| D3 | P14 kalendarz | pole daty w formacie US „12/04/2026, 05:30 PM” (natywny input zależny od locale) | zrzut `p14_domyslna_1600.png` | własne pole daty `dd.mm.rrrr gg:mm` |
| D4 | P07 wdrozenie | nakładające się etykiety: kamienie milowe, „dziś 03.12” zasłania „30.11”, etykieta zależności NextApp 2.5.0 przecięta liniami | zrzut `p07_wdrozenie_1600.png` | odsunięcie etykiet, etykieta „dziś” pod osią |
| D5 | `data.js:120,125`, P01 | AK = PM + Koordynator zgłoszeń, KD = RM + Tester; SPEC §5 podaje jedną funkcję | DOM P01 (przełącznik „PM / Koordynator zgłoszeń”) | dopisać do SPEC albo usunąć |
| D6 | P08, P13 wydanie | właściciel wydania 2.5.0 „JW Jan”, krok „Bramka bezpieczeństwa” przypisany J. Wójcikowi (DevOps, nieobecny 07-08.12); SPEC: autor KD, decyzja JM | DOM P13 „2.5.0 ¶ Bramka bezpieczeństwa ¶ Jan Wójcik” | bramka: JM, wydanie: KD |
| D7 | P06, P15 | „wydanie poprawki 2.4.3.1” - numer spoza schematu x.y.z linii | DOM P06 | „2.4.4 wcześniej” albo „2.4.3-hotfix.1” |
| D8 | P12 SRP, `p12.js:52` | „Share with the coordinator CSIRT only” - zgłoszenie idzie jednocześnie do CSIRT i ENISA (art. 14(1)) | `p12.js:52` | „Not for further dissemination until …” |
| D9 | P12 | brak informacji, że SRP liczy dziś 72 h od złożenia wczesnego ostrzeżenia (FAQ ENISA, zestawienie §1.4) | DOM P12 | notka przy zegarze 72 h |
| D10 | P16 tentaflow | parafraza motywu 3 („funkcja poboczna … nie przenosi”) pomija, że producent ocenia bezpieczeństwo całości z komponentem, i motyw 4 (dodatkowe funkcje nie wykluczają kategorii) | tekst 2025/2392, motywy 3-4 | rozszerzyć notkę |
| D11 | P13 incydent | „Raport końcowy 21 / 28 dni” bez informacji, że 28 dni przybliża „1 miesiąc” | DOM P13 | podpis „1 miesiąc (liczone ostrożnie jako 28 dni)” |
| D12 | P09 | konto testowe „klient / test.klient” - rola NextApp, łatwo pomylić z zakazanym dostępem klienta do TentaFlow | DOM P09 | podpis „rola NextApp: klient” |
| D13 | P10 (1600, panel otwarty) | tytuły znalezisk ucięte („Obejście autoryzacji …”, „Odczyt poza buforem …”) | zrzut `x_p10_…tentaflow.png` | węższe kolumny Stan/Termin albo dwuwiersz |
| D14 | P03 dodawanie | w jednym przebiegu `pageerror: rr2502 is not defined`, `reading 'fmt'`; nie powtórzyło się (może być w trakcie zmiany) | `dom_1600.json` | sprawdzić po refaktoryzacji |
| D15 | P01 release, P08 | główna akcja P01 Release to link „Wydania”; na P08 jedyna primary przygaszona dla Anny | DOM | primary zgodna z rolą |
| D16 | P15 raport | „3 w toku w terminie (EC-119, EC-117, EC-116)” - EC-119 jest w pauzie | DOM P15 raport | „2 w terminie, 1 w pauzie” |
| D17 | P05 tablica | nowe zgłoszenia WM-43, SW-18 pokazują zegar rozwiązania (26 dni), a liczy się reakcja (6 h 11 min / 7 h 42 min) | DOM P05 | zegar najbliższego celu |
| D18 | P17 repozytoria | brak `gitlab.solutio.pl/dcim/nextapp-docs`, które P03 pokazuje jako synchronizowane webhookiem grupy | DOM P03/P17 | dodać repo do listy |
| D19 | P20, `data.js:506-512` | przypięte wersje starsze niż bieżące wydania: opengrep 1.12.1 (bieżąca 2.1.0, 25.11.2026), cosign 2.6.1 (3.1.6), gitleaks 8.30.0 (8.30.1), ZAP 2.17.0 (2.17.1, 29.11.2026); syft 1.57.2, trivy 0.77.0, grype 0.122.1, osv-scanner 2.7.1 zgodne | GitHub Releases API `releases/latest` | podbić albo pokazać „dostępna nowsza” |
| D20 | P20 | stopka panelu „Wersje i sumy SHA-256 są przypięte w `scripts/versions.env`” - ścieżka repozytorium deweloperskiego w UI administratora | zrzut | „przypięte w paczce wydania TentaFlow” |

## Weryfikacja twierdzeń prawnych i normatywnych

Potwierdzone (zgodne z zestawieniem lub źródłem pierwotnym): terminy art. 14 (24 h / 72 h od powzięcia wiedzy, 14 dni od środka naprawczego
lub łagodzącego, 1 miesiąc od zgłoszenia incydentu) w P12 i `procesy/README.md:451-458`; daty 11.06.2026 / 11.09.2026 / 11.12.2027 (P16);
SRP bez API, tylko angielski, EU Login z MFA (P12, FAQ ENISA [P]); pola SRP (CVE/EUVD, severity, malicious actor, measures, Member States);
CycloneDX 1.6/1.7, SPDX 3.0.1, BSI TR-03183-2 v2.1, CISA 2026 Minimum Elements, VEX jako osobny dokument (P11); mapowanie VEX na P10
(`known_not_affected`/`vulnerable_code_not_in_execute_path` dla CSAF, `not_affected`/`code_not_reachable` i `protected_by_mitigating_control`
dla CycloneDX) - poprawne; klasy zał. III dla tożsamości, VPN (kl. I) i hypervisorów/runtime kontenerów (kl. II) - poprawne;
motyw 3 rozporządzenia 2025/2392 istnieje i dotyczy integrowania komponentu (przykład wbudowanej przeglądarki) - sprawdzone w tekście
z Urzędu Publikacji (https://publications.europa.eu/resource/celex/32025R2392); syft 1.57.2, trivy 0.77.0, grype 0.122.1, osv-scanner 2.7.1 -
zgodne z GitHub Releases.

Do poprawy: K1 (licencja opengrep-rules), W8 (okres wsparcia), W9 (art. 13(10)), W10 (start 14 dni), W11 (kategorie TF i NextApp),
W17 (licencje SBOM), W19 (procedury A/B+C/H, normy), D8, D9, D10, D11, D19.

## Zasady SPEC 1-3 i preferencje właściciela

- Treść od 100 px: wszystkie 69 scen z powłoką mają `.pj-body` na 100 px w 1600×1000 i 1280×800 (P19 bez powłoki). OK.
- Okruszki, nagłówek projektu: brak w DOM. Drugi rząd: tylko P13 przy 1280 (W15).
- Panele: zwijanie Ctrl+\ zapamiętane po przeładowaniu (`floats.cjs`: `side after collapse: closed, after reload: closed`). OK.
- Elementy pływające: menu, karta podglądu, paleta `rgba(…, 0.96)` + `blur(18px)`; okno nieprzezroczyste na tle z `blur(6px)`. OK.
- Poziome przewijanie strony: brak w żadnej scenie. Błędy konsoli: tylko K2 i D14.
- Linki w treści: W13. Jedna główna akcja: W14.
- `clickall.cjs` (bez `--menus`, wybrane ekrany): wyniki w `clickall.log`; P06 55 kontrolek / 0 bez efektu, P12 40 / 0, P15 `zgloszenie` 41 / 0,
  P16 `tentaflow` 30 / 0. Pozostałe ekrany przerwano z braku czasu (ok. 4 min na ekran) - martwe końce znalezione innymi testami: K2 (P05 dla innych projektów), K3 (dane NextApp w TF).

## Pokrycie wymagań właściciela

| Wymaganie | Stan |
|---|---|
| Zadania z GitHub i GitLab | GitLab tak (P05, P06, P17); GitHub tylko integracja i webhooki, brak zadań (W18, K2) |
| SBOM | P11 (+ porównanie, eksporty, lista kontrolna) |
| SSDLC i CRA | P16 (4 widoki + TF), P12, P08 fazy |
| Roadmapa produktu | P07 (horyzonty, oś, Gantt wdrożenia) |
| Procedury BPMN z terminami (SLA, rozwój, podatność/CRA, błąd) | P13 + `procesy/` (6 procedur); błąd terminu w procedurze podatności (W10) |
| SLA z konkretnym klientem | P14 (Energetyka), P15 (pulpit, EC-118, raport) |
| Widoki testera, programisty, PM | P01 (6 ról), P09 (tester), P06 (programista) |
| Dane: płaska tabela, stan, streszczenie po najechaniu, podgląd | P03 (stan przetwarzania z kolorem, karta po 300 ms, scena `podglad`) |
| Moduły włączane w ustawieniach (ML Studio opcjonalne, Dane zawsze) | P04 (ML wyłączone w NextApp, Dane zablokowane, scena `ml`) |
| Narzędzia bezpieczeństwa jako usługi (Docker / natywnie) | P20 (kreator, CI, offline), P04 `narzedzia` |

Luki: zadania GitHub (W18); moduły TF w panelu prowadzą do danych NextApp lub pustej strony (K2, K3).
