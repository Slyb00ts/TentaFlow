# Procedury referencyjne modułu Projekty (BPMN 2.0)

Siedem wykonywalnych procesów BPMN 2.0 dla cyklu życia produktu i klienta w Projektach
TentaFlow: rozwój funkcji (SSDLC), obsługa błędu, zgłoszenie klienta pod SLA, podatność (PSIRT
i CRA), poważny incydent (CRA), wydanie oraz akceptacja budżetu oferty handlowej. Pliki `.bpmn` są źródłem prawdy; rysunki `.svg` powstają
z ich DI generatorem `render.cjs`, więc nie rozjeżdżają się z modelem.

Przykłady w tekście dotyczą produktów **Solutio (NextApp)** (DCIM, nieruchomości, BMS na
Modbus/BACnet/SNMP) i **TentaFlow**.

## Pliki

| Plik | Proces (`process id`) | Przestrzeń nazw |
|---|---|---|
| `rozwoj-funkcji.bpmn` / `.svg` | `RozwojFunkcji` | `https://tentaflow.app/procesy/rozwoj-funkcji` |
| `obsluga-bledu.bpmn` / `.svg` | `ObslugaBledu` | `https://tentaflow.app/procesy/obsluga-bledu` |
| `zgloszenie-klienta-sla.bpmn` / `.svg` | `ZgloszenieKlientaSla` | `https://tentaflow.app/procesy/zgloszenie-klienta-sla` |
| `podatnosc-psirt-cra.bpmn` / `.svg` | `PodatnoscPsirtCra` | `https://tentaflow.app/procesy/podatnosc-psirt-cra` |
| `incydent-cra.bpmn` / `.svg` | `IncydentCra` | `https://tentaflow.app/procesy/incydent-cra` |
| `wydanie.bpmn` / `.svg` | `Wydanie` | `https://tentaflow.app/procesy/wydanie` |
| `akceptacja-budzetu.bpmn` / `.svg` | `AkceptacjaBudzetu` | `https://tentaflow.app/procesy/akceptacja-budzetu` |
| `render.cjs` | generator SVG (Node, bez zależności) | - |

Regeneracja rysunków: `node render.cjs` (wszystkie) albo `node render.cjs wydanie` (jeden).

## Format plików i zgodność

- Pliki są w formacie **ścisłego importera TentaFlow** (`tentaflow-core/src/processes/bpmn.rs`):
  rozszerzenia `tentaflow:` (`https://tentaflow.app/bpmn/1`), wyrażenia CEL
  (`https://cel.dev/spec`), zmienne procesu w `tentaflow:variables`, strefa `Europe/Warsaw`
  i kalendarz roboczy w `tentaflow:workCalendar` (pn-pt 8:00-16:00, święta ustawowe PL).
- DI ma dwie płaszczyzny, bo tego wymaga silnik: **pierwsza** płaszczyzna procesu (tory, węzły,
  przepływy, ciała podprocesów), **druga** płaszczyzna kolaboracji (pule i przepływy
  wiadomości). Podprocesy są zwinięte (`isExpanded="false"`), a ich ciała leżą na tej samej
  płaszczyźnie procesu, pod pulami (na rysunku jako panele „Podproces: …”).
- **Camunda Modeler / bpmn-js 17**: pliki otwierają się bez błędów; widać tory, węzły i ciała
  podprocesów (bpmn-js przenosi je do osobnych widoków podprocesów). Ostrzeżenia, które zostają:
  `messageRef="tns:…"` na zadaniach wysłania i odbioru (ścisły importer wymaga tu QName, bpmn-js
  go nie rozwiązuje) oraz przepływy wiadomości do elementów wewnątrz podprocesów („not yet
  drawn”). Uwaga: zapis pliku w Camunda Modelerze doda atrybuty `exporter` i elementy
  `bpmn:incoming`/`outgoing`, których ścisły importer nie przyjmie - poprawki wprowadzamy
  w edytorze TentaFlow albo w XML.
- **Identyfikatory zastępcze.** Cele wiadomości i wywołania procesów wymagają w silniku UUID
  definicji. W plikach są zastępcze identyfikatory, do podmiany na rzeczywiste przy instalacji:

| Definicja | Zastępczy `definition_id` |
|---|---|
| rozwoj-funkcji | `0f0c0de0-0000-4000-8000-000000000001` |
| obsluga-bledu | `0f0c0de0-0000-4000-8000-000000000002` |
| zgloszenie-klienta-sla | `0f0c0de0-0000-4000-8000-000000000003` |
| podatnosc-psirt-cra | `0f0c0de0-0000-4000-8000-000000000004` |
| incydent-cra | `0f0c0de0-0000-4000-8000-000000000005` |
| wydanie | `0f0c0de0-0000-4000-8000-000000000006` |

- **Integracje bez implementacji.** Zadania usług, dla których w TentaFlow nie ma jeszcze bloku,
  przepływu ani narzędzia (zegar SLA, powiadomienia e-mail, skany własne, rejestr umów
  i instalacji, publikacja CSAF/VEX), mają `implementation="unbound"` z opisem w `origin`.
  Import je przyjmuje, edytor oznacza je jako „wymaga uwagi”, a publikacja odmawia
  (`UNBOUND_IMPLEMENTATION`) do czasu wskazania przepływu albo narzędzia. To celowe: proces nie
  udaje, że integracja istnieje.
- **Agenci do utworzenia** (zadania `implementation="agent"`, istnienie sprawdza publikacja):
  `agent-review`, `agent-security`, `agent-testujacy`, `agent-eksplorator`,
  `agent-psirt-triage`. Każdy kończy pracę narzędziem `core.task_complete` i zwraca co najmniej
  `verdict` albo `summary`; weryfikacja wyniku to warunek CEL.

## Decyzje właściciela uwzględnione w modelach

1. **Klient nie ma dostępu do TentaFlow.** Zgłoszenie przychodzi e-mailem, telefonem albo
   z monitoringu i rejestruje je Koordynator zgłoszeń. Pula „Klient” zostaje, ale wymiana idzie
   e-mailem: wiadomości BPMN `customer.reply`, `customer.workaround_answer`,
   `customer.acceptance` wpisuje koordynator albo odbiera integracja poczty. W przyszłości może
   dojść osobny panel klienta jako odrębna aplikacja zintegrowana przez API; wtedy te same
   wiadomości przyjdą z panelu, bez zmiany procesu.
2. **Skany i SBOM są własne.** Bramki SAST, sekretów, SCA i SBOM wykonują narzędzia TentaFlow
   (semgrep, gitleaks, trivy/grype + osv-scanner, syft/cdxgen) w kontenerach albo w CI
   z odesłaniem wyniku (`scan.finished`). Od dostawcy git bierzemy tylko zdarzenia: MR/PR
   otwarty, scalony, pipeline zakończony, tag.
