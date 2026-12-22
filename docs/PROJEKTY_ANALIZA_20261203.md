# Projekty - analiza założeń i mockupów `projekty-praca-20260929` (2026-12-03)

Raport przed nowym projektem modułu Projekty jako systemu do prowadzenia projektów wewnętrznych
(rozwój produktów) i projektów klientów: zadania połączone z GitHub i GitLab, SBOM, praca zgodna
z SSDLC i CRA, roadmapa produktu, procedury BPMN z terminami (błędy, podatności, rozwój funkcji,
SLA), pilnowanie SLA uzgodnionego z konkretnym klientem, widoki dla programisty, testera i PM.

Stary zestaw `mockups/projekty-praca-20260929/` i jego plany zostają bez zmian jako historia.
Nowe założenia: `docs/PROJEKTY_ZALOZENIA.md`. Nowe mockupy: `mockups/projekty-cykl-20261203/`.

## 0. Wynik w pięciu zdaniach

1. Założenia z planów są w większości prawidłowe i zostają: funkcje w zespole oddzielone od
   uprawnień, macierz uprawnień egzekwowana przez serwer, podprojekty, wiązanie git po kluczu
   zadania, „prawda z git, zamiar z zadań” przy wydaniach, changelog pisany przez model
   i zatwierdzany przez człowieka, SBOM każdego wydania, zegar CRA, agent zawsze rozpoznawalny.
2. Cztery założenia trzeba zmienić, bo blokują cel: **SLA nie zna klienta ani umowy** (plan wprost
   mówi „SLA per klient: nie”), **BPMN jest tylko edytorem statusów** (żadnej procedury z terminami),
   **trzy osobne mechanizmy terminów** (zegar SLA, silnik obowiązków, timery BPMN) oraz **CRA pokryte
   tylko w części obsługi podatności**.
3. Brakuje sterowania tym, co jest w projekcie: ML Studio jest w każdym projekcie, a projekt
   wiedzy, projekt klienta i rozwój produktu potrzebują innych modułów. Jedyny moduł potrzebny
   zawsze to **Dane**.
4. Dane projektu (pliki, repozytoria, linki, specyfikacje) są dziś pogrupowane w „źródła”;
   właściciel chce jednej płaskiej tabeli elementów ze stanem przetworzenia przez RAG.
5. Mockupy mają dobrą treść, ale zły układ: treść zaczyna się w połowie ekranu, 6-8 poziomów
   nawigacji, długie przewijane strony i dane, które nie zgadzają się między ekranami. Nowy zestaw
   powinien użyć szkieletu Notatek 2.0 (cały ekran pracuje, panele zwijane i zapamiętane).

## 1. Źródła

| Co | Gdzie | Uwagi |
|---|---|---|
| Plan pracy zespołu | `docs/PROJECT_STUDIO_WORKFLOW_PLAN.md` (rewizja 0.11) | zadania, workflow, sprinty, wydania, git, roadmapa, zasoby, plan z dokumentów, changelog |
| Plan bezpieczeństwa | `docs/PROJECT_STUDIO_SECURITY_PLAN.md` (rewizja 0.4) | znaleziska, SBOM, VEX, pentesty, PSIRT, CRA, obowiązki, dowody |
| Struktura organizacyjna | `docs/ORG_STRUCTURE_PLAN.md` | przełożeni, zastępcy, eskalacje, prywatność |
| Procesy BPMN | `docs/BPMN_PROCESS_PLAN.md`, `BPMN_B3_PLAN.md`, `BPMN_B4_PLAN.md` | silnik procesów, jedyna część, która jest już zbudowana |
| Compliance Core | `docs/COMPLIANCE_CORE_PLAN.md` | RODO, audyt AI, retencja; nie dotyczy podatności |
| Kontrakt mockupów | `mockups/projekty-praca-20260929/SPEC.md` | 49 ekranów w grupach A-G, P, V |
| Mockupy bazowe | `mockups/projekty-20260723/` | obecne Projekty: wiedza, testy, chat, dokumentacja, ML Studio |