3. Nazwy produktów: „Solutio (NextApp)” i „TentaFlow”.

## Legenda rysunków

| Element | Wygląd |
|---|---|
| Tor (funkcja w projekcie) | cienka ramka `rgba(255,255,255,.08)`, nazwa pionowo |
| Pula zewnętrzna (Klient, ENISA, upstream) | pas z nazwą pośrodku; w panelach podprocesów powtórzona jako przerywany pas „(ten sam uczestnik)” - tylko rysunek |
| Zadanie | zaokrąglony prostokąt `#0f1330` / `#2a3170`, ikona w rogu: człowiek (użytkownik), koło zębate (usługa), iskry `#2dd4bf` (agent), koperta (wysłanie / odbiór), kartka (skrypt CEL), kwadrat z plusem (wywołanie procesu, gruba ramka) |
| Integracja bez implementacji | przerywana ramka (`data-unbound="true"`) |
| Eskalacja | różowa ramka `#f472b6` i strzałka w górę (zadania o nazwie „Eskalacja: …”) |
| Zdarzenia | start `#34d399`, koniec `#fb7185`, timer `#fbbf24` z tarczą, wiadomość `#60a5fa`, błąd z błyskawicą, link (pętla rund) `#a5b4fc`; przerywany pierścień = zdarzenie brzegowe nieprzerywające |
| Bramki | romby: X wyłączna, + równoległa, O inkluzywna, pięciokąt w kołach oparta na zdarzeniach |
| Przepływy | szare `#6b7299` ze strzałką, ukośnik = przepływ domyślny, etykiety warunków wyliczone z CEL („tak” / „nie” dla bramek-pytań) |
| Podproces | zwinięty prostokąt z plusem; ciało w panelu „Podproces: …” pod pulami |

Atrybuty dla mockupu: każdy element ma `data-id` z identyfikatorem BPMN (węzły, przepływy, tory,
pule), panele `data-body-of`, timery `data-working-seconds` / `data-duration`, zdarzenia
wiadomości `data-message` (nazwa wiadomości), brzegowe `data-attached-to` i
`data-interrupting`, agenci `data-agent`. Klasy `is-active` i `is-done` na grupie z `data-id`
podświetlają bieżący i zakończony krok (styl jest w `<defs>`).

## Wspólne zasady

- **Kalendarz.** Jeden kalendarz na definicję: „Kalendarz zespołu: pn-pt 8-16, święta PL”
  (`holiday_policy: PolandStatutory`). Timery `workingDuration` liczą **godziny pracy** (dzień
  roboczy = 8 h), timery `timeDuration` liczą czas **całodobowy**. Terminy SLA klienta liczy
  usługa zegara SLA w kalendarzu z umowy, nie silnik.
- **Pętle rund** są zdarzeniami linku (`Do poprawek` → `Poprawki`), bo silnik nie dopuszcza
  cykli w grafie poza linkami; licznik `round` i bramka „Limit rund?” zamykają pętlę.
- **Wiadomości i korelacja** (nazwa wiadomości → klucz korelacji):

| Wiadomość | Źródło | Klucz | Odbiorcy |
|---|---|---|---|
| `git.mr_opened`, `git.mr_merged`, `git.pipeline_finished` | webhook dostawcy git (gałąź `<KLUCZ>-…`) | klucz zadania (`taskKey`, `bugKey`) | rozwoj-funkcji, obsluga-bledu |
| `scan.finished` | runner skanów TentaFlow | `scanJobId` | rozwoj-funkcji, obsluga-bledu, wydanie |
| `release.published` | wydanie (4 wysyłki wielokrotne) | klucz pozycji z zakresu wydania | rozwoj-funkcji (`taskKey`), obsluga-bledu (`bugKey`), zgloszenie-klienta-sla (`ticketId`), podatnosc-psirt-cra (`vulnId`) |
| `sla.reaction.warning` / `.breached`, `sla.workaround.*`, `sla.resolution.*`, `sla.deadline_recalculated` | usługa zegara SLA | `ticketId` | zgloszenie-klienta-sla |
| `customer.reply`, `customer.workaround_answer`, `customer.acceptance` | koordynator lub integracja poczty | `ticketId` | zgloszenie-klienta-sla |
| `psirt.report` | security@, skaner/SBOM, upstream, monitoring, incydent | start instancji (`vulnId` w treści) | podatnosc-psirt-cra |
| `psirt.measure_available` (`kind`: `fix` / `mitigation`) | ta sama instancja PSIRT: po wydaniu poprawki i po publikacji środka łagodzącego | `vulnId` | podatnosc-psirt-cra (podproces raportu końcowego, tylko pierwsza wiadomość) |
| `incident.signal` | monitoring, SOC, koordynator | start instancji | incydent-cra |

---

## 1. Rozwój funkcji (SSDLC) - `rozwoj-funkcji.bpmn`

**Cel.** Funkcja przechodzi od analizy do wydania z bezpieczeństwem wbudowanym w każdy etap:
klasyfikacja wpływu, model zagrożeń, przegląd innej osoby, bramki automatyczne, testy
człowieka i agenta. Przykład: „Solutio (NextApp): eksport punktów BACnet do raportu DCIM”.

**Wejście:** `taskKey`, `title` (start instancji z karty zadania). **Wyjście:** `releasedVersion`,
koniec „Wydane” albo „Wstrzymane” (decyzja PM po limicie rund).

**Tory:** PM, Security / PSO, Developer, Tester, Release Manager, DevOps, Automat (CI
i skanery), Agent (Agent review, Agent security, Agent testujący).

**Kroki**
1. *Analiza i wymagania* (PM): kryteria akceptacji, `securityImpact` (`none` / `low` /
   `high`), `uiNeeded`.
2. *Model zagrożeń* (Security) - tylko przy `securityImpact == 'high'`.
3. *Projekt UI (Designer)* - opcjonalnie (`uiNeeded`); w projekcie z funkcją Designer może to
   być osobny tor.
4. *Implementacja na gałęzi `<KLUCZ>-…`* (Developer) → odbiór *MR/PR otwarty*.
5. *Weryfikacja zmian* (bramka inkluzywna, równolegle):
   - *Agent review* → *Code review (inna osoba)*,
   - *Pipeline zakończony* (testy jednostkowe z CI) → *Skany własne* (semgrep, gitleaks,
     trivy/grype, osv-scanner) → *Wyniki skanów* → skrypt *Bramki* (`gatesPassed`),
   - *Agent security: przegląd zmian* - tylko przy `securityImpact == 'high'`.