Dwie uwagi o źródłach:
- `docs/SLA_POLITYKI_ADMIN.md` opisuje **limity przepływów i usług AI** (wątki, p95, 429/504),
  a nie SLA klienta. W produkcie byłyby dwie różne „Polityki SLA”. Proponowana nazwa dla tamtych:
  „Limity i progi przepływów”.
- Plan bezpieczeństwa powołuje się na szablony z katalogu `nextapp/CyberSecurity/`, którego nie ma
  w repozytorium NextApp. Treść potrzebna do projektu jest przeniesiona do nowych założeń.

Pełne notatki z analizy (katalog decyzji z odnośnikami do sekcji, ocena każdej grupy, odpowiedzi na
otwarte pytania, audyt każdego ekranu z pomiarami) są w `docs/robocze/projekty-analiza/`.

## 2. Co jest dobre i zostaje

| Obszar | Założenie | Źródło |
|---|---|---|
| Role | funkcje w zespole (PM, Developer, Tester, Security, Release Manager, DevOps, Designer) niezależne od poziomu uprawnień; wiele funkcji na osobę; agent jako członek z funkcją | WF §2 |
| Uprawnienia | macierz obszar × poziom per projekt, egzekwowana przez serwer; niedostępne akcje przygaszone z podpowiedzią, nie ukryte | WF §2.2-2.3 |
| Projekty | drzewo podprojektów (produkt, klient, wdrożenie, utrzymanie), widok „z podprojektami”, przenoszenie zadań z aliasem klucza | WF §1a |
| Zadania | typy (funkcjonalność, błąd, techniczne, bezpieczeństwo, epik), waga oddzielona od priorytetu, rundy testów, przekazanie z komentarzem, historia | WF §4 |
| Kalendarz | godziny pracy, strefa, święta, dni wolne, podgląd przeliczenia terminu | WF §4.2.1, MK-d04 |
| Git | klucz zadania w gałęzi, MR/PR i commicie; konta GitLab przez domenę, GitHub przez „Połącz konto”; automatyczne przejścia po zdarzeniach | WF §7 |
| Wydania | zawartość z git porównana z planem (zgodnie z planem / niescalone / bez planu), bramki wydania, changelog w wariantach (użytkownik, administrator, wewnętrzny) z odnośnikami do zadań | WF §6, §16 |
| Testy | rundy z werdyktami człowieka i agenta, środowiska na wersję, konta testowe per rola | WF §8 |
| Agenci | zawsze rozpoznawalni (kolor, ikona, model), decyzja końcowa przy człowieku, propozycje „Przyjmij / Odrzuć” | WF §9 |
| Roadmapa | plan bazowy i aneksy, przesunięcia z przyczyną i propozycją przeplanowania, zależności i ścieżka krytyczna, widok Teraz / Następnie / Później | WF §13 |
| Bezpieczeństwo | znaleziska z deduplikacją, propozycja VEX od agenta z dowodem z repozytorium i decyzją człowieka, SBOM per wydanie z codziennym sprawdzaniem wersji wspieranych, wyjątki z terminem i środkami kompensującymi, paczki dowodowe | SEC §3-§12 |
| PSIRT | sprawa poufna, zegar 24 h / 72 h / 14 dni, szkic pól do platformy ENISA, lista klientów do powiadomienia | SEC §11, MK-e05 |
| UX | jedna główna akcja na ekran, stopniowe ujawnianie, toast z „Cofnij” zamiast pytań, język ludzki, stałe znaczenie kolorów | SPEC §1 |
| Silnik procesów | timery w kalendarzu roboczym, zdarzenia brzegowe przerywające i nieprzerywające, wiadomości z korelacją, call activity, wielokrotne wykonanie, monitor, symulacja | BPMN §10, B3, B4 |

## 3. Co trzeba zmienić w założeniach

### 3.1 SLA klienta i umowa (krytyczne)

Stan: polityka SLA jest przypięta do projektu, ma jeden cel zegara na wagę i jeden kalendarz.
Plan wprost rozstrzyga „SLA per klient: nie” (WF §0 pkt 8, §18 pyt. 7). Jednocześnie plan każe
modelowi wyciągać SLA i kary z umowy (WF §15), a mockup a07 pokazuje „SLA u klienta”.

Czego brakuje do pilnowania SLA z konkretnym klientem:

| Potrzeba z umowy serwisowej | Stan w planach |
|---|---|
| wielu klientów jednego produktu, różne umowy | brak; klient to tylko węzeł drzewa pod produktem |
| klient z kilkoma produktami w jednej umowie | niemożliwe |
| trzy cele: reakcja, obejście, rozwiązanie | jeden cel |
| priorytet P1-P4 z macierzy wpływ × pilność | tylko waga trzystopniowa |
| godziny wsparcia zależne od priorytetu (P1 24/7, reszta 8x5) | jedna podstawa liczenia |
| kalendarz klienta (święta jego kraju, jego godziny) | brak |
| pauzy z powodem i stroną (czeka na klienta, brak dostępu, okno serwisowe) | pauza bez strony |
| eskalacja po stronie klienta i dostawcy | tylko wewnętrzny łańcuch |
| cel umowny „95% zgłoszeń w terminie w miesiącu”, kredyty, kary | brak |
| raport SLA dla klienta za okres | brak |
| umowa z okresem i aneksami | brak |

Zmiana: Klient, Umowa, Plan SLA i Zgłoszenie klienta jako osobne byty; zgłoszenie klienta
powiązane z błędem w projekcie produktu relacją „rozwiązywane przez”. Szczegóły w założeniach.

### 3.2 Procedury BPMN z terminami (krytyczne)

Stan: plan i mockup D01 używają BPMN do opisania statusów i przejść zadania. Przykładowy diagram
`docs/flows/project-studio-workflow-example.bpmn` nie ma ani jednego timera, zdarzenia brzegowego
ani wiadomości. Nie ma procedury obsługi podatności, błędu ani zgłoszenia klienta. Pomysł „SLA =
timer brzegowy na zadaniu użytkownika” jest niepoprawny: SLA biegnie przez wiele kroków i musi się
zatrzymywać, a timer BPMN pauzy nie ma.

Zmiana: biblioteka procedur organizacji (rozwój funkcji, obsługa błędu, zgłoszenie klienta pod SLA,
podatność z CRA, poważny incydent CRA, wydanie). Zadanie jest instancją procedury, a jego status
i kolumna na tablicy to rzut z instancji. Procedury obowiązkowe (PSIRT, CRA) edytuje tylko właściciel
procesów organizacji. Silnik procesów już jest, więc te procedury można uruchomić najwcześniej.

### 3.3 Jeden zegar terminów (krytyczne)

Stan: trzy mechanizmy (zegar SLA zadań, silnik obowiązków bezpieczeństwa, timery BPMN), a kalendarz
jest przypięty do wersji procesu zamiast do projektu lub umowy.

Zmiana: jedna usługa zegara z pauzą z powodem, wieloma celami na zegar, kalendarzem wybieranym
w chwili liczenia (umowa, potem projekt, potem organizacja) i historią. Korzystają z niej SLA
zgłoszeń, terminy naprawy podatności, zegar CRA, obowiązki i timery procedur.

### 3.4 CRA w całości (krytyczne, termin prawny)

Obowiązki zgłoszeniowe z art. 14 CRA stosuje się od 11.09.2026, czyli już teraz. Pełne
stosowanie od 11.12.2027. Plan ma PSIRT dopiero w fazie F2.