6. *Weryfikacja zaliczona?* → *MR scalony* → *Wdrożenie na środowisko testowe* (DevOps) →
   równolegle *Testy funkcjonalne* (Tester) i *Agent testujący: E2E i eksploracja*.
7. *Testy zaliczone?* → *Gotowe do wydania: wersja docelowa* (Release Manager) → *Wydanie
   opublikowane* (`release.published`, klucz `taskKey`) → koniec „Wydane”.
8. Runda powrotu: „nie” na 6 lub 7 → *Runda +1* → *Limit rund?* (`round >= maxRounds`,
   domyślnie 5) → *Decyzja PM: przekroczony limit rund* albo link *Do poprawek* →
   *Wprowadź poprawki (push do MR)* → ponowna weryfikacja.

**Terminy:** brak timerów w modelu (terminy zadań wynikają z planu sprintu i wersji).

**Zmienne:** `taskKey`, `acceptanceCriteria`, `securityImpact`, `uiNeeded`, `threatModelRef`,
`mrUrl`, `reviewApproved`, `pipeline{unitTests, commit}`, `scanJobId`,
`scans{sast, secrets, sca}`, `gatesPassed`, `securityVerdict`, `testEnvUrl`, `testerVerdict`,
`agentTestVerdict`, `round`, `maxRounds`, `targetVersion`, `releasedVersion`.

**Poufność:** brak; przy `securityImpact == 'high'` treść modelu zagrożeń i werdykt agenta
security są wrażliwe - agent powinien działać na modelu lokalnym.

## 2. Obsługa błędu produktu - `obsluga-bledu.bpmn`

**Cel.** Wewnętrzny błąd produktu od rejestracji do gotowej poprawki z backportem do linii
wspieranych, z wewnętrznym terminem OLA według wagi. Przykład: „TentaFlow 0.4: zawieszenie
odbioru SNMP trap w module BMS Solutio”.

**Wejście:** `bugKey`, `reportedBy` (`human` / `automat` / `agent` / `linked`), opcjonalnie
`sourceTicket`, `fixLine`, `backportLines`, `confidential`, `waitForRelease`.
**Wyjście:** `fixCommit`, `backportResults`, `releasedVersion`; koniec „Duplikat”, „Wydany”,
„Gotowy (wydanie w procesie nadrzędnym)” albo „Wstrzymany”.

**Tory:** Tester, PM, Developer, Automat (CI i skanery), Agent (Agent eksplorator); w ciele
podprocesu: Developer, Tester, Automat, Agent testujący.

**Kroki**
1. *Źródło zgłoszenia*: *Rejestracja błędu* (człowiek), *Przyjęcie zgłoszenia automatu*
   (monitoring, testy), *Agent eksplorator: opis i kroki*; `linked` (wywołanie z procesu
   nadrzędnego) pomija rejestrację.
2. *Weryfikacja i deduplikacja* (Tester) → *Duplikat?* → *Połącz z istniejącym zgłoszeniem*.
3. *Waga i wersje: dotknięte i docelowe* (PM): `severity` (`critical` / `major` / `minor`),
   `affectedVersions`, `targetVersions`, `fixLine`, `backportLines`.
4. Podproces *Naprawa i weryfikacja*: poprawka na gałęzi `<KLUCZ>-…` → równolegle code review
   i bramki (pipeline + skany własne) → retest (Tester) i *Agent testujący: regresja* →
   *Backport potrzebny?* → *Backport do linii* (wielokrotne wykonanie równoległe po
   `backportLines`). Runda powrotu przez link *Do poprawki*; po limicie rund błąd
   `ROUND_LIMIT` → *Decyzja PM: limit rund*.
5. *Czeka na wydanie?* (`waitForRelease`) → *Wydanie opublikowane* (klucz `bugKey`).

**Terminy (OLA, wewnętrzne, kalendarz roboczy):** trzy nieprzerywające timery brzegowe na
podprocesie, liczone od wejścia do naprawy:

| Timer | Termin | Kalendarz | Eskalacja |
|---|---|---|---|
| `Ola_Critical` | 1 dzień rob. (8 h pracy) | roboczy | *Eskalacja OLA do PM*, gdy `severity == 'critical'` |
| `Ola_Major` | 5 dni rob. | roboczy | gdy waga co najmniej istotna (ponowna eskalacja krytycznych) |
| `Ola_Minor` | 15 dni rob. | roboczy | zawsze |

Timer jest rozbrajany, gdy naprawa się kończy; bramka po timerze wybiera, czy ten próg dotyczy
wagi błędu (silnik nie ma timera z terminem z wyrażenia - zob. luki).

**Zmienne:** `bugKey`, `product`, `reportedBy`, `sourceTicket`, `confidential`, `waitForRelease`,
`duplicate`, `severity`, `affectedVersions`, `targetVersions`, `fixLine`, `backportLines`, `round`,
`maxRounds`, `fixCommit`, `backportResults`, `releasedVersion`.

**Poufność:** gdy wywołanie przychodzi z procesu podatności, `confidential == true` - treść
zgłoszenia i kroki agentów powinny pozostać w obszarze `security.confidential` i na modelu
lokalnym (silnik tego nie wymusza - zob. luki).

## 3. Zgłoszenie serwisowe klienta (SLA) - `zgloszenie-klienta-sla.bpmn`

**Cel.** Zgłoszenie klienta pod umowę SLA z trzema celami (reakcja, obejście, rozwiązanie),
pauzą „czeka na klienta”, obejściem z akceptacją, poprawką w produkcie i odbiorem. Przykład:
„Klient X, Solutio (NextApp) DCIM: brak odczytów Modbus z PDU w serwerowni B”.

**Wejście:** zgłoszenie e-mailem, telefonem albo z monitoringu rejestrowane przez koordynatora.
**Wyjście:** zamknięte zgłoszenie (`acceptance`: potwierdzony albo milczący odbiór), ankieta,
raport dotrzymania SLA w usłudze zegara; alternatywnie „Zamknięte bez odpowiedzi”.

**Tory:** pula Klient (e-mail, telefon); Koordynator zgłoszeń (Service Desk), PM, Developer,
DevOps, Automat (zegar SLA, powiadomienia). Ciała podprocesów: Koordynator, Developer, Automat
oraz Developer, DevOps, Automat.

**Kroki**
1. *Rejestracja: e-mail, telefon, monitoring* (koordynator) → *Kwalifikacja: produkt, umowa,
   wpływ, pilność* → skrypt *Priorytet P1-P4: wpływ × pilność* (macierz niżej).
2. *Start zegara SLA* - usługa zegara liczy od chwili rejestracji, w kalendarzu i macierzy
   z umowy (`contractId`), zwraca `slaTargets` (termin i próg ostrzeżenia każdego celu).