| Obowiązek | Pokrycie w planach |
|---|---|
| podatność aktywnie wykorzystywana: wczesne ostrzeżenie 24 h, zgłoszenie 72 h, raport końcowy do 14 dni od udostępnienia środka naprawczego | dobre (zegar, szkic pól); trzeba liczyć także od środka zaradczego, nie tylko od wydania |
| poważny incydent: 24 h, 72 h, raport końcowy do 1 miesiąca od zgłoszenia 72-godzinnego | **brak** |
| informowanie użytkowników o podatności i incydencie, w miarę możliwości w formacie maszynowym | częściowe (lista klientów z pola podprojektu, nie z rejestru instalacji) |
| SBOM, identyfikacja komponentów | dobre |
| naprawa bez zwłoki, poprawki bezpieczeństwa oddzielnie od funkcjonalnych | częściowe (brak wydań bezpieczeństwa i backportów) |
| polityka skoordynowanego ujawniania (CVD), punkt kontaktowy | **brak** (jest tylko obowiązek `security.txt`) |
| publiczne ujawnienie naprawionych podatności (advisory) | **brak** kanału publikacji |
| okres wsparcia z uzasadnieniem, podawany przy sprzedaży | częściowe |
| dostępność poprawek przez min. 10 lat lub do końca wsparcia | **brak** |
| zgłoszenie podatności w komponencie do jego opiekuna | **brak** |
| wymagania zasadnicze Załącznika I część I jako kontrole z dowodami | **brak** (tylko szablon dokumentu) |
| dokumentacja techniczna (Załącznik VII), ocena zgodności, deklaracja UE, CE | **brak** struktury |
| istotna modyfikacja produktu (ponowna ocena) | **brak** |

Stan regulacji na grudzień 2026 (szczegóły ze źródłami: `docs/robocze/projekty-analiza/regulacje-cra-ssdlc-sbom.md`):
platforma ENISA SRP działa od 11.09.2026 (wersja 1.5 od 01.12.2026), bez API, tylko po angielsku,
z EU Login i MFA; wytyczne Komisji C/2026/6013 doprecyzowują okres wsparcia i chwilę „powzięcia
wiedzy”; żadna norma zharmonizowana do CRA nie jest jeszcze w Dz.U.; SBOM według BSI TR-03183-2 v2.1
(CycloneDX 1.6+ albo SPDX 3.0.1+, bez informacji o podatnościach) i CISA 2026 Minimum Elements.

### 3.5 SSDLC jako fazy, nie tylko skanery (ważne)

Plan ma skanery i bramki przy MR i tagu. Brakuje faz (wymagania, projekt, implementacja,
weryfikacja, wydanie, utrzymanie) z kryteriami wyjścia, wymagań bezpieczeństwa śledzonych do
testów, mapy praktyk na NIST SSDF, OWASP SAMM i IEC 62443-4-1 (ta ostatnia ważna dla klientów
z energetyki), konfiguracji domyślnej przed wydaniem i provenance jako bramki.

### 3.6 Wiele wersji, wiele produktów (ważne)

Zadanie ma jedno pole wersji naprawczej, więc backportu do 2.3, 2.4 i 2.5 nie da się zapisać.
Wydanie jest opisane trzema różnymi bytami w dwóch planach. Sprawa PSIRT należy do jednego projektu,
choć podatność wspólnej biblioteki dotyka kilku produktów. „Wersja u klienta” to pole podprojektu
zamiast rejestru instalacji.

### 3.7 GitHub i GitLab nie są symetryczne (ważne)

PR kontra MR, check runs kontra commit status, jeden webhook GitHub App kontra webhook na projekt,
eksport SBOM z GitHuba, funkcje GitLaba zależne od planu licencji (dependency list, approval rules,
security dashboard). Plan traktuje oba tak samo i zakłada adres webhooka per projekt, co nie pasuje
do GitHub App. Brak decyzji o imporcie alertów Dependabota i GitLaba oraz o Issues.

### 3.8 Sterowanie zawartością projektu (nowe wymaganie właściciela)

Każdy projekt pokazuje dziś te same zakładki, a ML Studio jest zawsze. Projekt wiedzy, projekt
klienta, rozwój produktu i projekt ML potrzebują różnych modułów. Plan ma „funkcje projektu”
(MK-d03) w ustawieniach jednego projektu programistycznego, bez szablonów typów projektu i bez
modułów spoza wytwarzania (Dane, Chat, Dokumentacja, ML Studio, Umowa i SLA).

Zmiana: projekt składa się z modułów włączanych w ustawieniach. **Dane są zawsze włączone.** Reszta,
w tym ML Studio, jest opcjonalna. Szablon przy tworzeniu projektu ustawia moduły na start. Wyłączenie
modułu ukrywa go bez usuwania danych.

### 3.9 Dane projektu jako tabela elementów (nowe wymaganie właściciela)

Dziś dane to „źródła” różnych rodzajów: dokument, ZIP, repozytorium, URL, specyfikacja API, każde
z własną grupą plików, osobny widok „Pliki” i osobny „Przeszukaj”. Właściciel chce jednej tabeli:
nazwa, typ (plik, repozytorium, link, ...), data dodania, stan przetworzenia przez RAG, streszczenie
po najechaniu lub w okienku, a później podgląd dokumentu. Propozycja kolumn i zachowania jest
w założeniach (sekcja Dane).

## 4. Co jest nie tak w starych mockupach

Pomiary na zrzutach 1600 × 1000 (pełne wyniki: `docs/robocze/projekty-analiza/audyt-mockupow.md`):

| Problem | Przykład |
|---|---|
| Treść zaczyna się na 392-506 px z 1000 | nagłówek projektu 150-176 px powtórzony na 40 ekranach, ramka z opisem ekranu, margines 40 px |
| Kontener ograniczony do 1440 px | obszar pracy ma 1150 px nawet na szerokim monitorze |
| Długie strony zamiast paneli | karta zadania A03 ma 3,3 wysokości ekranu, PSIRT E05 2,3 |
| 6-8 poziomów nawigacji | sidebar, okruszki, nagłówek projektu, 10 zakładek, przełącznik widoków, rząd filtrów, drugi rząd filtrów |
| Martwe końce | 19-30 linków `href="#"` na ekran, zakładka Roadmapa w NextApp przenosi do innego projektu, Ustawienia podmieniają zakładki projektu na własny pasek |
| Mało danych na ekranie | tablica pokazuje 4,3 z 6 kolumn, lista zadań 4,5 wiersza |
| Liczby się nie zgadzają | bramka bezpieczeństwa 2.5.0 zielona w B05 i czerwona w E07; High: 0 w B03 i 3 w E03; termin NA-231 10:10 i 14:00 |
| Niejednoznaczne słowa | „funkcja” to raz rola osoby, raz włączany obszar projektu; „MR” także dla GitHuba |

Najlepsze wzorce, które warto przenieść: płótno z paletą i inspektorem (D01), tabela z panelem
szczegółów obok (E04), zegar CRA (E05), podgląd przeliczenia terminu (D04), porównanie git z planem
(B05), „Na dziś” najwyżej 5 pozycji (A01).

Przyczyna większości problemów: zasada z września „rozszerzaj Projekty, nie projektuj od nowa”
wymusiła stary nagłówek, stare zakładki i przewijaną stronę.

## 5. Pokrycie wymagań właściciela

| Wymaganie | Stare mockupy | Stare założenia | Nowy zestaw |
|---|---|---|---|
| zadania, tablica, backlog | tak | tak | tak, w panelach |
| GitHub i GitLab | częściowo (brak MR/PR i pipeline przy zadaniu) | tak, bez różnic dostawców | tak, z jawnymi różnicami |
| SBOM | częściowo (CycloneDX) | tak | CycloneDX i SPDX, VEX, porównanie wersji |
| SSDLC | skanery i bramki | skanery i bramki | fazy z bramkami i mapą na ramy |
| CRA | zegar podatności | zegar podatności | podatności, incydenty, CVD, dokumentacja, ocena zgodności, okres wsparcia |
| roadmapa produktu | nie (C02 pokazuje wdrożenie) | jeden model | roadmapa produktu ze zobowiązaniami wobec klientów i liniami wsparcia, osobno harmonogram wdrożenia |
| procedury BPMN z terminami | nie | nie | sześć procedur z terminami i widok przebiegu |
| SLA per klient | nie | nie (decyzja D5) | klient, umowa, plan SLA, raport dla klienta |
| tester | środowiska | tak | runda testów wydania, kolejka retestów |
| programista | częściowo | tak | „Moja praca” w układzie programisty: MR/PR, review, czerwone checki |
| PM | zasoby, roadmapa | tak | portfel, SLA klientów, wydania, ryzyka |
| moduły projektu, ML Studio opcjonalne | nie | częściowo | tak, szablony typów projektu |
| dane jako tabela | nie (źródła w grupach) | nie | tak |