3. *Pierwsza odpowiedź klientowi* → *Cel reakcji osiągnięty*. Na zadaniu: *Reakcja: 75%
   czasu* → *Ostrzeżenie do koordynatora*; *Reakcja: przekroczona* → *Eskalacja: reakcja
   przekroczona* (PM, kierownik, kontakt eskalacyjny klienta e-mailem).
4. Podproces *Diagnoza i obejście* z brzegowymi zdarzeniami celów *obejście* i *rozwiązanie*
   (ostrzeżenie 75% → koordynator, przekroczenie → PM, kierownik, kontakt klienta) oraz
   *Termin przeliczony* (aktualizuje `slaTargets`). W środku:
   - *Diagnoza* → *Potrzebne dane od klienta?* → *Wyślij pytanie do klienta (e-mail)* →
     *Pauza zegara SLA* → *Odpowiedź klienta* (`customer.reply`) → *Wznowienie zegara SLA* →
     link *Wróć do diagnozy*. Na odpowiedzi: po **3 dniach rob.** *Przypomnienie do klienta*
     (nieprzerywający), po kolejnych **5 dniach rob.** (8 od pytania) błąd
     `NO_CUSTOMER_REPLY` → *Zamknięcie: brak odpowiedzi* zgodnie z umową.
   - *Jest obejście?* → *Dostarcz obejście klientowi* → *Cel obejścia osiągnięty* → wyścig:
     *Odpowiedź klienta ws. obejścia* (`customer.workaround_answer`) albo **5 dni rob.**
     ciszy = *Akceptacja milcząca*; odrzucenie ustawia `fixNeeded`.
5. *Potrzebna poprawka?* → podproces *Poprawka i wdrożenie* (brzegowe: cel rozwiązania i termin
   przeliczony): wywołanie `obsluga-bledu` (`reportedBy='linked'`, `waitForRelease=false`) →
   *Wydanie opublikowane* (klucz `ticketId`) → *Wdrożenie u klienta* (DevOps, e-mail).
6. *Cel rozwiązania osiągnięty* → wyścig *Odbiór potwierdzony* (`customer.acceptance`) albo
   **10 dni rob.** = *Odbiór milczący (z umowy)* → *Zatrzymanie zegara SLA* → *Zamknięcie
   zgłoszenia i ankieta*.

**Zegar SLA jako osobna usługa.** Terminy celów zależą od priorytetu, umowy i kalendarza
klienta oraz przesuwają się po pauzie i zmianie priorytetu. Silnik ma tylko timery o stałej
wartości, więc „timery” celów SLA są w modelu **zdarzeniami brzegowymi wiadomości** od usługi
zegara (`sla.<cel>.warning` przy 75% czasu, `sla.<cel>.breached` w terminie). Usługa sama
przelicza terminy po pauzie lub zmianie priorytetu i wysyła `sla.deadline_recalculated`, który
w modelu jest nieprzerywającym zdarzeniem brzegowym *Termin przeliczony* na każdej fazie
(odpowiednik podprocesu zdarzeniowego, którego silnik nie wykonuje). Mockup pokazuje termin przy
zdarzeniu z `slaTargets`. Uwaga: `crate::sla` w kodzie to limity wywołań (polityki
dostępu), nie zegar umów; plan Projektów (`PROJECT_STUDIO_WORKFLOW_PLAN.md` §4.2) zakłada
polityki SLA per projekt bez umów per klient - ta procedura wymaga umów per klient.

**Zmienne:** `ticketId`, `channel`, `customerId`, `escalationContact`, `registeredAt`,
`productId`, `contractId`, `impact`, `urgency`, `priority`, `slaClockId`,
`slaTargets{reaction, workaround, resolution}{due, warnAt}`, `fixNeeded`, `workaroundAccepted`,
`fixVersion`, `acceptance`, `closedReason`.

**Poufność:** dane klienta (kontakt, opis) - dostęp tylko dla członków projektu; agentów brak.

## 4. Obsługa podatności (PSIRT, CRA) - `podatnosc-psirt-cra.bpmn`

**Cel.** Podatność od przyjęcia do advisory, z decyzją VEX, zgłoszeniami z art. 14 CRA przez
ENISA SRP, poprawką per linia wspierana i przeglądem po fakcie. Przykład: „CVE w bibliotece
SNMP używanej przez Solutio (NextApp) BMS, linie wspierane 2.3, 2.4 i 2.5”.

**Wejście:** wiadomość `psirt.report` (badacz CVD przez security@, klient, skaner lub SBOM,
upstream, monitoring, proces incydentu) z `vulnId`, `source`, kontaktem i opisem.
**Wyjście:** status VEX, `fixResults` per linia, `releasedVersion`, numery SRP
(`earlyWarningRef`, `notificationRef`, `finalReportRef`), advisory CSAF, `lessons`.

**Tory:** pule: Zgłaszający (badacz CVD) i klienci, Dostawca komponentu (upstream), ENISA - Single
Reporting Platform; tory: Security / PSO, Developer, Release Manager, Automat (skanery,
publikacja), Agent (Agent security, model lokalny).

**Kroki**
1. *Zgłaszający zewnętrzny?* → *Potwierdź przyjęcie* (e-mail do zgłaszającego) z timerem
   **2 dni rob.** → *Przypomnienie PSO: potwierdzenie* (praktyka, nie przepis).
2. *Triage: CVSS, EPSS, KEV, VEX* (agent, model lokalny) → *Decyzja triage i VEX (PSO)*:
   `affectsUs`, `activelyExploited`, `upstreamComponent`, `mitigationPlanned`, `affectedLines`,
   `vexStatus`, `awarenessAt` (chwila powzięcia wiedzy).
3. *Dotyczy nas?* nie → *Publikacja VEX: not_affected* → koniec „Nie dotyczy”.
4. *Terminy naprawy z umów klientów* → skrypt *Wiążący termin naprawy: najkrótszy*
   (`policyFixDays` z CVSS, `fixDueDays` = min z polityki i umów).