## 6. Decyzje przyjęte w nowym projekcie

Podjęte przez właściciela 2026-12-03:
- W1. Projekt jest podstawową jednostką pracy: projekty wewnętrzne (rozwój produktu) i projekty
  klientów.
- W2. Obecne funkcje Projektów (dane, wiedza, chat, testy, dokumentacja) zostają.
- W3. Dane projektu to płaska tabela elementów ze stanem RAG, streszczeniem i podglądem.
- W4. Zawartość projektu jest sterowana modułami w ustawieniach; ML Studio jest opcjonalne; Dane są
  zawsze.
- W5. SLA uzgodnione z konkretnym klientem (odwrócenie decyzji D5 z planu pracy zespołu).
- W6. Procedury BPMN z terminami: rozwój funkcji, błąd, zgłoszenie klienta pod SLA, podatność i CRA.
- W7. Klient nie ma dostępu do TentaFlow (bezpieczeństwo, separacja). Ewentualny panel klienta
  powstanie jako osobna aplikacja zintegrowana przez API. Komunikacja z klientem: e-mail, raport SLA
  w PDF, advisory.
- W8. SBOM i skany generujemy sami, niezależnie od GitLaba i GitHuba.
- W9. Produkty: Solutio (NextApp) i TentaFlow. Wstępna klasyfikacja CRA i opis procedur oceny
  zgodności (moduł A, B+C, H) są w założeniach, sekcje 12.1-12.2.

Przyjęte jako domyślne (do potwierdzenia, nie blokują mockupów):
- P1. Klient jest bytem organizacji (nie węzłem drzewa projektów), z opcjonalnym powiązaniem do firmy
  w addonie Kontakty.
- P2. PSIRT jest na poziomie organizacji (sprawa może dotyczyć kilku produktów), zadania naprawcze
  w projektach produktów.
- P3. Wysyłka zgłoszeń CRA przez platformę ENISA ręczna (system przygotowuje treść i pilnuje terminu,
  człowiek wysyła i wpisuje numer potwierdzenia).
- P4. „Funkcja” oznacza wyłącznie rolę osoby w projekcie; włączane części projektu to „moduły”.

## 7. Pytania do właściciela

| Nr | Pytanie | Rekomendacja |
|---|---|---|
| 1 | Kategoria CRA produktów | wstępnie obie domyślne (moduł A); dla TentaFlow udokumentować, dlaczego tożsamość, mesh i sterowanie kontenerami nie są podstawową funkcją (założenia 12.2); potwierdzić z osobą odpowiedzialną za zgodność |
| 2 | Który CSIRT jest koordynatorem (siedziba główna w Polsce: CSIRT NASK / CERT Polska)? | przyjąć z ustawień organizacji |
| 3 | Szacowanie w punktach czy godzinach? | ustawienie projektu; godziny dla utrzymania i wdrożeń, punkty dla rozwoju produktu |

## 8. Kolejność wdrożenia (proponowana)

1. Teraz, bo obowiązuje prawo: procedura podatności i incydentu z art. 14 na istniejącym silniku BPMN,
   rejestr spraw PSIRT, CVD i punkt kontaktowy, ręczna wysyłka do platformy ENISA.
2. Moduły projektu i Dane jako tabela (szybki zysk dla każdego projektu, w tym ML Studio jako moduł).
3. Usługa zegara, klient, umowa, plan SLA, zgłoszenie klienta i jego procedura, trwałe powiadomienia
   i e-mail.
4. Zadania jako instancje procedur, tablica i lista z rzutu instancji, uprawnienia do instancji
   z macierzy projektu.
5. Integracja git (GitHub App i GitLab) i wydania jako jeden byt z liniami wsparcia i backportami.
6. SBOM, znaleziska, VEX.
7. Zgodność CRA i SSDLC (macierz Załącznika I, fazy, dokumentacja techniczna, ocena zgodności)
   przed 11.12.2027.
8. Roadmapa produktu ze zobowiązaniami, sprinty, changelog, zasoby, plan z dokumentów.