5. *Ścieżki równoległe* (inkluzywna):
   - zawsze: *Poprawka na linii (obsługa błędu, poufnie)* - wywołanie `obsluga-bledu`
     wielokrotnie równolegle po `affectedLines` (`confidential=true`, `waitForRelease=false`) →
     *Plan wydania bezpieczeństwa* (RM) → *Wydanie opublikowane* (klucz `vulnId`) →
     *Środek dostępny: poprawka* (`psirt.measure_available`, `kind='fix'`) → *Advisory CSAF:
     embargo i data publikacji* → *Publikacja advisory CSAF i VEX* → *Powiadom klientów
     z dotkniętymi wersjami* (rejestr instalacji);
   - `mitigationPlanned`: *Środek łagodzący: przygotuj i opublikuj* (obejście, reguła WAF,
     zmiana konfiguracji; e-mail do klientów) → *Środek dostępny: łagodzący*
     (`kind='mitigation'`);
   - `activelyExploited`: podproces *Raport końcowy CRA (14 dni od środka)*: *Środek dostępny
     (pierwszy)* czeka na pierwszą wiadomość `psirt.measure_available` (poprawka albo środek
     łagodzący) → *Raport końcowy: wyślij przez SRP, wpisz numer*;
   - `activelyExploited`: podproces *Zgłoszenia CRA (art. 14 ust. 1-2)* z oknem *Okno 72 h od
     powzięcia wiedzy*: *Wczesne ostrzeżenie: wyślij przez SRP, wpisz numer* → *Zgłoszenie
     podatności: wyślij przez SRP, wpisz numer*;
   - `upstreamComponent`: *Zgłoszenie do dostawcy upstream*.
6. Złączenie ścieżek → *Przegląd po fakcie* → koniec „Zamknięta”.

**Raport końcowy od pierwszego środka (art. 14 ust. 2 lit. c).** Termin 14 dni liczy się od
udostępnienia środka naprawczego **lub** łagodzącego, czyli od wcześniejszego z nich. Obie
gałęzie wysyłają do tej samej instancji wiadomość `psirt.measure_available` z polem `kind`.
Podproces raportu końcowego startuje równolegle z poprawką i czeka na nią zadaniem odbioru
*Środek dostępny (pierwszy)*; timery 10 i 14 dni są uzbrajane dopiero na zadaniu raportu, więc
liczą od pierwszego środka. Po odbiorze subskrypcja znika, więc druga wiadomość niczego nie
przezbraja; czeka bez odbiorcy do końca TTL (24 h) i wygasa. Rodzaj pierwszego środka trafia
do `measureKind`.

**Terminy CRA** (timery całodobowe; liczone od wejścia do podprocesu, czyli od decyzji
o aktywnym wykorzystaniu = powzięcia wiedzy; eskalacja = powiadomienie PSO i zarządu):

| Zgłoszenie | Timer ostrzeżenia | Timer terminu | Podstawa |
|---|---|---|---|
| Wczesne ostrzeżenie | 18 h (`W_EarlyWarning_Warn`) | 24 h (`W_EarlyWarning_Breach`) | od powzięcia wiedzy |
| Zgłoszenie podatności | 54 h (`Win72_Warn`) | 72 h (`Win72_Breach`) | od powzięcia wiedzy (okno 72 h) |
| Raport końcowy | 10 dni (`F_FinalReport_Warn`) | 14 dni (`F_FinalReport_Breach`) | od pierwszego dostępnego środka: poprawki albo środka łagodzącego (`F_MeasureAvailable`) |

**Zmienne:** `vulnId`, `source`, `confidential` (zawsze `true`), `cvss`, `epss`, `inKev`,
`vexProposal`, `vexStatus`, `affectsUs`, `activelyExploited`, `upstreamComponent`,
`mitigationPlanned`, `mitigationRef`, `measureKind`, `affectedLines`, `awarenessAt`, `contractFixDays`, `policyFixDays`, `fixDueDays`, `fixResults`,
`releasedVersion`, `earlyWarningRef`, `notificationRef`, `finalReportRef`, `upstreamRef`,
`advisoryId`, `advisoryPublishAt`, `lessons`.

**Poufność:** cała instancja w obszarze `security.confidential`; agent triage i agent security
wyłącznie na modelu lokalnym; poprawki per linia mają neutralne tytuły (`confidential=true`)
do publikacji advisory.

## 5. Poważny incydent (CRA) - `incydent-cra.bpmn`

**Cel.** Poważny incydent mający wpływ na bezpieczeństwo produktu (art. 14 ust. 3-4 CRA):
zgłoszenia, powiadomienie użytkowników, ograniczenie, analiza przyczyn i lekcje. Przykład:
„Przejęcie kont serwisowych w chmurowej instancji TentaFlow klienta”.

**Wejście:** wiadomość `incident.signal` (monitoring, SOC, koordynator). **Wyjście:** numery
SRP, `rootCause`, `lessons`; opcjonalnie nowa sprawa PSIRT.

**Tory:** pule: Użytkownicy produktu (klienci), ENISA i CSIRT koordynator (SRP); tory: Security /
PSO, PM, DevOps, Automat, Agent (Agent security, model lokalny).

**Kroki**
1. *Ocena: czy poważny incydent?* (PSO) → nie: koniec „Obsługa zwykła, bez zgłoszenia CRA”.
2. *Działania równoległe* (inkluzywna): *Powiadomienie użytkowników i zalecenia*;
   podproces *Zgłoszenia CRA: 24 h, 72 h, raport końcowy*; *Działania ograniczające* (DevOps)
   → *Agent security: oś czasu i dowody* → *Analiza przyczyn (RCA)*; przy
   `causedByVulnerability` wysłanie *Przekaż do PSIRT (podatność)* (`psirt.report`, start
   instancji procesu 4).
3. *Lekcje i zamknięcie* (PM).

**Terminy CRA** (całodobowe, eskalacja do PSO i zarządu). Raport końcowy liczy się od
zgłoszenia 72 h, nie od wejścia do podprocesu: zadanie *Raport końcowy* (z timerami) startuje
dopiero po zakończeniu okna 72 h, czyli gdy PSO zamknie *Zgłoszenie incydentu* z numerem SRP.
Opóźnienie wpisania numeru po faktycznym wysłaniu przesuwa start o ten czas; 28 dni zamiast
miesiąca daje margines.

| Zgłoszenie | Ostrzeżenie | Termin | Podstawa |
|---|---|---|---|
| Wczesne ostrzeżenie | 18 h | 24 h | od powzięcia wiedzy (wejście do okna 72 h) |
| Zgłoszenie incydentu | 54 h | 72 h | od powzięcia wiedzy |
| Raport końcowy | 21 dni | 28 dni (najkrótszy miesiąc kalendarzowy) | od zamknięcia zadania *Zgłoszenie incydentu* (numer SRP wpisany po wysłaniu zgłoszenia 72 h) |

**Zmienne:** `incidentId`, `source`, `detectedAt`, `summary`, `product`, `severe`,
`causedByVulnerability`, `vulnId`, `awarenessAt`, `usersNotifiedAt`, `containment`, `evidence`,
`rootCause`, `lessons`, `earlyWarningRef`, `notificationRef`, `finalReportRef`.

**Poufność:** cała instancja poufna; agent security na modelu lokalnym.

## 6. Wydanie wersji - `wydanie.bpmn`

**Cel.** Wydanie wersji (także łatkowej i bezpieczeństwa) z bramkami jakości i bezpieczeństwa,
rozdziałem obowiązków i publikacją, która domyka procesy 1-4. Przykład: „Solutio (NextApp)
2.5.1, wydanie bezpieczeństwa”.

**Wejście:** start przez Release Managera. **Wyjście:** opublikowana wersja, podpisany SBOM,
provenance, wiadomości `release.published`, zaktualizowany rejestr instalacji klientów.

**Tory:** Release Manager, PM, Developer, Tester, Security / PSO, DevOps, Automat (CI, skanery,
publikacja), Agent (Agent testujący).

**Kroki**
1. *Zamrożenie zakresu*: `version`, `releaseType`, listy `featureKeys`, `bugKeys`, `ticketIds`,
   `vulnIds`.
2. *Porównanie git z planem wydania* (zdarzenia i tagi dostawcy git kontra zakres) →
   *Rozbieżności?* → *Wyjaśnij rozbieżności*.
3. *Kandydat rc: tag i build* (DevOps, autor `rcAuthorId`) → *Wdrożenie rc na środowisko
   testowe*.
4. *Bramki wydania* (równoległa): *Zatwierdzenie changelogu* (PM), *Dokumentacja wydania*
   (Developer), *Testy regresji* (Tester), *Agent testujący: regresja E2E*, *Skany własne, SBOM
   (syft/cdxgen), podpis, provenance* → *Wyniki skanów i SBOM* → *Bramka: brak High/Critical bez
   wyjątku* (Security; wyjątek tylko formalny, z decyzją PSO).
5. *Bramki zaliczone?* nie → *Kandydat +1* → link *Nowy kandydat*.
6. *Zatwierdzenie wydania (inna osoba niż autor rc)* → skrypt *Rozdział obowiązków:
   zatwierdzający ≠ autor rc* → *Decyzja*: `publikuj`, `inny zatwierdzający` (link do ponownego
   zatwierdzenia), w pozostałych przypadkach nowy kandydat. Rezygnacja z wydania = anulowanie
   instancji.
7. *Publikacja wydania i tag* → cztery wysyłki wielokrotne *Wydanie opublikowane: funkcje /
   błędy / zgłoszenia klientów / podatności* (po jednej wiadomości na klucz, do definicji 1-4)
   → *Aktualizacja rejestru instalacji klientów* → koniec „Opublikowane”.

**Terminy:** brak timerów (harmonogram wydań prowadzi Release Manager).

**Zmienne:** `version`, `product`, `releaseType`, `featureKeys`, `bugKeys`, `ticketIds`,
`vulnIds`, `diffCount`, `rcTag`, `rcAuthorId`, `candidateNo`, `testEnvUrl`, `regressionVerdict`,
`agentRegressionVerdict`, `scanJobId`, `scans{critical, high, sbomRef, sbomSigned, provenanceRef}`,
`securityGate`, `changelogApproved`, `docsReady`, `approved`, `approverId`, `decision`,
`publishedAt`, `sentFeatures`, `sentBugs`, `sentTickets`, `sentVulns`.

**Poufność:** wydanie bezpieczeństwa publikuje treść dopiero po końcu embargo advisory (proces 4).

## 7. Akceptacja budżetu oferty - `akceptacja-budzetu.bpmn`

**Cel.** Zatwierdzenie budżetu wersji oferty handlowej przed wysyłką do klienta
(`PROJEKTY_ZALOZENIA.md` §22.3, integracja CRM §3.3). Decyzja właściciela: zatwierdzenie
**w aplikacji po zalogowaniu**, bez linku z tokenem; e-mail tylko powiadamia i prowadzi do
aplikacji. Przykład: „Oferta v3 na DCIM Solutio (NextApp) dla klienta X, 310 000 zł, marża 22%
→ dyrektor”.

**Wejście:** `offerId`, `dealId` (start ze Sprzedaży, moduł Oferty). **Wyjście:** `decision`
(`zatwierdzona` / `zmiany` / `odrzucona`), `approvedBy`, `clientDecision`; zdarzenia Sprzedaży
`sales.offer_approved` albo `sales.offer_rejected`.

**Tory:** Handlowiec, Automat, Zatwierdzający (dyrektor / zarząd), Sprzedaż (system).

**Kroki** (identyfikatory zgodne z mockupem P31: `Task_Calculate`, `Task_Request`,
`Task_Approve`, `Task_Send`, `Task_Decision`, `Timer_Remind`, `Timer_Escalate`)
1. *Kalkulacja oferty (wersja)* → *Wniosek o akceptację* (Handlowiec): `value`, `margin`,
   `authorId`.
2. Skrypt *Próg roli: marża < 25% lub wartość > 250 000 zł* → `approverLevel` (`dyrektor`
   albo `kierownik`; poziom zarządu konfiguruje struktura organizacyjna).
3. *Zatwierdzający z łańcucha struktury* (`org.escalation_chain` od autora do roli z progu,
   z pominięciem autora i nieobecnych) → *Powiadomienie: Skrzynka i e-mail* (odnośnik do
   aplikacji).
4. *Akceptacja budżetu (w aplikacji)* (Zatwierdzający) z nieprzerywającymi timerami:
   - `Timer_Remind` **1 dzień rob.** → *Przypomnienie: Skrzynka i e-mail*,
   - `Timer_Escalate` **3 dni rob.** → *Eskalacja: zastępca lub przełożony* (powiadomienie
     i prawo decyzji ze struktury; przekazanie zadania jest luką silnika).
5. Skrypt *Rozdział obowiązków: zatwierdzający ≠ autor* → *Decyzja*:
   - `zatwierdzona` → *Oferta zatwierdzona: wiadomość do Sprzedaży* → *Wysyłka do klienta*
     (Handlowiec, oferta może wyjść dopiero teraz) → *Decyzja klienta* → koniec;
   - `zmiany` → link *Nowa wersja* → powrót do kalkulacji (nowa wersja oferty);
   - `inny zatwierdzający` (zatwierdził autor oferty) → link *Inny zatwierdzający* → ponowne
     wyznaczenie z łańcucha;
   - `odrzucona` → *Oferta odrzucona: wiadomość do Sprzedaży* → koniec „Odrzucona”.

**Terminy** (kalendarz roboczy zespołu, liczone od otwarcia zadania akceptacji):

| Timer | Termin | Kalendarz | Skutek |
|---|---|---|---|
| `Timer_Remind` | 1 dzień rob. | roboczy | przypomnienie w Skrzynce i e-mailem |
| `Timer_Escalate` | 3 dni rob. | roboczy | powiadomienie zastępcy lub przełożonego z prawem decyzji |

Mockup P31 pokazuje lokalnie przypomnienie po 2 dniach rob. i kalendarz pn-pt 8-18; model
przyjmuje 1 i 3 dni rob. z polecenia oraz wspólny kalendarz procedur (pn-pt 8-16) - do
uzgodnienia w mockupie albo w kalendarzu organizacji.

**Zmienne:** `offerId`, `dealId`, `offerVersion`, `value`, `margin`, `authorId`,
`approverLevel`, `approverId`, `decision`, `decisionNote`, `approvedBy`, `clientDecision`.

**Poufność:** marża i kalkulacja tylko dla funkcji z dostępem do finansów; agentów brak.

---

## Terminy domyślne

### SLA klienta - przykład macierzy umownej (praktyka, przykład umowy)

Priorytet z macierzy wpływ × pilność (skrypt *Priorytet P1-P4*):

| Wpływ \ Pilność | wysoka | średnia | niska |
|---|---|---|---|
| **wysoki** | P1 | P2 | P3 |
| **średni** | P2 | P3 | P4 |
| **niski** | P3 | P4 | P4 |

| Priorytet | Reakcja | Obejście | Rozwiązanie | Godziny wsparcia |
|---|---|---|---|---|
| P1 krytyczny | 1 h | 4 h | 2 dni | 24/7 (umowa Premium); w umowie Standard 8-16 pn-pt |
| P2 wysoki | 4 h rob. | 2 dni rob. | 10 dni rob. | 8-16 pn-pt |
| P3 średni | 1 dzień rob. | 5 dni rob. | 30 dni rob. lub najbliższe wydanie | 8-16 pn-pt |
| P4 niski | 2 dni rob. | nie dotyczy | najbliższe planowe wydanie | 8-16 pn-pt |

Wspólne dla wszystkich priorytetów (przykład umowy): ostrzeżenie przy 75% czasu celu; pauza
„czeka na klienta” zatrzymuje cele obejścia i rozwiązania; przypomnienie po 3 dniach rob.,
zamknięcie po kolejnych 5 dniach rob. bez odpowiedzi; brak odpowiedzi na obejście przez 5 dni
rob. = akceptacja; odbiór milczący po 10 dniach rob.

### Wewnętrzne terminy naprawy błędu (OLA, praktyka)

| Waga | Termin OLA | Kalendarz |
|---|---|---|
| krytyczny | 1 dzień rob. | roboczy |
| istotny | 5 dni rob. | roboczy |
| mało istotny | 15 dni rob. | roboczy |

### Terminy naprawy podatności według CVSS (polityka firmy, praktyka)

| CVSS | Termin naprawy (polityka) | Uwagi |
|---|---|---|
| 9.0-10.0 (Critical) | 7 dni | KEV lub aktywne wykorzystanie: najszybsza możliwa poprawka lub środek zaradczy |
| 7.0-8.9 (High) | 30 dni | |
| 4.0-6.9 (Medium) | 90 dni | |
| 0.1-3.9 (Low) | 180 dni lub najbliższe wydanie | |

Wiąże najkrótszy termin z polityki i umów klientów z dotkniętymi wersjami (`fixDueDays`).
Potwierdzenie przyjęcia zgłoszenia w 2 dni rob. to praktyka CVD, nie przepis.

### CRA - obowiązki zgłoszeniowe (przepis)

Rozporządzenie (UE) 2024/2847, art. 14; obowiązki zgłoszeniowe stosuje się od 11 września 2026 r.
Zgłoszenia trafiają przez jednolitą platformę zgłoszeniową ENISA (SRP) do CSIRT koordynatora.

| Zdarzenie | Wczesne ostrzeżenie | Zgłoszenie | Raport końcowy | Źródło |
|---|---|---|---|---|
| Aktywnie wykorzystywana podatność | bez zbędnej zwłoki, najpóźniej 24 h od powzięcia wiedzy | 72 h od powzięcia wiedzy | najpóźniej 14 dni od udostępnienia środka naprawczego lub zaradczego | przepis (art. 14 ust. 2) |
| Poważny incydent mający wpływ na bezpieczeństwo produktu | 24 h od powzięcia wiedzy | 72 h od powzięcia wiedzy | najpóźniej 1 miesiąc od zgłoszenia incydentu | przepis (art. 14 ust. 4) |
| Informacja dla użytkowników o podatności lub incydencie i środkach zaradczych | - | bez zbędnej zwłoki | - | przepis (art. 14 ust. 8) |

Progi ostrzeżeń w modelach (18 h, 54 h, 10 dni, 21 dni) i przybliżenie miesiąca do 28 dni to
praktyka zapewniająca margines, nie przepis.

---

## Luki silnika i propozycje rozszerzeń

Najważniejsze pierwsze. Każda luka jest w modelach obejściem najbliższym obsługiwanym sposobem;
żadna nie jest udawana.

1. **Przydział zadań użytkownika do funkcji projektu.** `tentaflow:user` przyjmuje tylko stały
   `assigneeUserId`; bez niego zadanie dostaje inicjator instancji. Tory są wyłącznie
   rysunkiem. Propozycja: `tentaflow:user candidateRole="developer"` rozwiązywane
   z członkostwa i funkcji projektu, `assigneeExpression` (CEL, np. `vars.approverId`
   z łańcucha struktury) oraz zastępstwa i przekazanie otwartego zadania przełożonemu po
   timerze (akceptacja budżetu: eskalacja dziś tylko powiadamia).
2. **Rozdział obowiązków.** Silnik nie udostępnia tożsamości wykonawcy jako zmiennej i nie
   umie wykluczyć osoby. Modele porównują skryptem `approverId` z `rcAuthorId` (wydanie)
   i `approvedBy` z `authorId` (akceptacja budżetu), ale identyfikator zatwierdzającego
   pochodzi z formularza. Propozycja: `outputs.$actor` (identyfikator osoby
   zamykającej zadanie) i `excludeAssigneesExpression` na zadaniu użytkownika.
3. **Timery tylko o stałej wartości.** `timeDate` to literał RFC3339, `timeDuration`
   i `workingDuration` są stałe; brak wyrażeń, przezbrajania i okresu `P1M`. Skutki: OLA jako
   drabinka trzech timerów z bramkami; terminy CRA liczone od wejścia do podprocesu, a nie od
   `awarenessAt`; termin naprawy podatności i koniec embargo bez timera; miesiąc jako 28 dni.
   Propozycja: `tentaflow:dueExpression` (CEL → RFC3339, kalendarz z wyrażenia) oraz
   `tentaflow:rearmOn messageRef="…"` przeliczające uzbrojony timer.
4. **Brak pauzowalnego zegara SLA z kalendarzem klienta.** `crate::sla` to limity wywołań.
   Model zakłada usługę platformy (start, pauza, wznowienie, zatrzymanie celu, macierz
   i kalendarz z umowy), która wysyła wiadomości `sla.*`. Propozycja: taka usługa w Projektach
   oraz rejestr umów klientów (nie ma go dziś; plan Projektów §4.2 zakłada polityki per
   projekt).
5. **Brak podprocesów zdarzeniowych** (faza B5). „Termin przeliczony” jest brzegowym
   zdarzeniem wiadomości na każdej fazie zamiast jednego podprocesu zdarzeniowego.
6. **Wysyłka tylko do procesów.** `sendTask` / zdarzenie wysłania wymaga celu-definicji
   procesu; komunikacja z klientem, zgłaszającym, ENISA i upstream to zadania usług `unbound`
   albo zadania ludzi z przepływem wiadomości na rysunku. Propozycja: cel
   `External { channel: email | api }` z dziennikiem doręczeń.
7. **Brak konstrukcji „pierwszy z kilku sygnałów” poza bramką zdarzeń.** Raport końcowy PSIRT
   czeka na wiadomość, którą instancja wysyła sama do siebie (`psirt.measure_available`);
   późniejsza wiadomość wygasa po TTL zamiast być jawnie odrzucona.
8. **Brak rozgłoszenia wiadomości z korelacją.** „Wydanie opublikowane” wymaga czterech wysyłek
   wielokrotnych, po jednej na definicję i klucz; sygnały są rozgłaszane bez korelacji.
   Propozycja: wiadomość do wszystkich subskrypcji o danej nazwie i kluczu, niezależnie od
   definicji.
9. **Cele wiadomości i wywołań przez UUID definicji i wersję.** W plikach są identyfikatory
   zastępcze. Propozycja: odwołanie po `process_id` i przestrzeni nazw z wiązaniem przy
   publikacji (albo „najnowsza opublikowana”).
10. **Poufność instancji.** Brak flagi instancji wymuszającej model lokalny dla agentów
   i ograniczenie widoczności. Propozycja: `tentaflow:confidentiality="security.confidential"`
   na procesie i wywołaniu, egzekwowana w `AgentRunManager` i ACL instancji, dziedziczona przez
   wywołania.
11. **Powiązanie instancji z zadaniem Projektów.** Brak klucza biznesowego instancji; klucz
    zadania jest zwykłą zmienną (`taskKey`, `bugKey`, `ticketId`, `vulnId`). Propozycja:
    `business_key` instancji z indeksem i linkiem z karty zadania.
12. **Zadania użytkownika bez opisu i formularza.** `bpmn:documentation` jest dozwolona tylko
    na zadaniu ręcznym; pola formularza wynikają z mapowania `outputs.*`. Propozycja:
    `tentaflow:form` ze schematem pól i instrukcją.
13. **Wiele źródeł startu nie łączy się.** Ścieżki z różnych zdarzeń startu nie mogą się
    złączyć (osobne regiony), dlatego PSIRT ma jeden start wiadomości z polem `source`,
    a obsługa błędu rozgałęzia rejestrację po `reportedBy`.
14. **Zadania usług do 600 s** (agent do 3600 s). Długie skany są zleceniem i odbiorem
    wiadomości `scan.finished`.
15. **Limity CEL**: wyrażenie do 512 znaków, skrypt do 64 węzłów drzewa składni; termin
    naprawy liczony jest w skrypcie (polityka) i w mapowaniu wyjścia (minimum z umów).
16. **DI i Camunda Modeler.** Wymóg osobnej płaszczyzny kolaboracji i zwiniętych podprocesów
    sprawia, że Camunda Modeler pokazuje płaszczyznę procesu bez pul zewnętrznych;
    `sequenceFlow` nie może mieć nazwy, więc etykiety warunków wylicza `render.cjs`.
    Propozycja: import i eksport jednej płaszczyzny kolaboracji (wariant Camundy) oraz nazwy
    przepływów.

## Walidacja

Sprawdzone na prawdziwym węźle TentaFlow (binarka `target_shared/release-fast/tentaflow`
z 2 grudnia 2026, uruchomiona lokalnie przez `tests/e2e/helpers/spawn.js`, logowanie przez
`helpers/auth.js`) i w bpmn-js 17.11.1 w headless Chromium. Dla każdego pliku:
`processXmlImportRequest` (bez diagnostyk), `processToCanvas` z `flows-builder/bpmn.js`,
zapis szkicu definicji (`processDefinitionSaveRequest`), eksport XML i ponowny import, otwarcie
w edytorze procesów (liczba węzłów na płótnie), import w bpmn-js. Publikacji nie sprawdzano:
odmawia jej celowo każdy krok `unbound` i każdy nieistniejący jeszcze agent.

| Proces | Import TentaFlow | Węzły (bez ciał) | Płótno edytora | Zapis, eksport, ponowny import | Edytor (węzły, kroki do powiązania) | bpmn-js 17 |
|---|---|---|---|---|---|---|
| rozwoj-funkcji | OK, 0 diagnostyk | 39 | 39 | OK | 39 węzłów, 2 kroki `unbound` | OK; 5 ostrzeżeń `tns:` na zadaniach odbioru |
| obsluga-bledu | OK, 0 diagnostyk | 32 | 32 | OK | 32 węzły | OK; 3 ostrzeżenia `tns:` |
| zgloszenie-klienta-sla | OK, 0 diagnostyk | 51 | 51 | OK | 51 węzłów, 17 kroków `unbound` | OK; 2 ostrzeżenia `tns:`, 6 przepływów wiadomości do elementów podprocesów |
| podatnosc-psirt-cra | OK, 0 diagnostyk | 30 | 30 | OK | 30 węzłów | OK; 4 ostrzeżenia `tns:`, 3 przepływy wiadomości do podprocesów |
| incydent-cra | OK, 0 diagnostyk | 14 | 14 | OK | 14 węzłów | OK; 1 ostrzeżenie `tns:`, 3 przepływy wiadomości do podprocesów |
| wydanie | OK, 0 diagnostyk | 36 | 36 | OK | 36 węzłów | OK; 5 ostrzeżeń `tns:` |
| akceptacja-budzetu | OK, 0 diagnostyk | 27 | 27 | OK | 27 węzłów | OK, bez ostrzeżeń |

Czego nie sprawdzono: publikacji i wykonania (ani symulacji) - kroki `unbound`, nieistniejący
agenci i zastępcze `definition_id` są celowo nierozwiązane. Walidacja importu sprawdza składnię
CEL, nie semantykę mapowań w czasie wykonania (np. czy mapowanie wyjścia skryptu widzi
`vars.contractFixDays`). Rysunki SVG obejrzano w zrzutach z Chromium; nachodzące etykiety
poprawiono w modelach i generatorze.
