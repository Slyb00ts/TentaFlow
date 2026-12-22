# Audyt założeń modułu Projekty jako systemu zarządzania cyklem życia oprogramowania

Data: 2026-12-03. Charakter: analiza tylko do odczytu, żaden plik repozytorium nie został zmieniony.

Cel właściciela, względem którego oceniam założenia: pełny system zarządzania cyklem życia
oprogramowania (SDLC) obejmujący zadania połączone z GitHub i GitLab, generowanie SBOM, pracę zgodną
z SSDLC i CRA, roadmapę produktu, procedury BPMN (osobno dla podatności z terminami i osobno dla
zwykłych błędów), pilnowanie SLA uzgodnionego z konkretnym klientem oraz widoki dla testerów,
programistów i PM.

## 0. Źródła, skróty i metoda

| Skrót | Plik | Rola |
|---|---|---|
| WF | `docs/PROJECT_STUDIO_WORKFLOW_PLAN.md` (rew. 0.11) | główny plan pracy zespołu |
| SEC | `docs/PROJECT_STUDIO_SECURITY_PLAN.md` (rew. 0.4) | moduł Bezpieczeństwo (SSDLC, SBOM, PSIRT, CRA) |
| ORG | `docs/ORG_STRUCTURE_PLAN.md` (rew. 0.6) | struktura, zastępstwa, eskalacje, prywatność |
| BPMN | `docs/BPMN_PROCESS_PLAN.md` (rew. 0.1 + stan §10) | warstwa procesów |
| B3 | `docs/BPMN_B3_PLAN.md` | implementacje zadań usługi, weryfikacja, import, symulacja |
| B4 | `docs/BPMN_B4_PLAN.md` | monitor, incydenty, ponowienia, migracja instancji |
| SLA-AI | `docs/SLA_POLITYKI_ADMIN.md` | polityki SLA przepływów i limity serwisów AI |
| CC | `docs/COMPLIANCE_CORE_PLAN.md` | Compliance Core (RODO, AI audit, retencja) |
| SPEC | `mockups/projekty-praca-20260929/SPEC.md` | kontrakt mockupów |
| MK-xxx | pliki mockupów w tym samym katalogu | treść ekranów |
| BPMN-EX | `docs/flows/project-studio-workflow-example.bpmn` | przykładowy diagram |
| MD | `CLAUDE.md`, sekcje „Projekty”, „BPMN processes”, „Compliance Core” | stan zaimplementowany |

Metoda: przeczytałem w całości WF, SEC, ORG, BPMN, B4, SLA-AI, CC, SPEC; B3 w części istotnej dla
Projektów (§0, §1, §10, §11 z decyzjami właściciela; pozostałe sekcje to szczegóły implementacyjne
wykonane w B3.1-B3.7); przejrzałem BPMN-EX (elementy) oraz tekst mockupów d04, d08, d12, e05, e07,
e08 i a07. Grep po `docs/` i `docs/robocze/` (SSDLC, SBOM, CRA, PSIRT, VEX, SLA klienta, umowa,
roadmapa) nie znalazł innych dokumentów z założeniami Projektów/SSDLC. `docs/robocze/STAN_PETLI.md`
zawiera wyłącznie trafienia przypadkowe (słowa „CRA”/„umowa” w innym znaczeniu), a
`docs/TENTAENGINE_INTEGRATION_PLAN.md` mówi o roadmapie UI, nie o produkcie.

### 0.1 Ustalenia o samych źródłach (ważne przed lekturą reszty)

1. **`SLA_POLITYKI_ADMIN.md` NIE dotyczy SLA klienta.** To polityki „SLA” przepływów Flow Buildera
   i limity serwisów AI: `max_concurrency`, kolejka, limit wywołań w oknie, `timeout_ms`, progi p95
   i odsetka błędów, naruszenia oceniane co 30 s z 5 minut, odpowiedzi 429/503/504
   (SLA-AI „Czym jest polityka SLA”, „Pola polityki”, „Naruszenia i ocena”). To technicznie
   SLO/limity ruchu, a nie umowne terminy obsługi zgłoszeń. Ma też własne uprawnienie `sla.manage`,
   tabele `sla_breaches`, `sla_samples` (migracje 211-214) i zakładkę „Polityki SLA” we Flow
   Builderze. **Ryzyko kolizji nazw**: Projekty planują „Polityki SLA” (WF §4.2, MK-d04) i tabelę
   `sla_policies` (WF §10). Dwa różne pojęcia pod tą samą nazwą w jednym produkcie.
2. **Źródło merytoryczne modułu bezpieczeństwa nie istnieje pod wskazaną ścieżką.** SEC (nagłówek)
   mówi, że wymagania (proces, dokumenty, terminy, szablony) są w
   `/Users/critix/repos/dotnet/nextapp/CyberSecurity/`, a SEC §3.2, §11, §12 odwołują się do
   `szablony/rekord-podatnosci.md` i `07-dokumenty-i-dowody.md` §C. Repozytorium NextApp istnieje, ale
   katalogu `CyberSecurity/` w nim nie ma (jest tylko `security-audit/` ze skryptami pentestu). Plan
   bezpieczeństwa jest więc „wykonaniem w narzędziu” dokumentów, których nie da się dziś zweryfikować.
3. **Przykład BPMN nie jest procedurą z terminami.** BPMN-EX ma 8 zadań użytkownika, 3 zadania
   usługi, 5 bramek XOR, 2 bramki AND, 7 torów i **zero** zdarzeń czasowych, brzegowych
   i wiadomości (sprawdzone grepem: 0 wystąpień `timerEventDefinition`, `boundaryEvent`,
   `messageEventDefinition`). Zdarzenia git („MR otwarty”, „MR scalony”) są tylko etykietami
   przepływów sekwencji. To jest diagram statusów, nie procedura obsługi z terminami.
4. **Stan wykonania warstwy BPMN jest znacznie dalej niż plan Projektów zakłada.** MD „BPMN
   processes” i BPMN §10: B1, B2, B3 zamknięte (timery, także w kalendarzu roboczym, zdarzenia
   brzegowe czasowe/błędu/eskalacji/wiadomości, korelacja wiadomości, call activity, agenci
   z ujściem `task.complete`, weryfikacja test/krytyk, import Camundy, symulacja). B4: wdrożone B4.1,
   B4.5, B4.6 (opis w B4 §9), plan B4.2-B4.4, B4.7-B4.8. WF nadal opisuje warstwę procesów jako
   przyszłość („do potwierdzenia”, WF §0 pkt 3, §3.2 „Wykonanie nadal należy do Projektów”).
5. **CRA: obowiązki zgłoszeniowe już obowiązują.** Art. 14 CRA (zgłaszanie aktywnie
   wykorzystywanych podatności i poważnych incydentów) stosuje się od 11.09.2026, także do produktów
   wprowadzonych wcześniej; pozostałe obowiązki od 11.12.2027. Dziś jest 03.12.2026, więc PSIRT
   z zegarem art. 14 nie jest „fazą F2 kiedyś”, tylko obowiązkiem bieżącym. Plany tego nie
   odnotowują.

## 1. Katalog decyzji i założeń

Format: identyfikator, treść, źródło. „[Z]” = zrealizowane w kodzie wg MD/BPMN §10/B4 §9.

### 1.A Model projektu i podprojektów

| ID | Decyzja / założenie | Źródło |
|---|---|---|
| A1 | Projekty rozbudowujemy do lekkiej „Jiry” dla zespołu 5-30 osób; bez raportów portfelowych, wtyczek, pól formuł, uprawnień per pole i planowania zasobów | WF nagłówek |
| A2 | Moduł bezpieczeństwa jest rozbudową Projektów, nie osobną aplikacją (TentaSec odrzucone), w podmodule `project_studio/security/` | SEC §0 pkt 2, §15 |
| A3 | Projekt = produkt w rozumieniu CRA, gdy włączono moduł `security`; produkt z kilku repo to jeden projekt z kilkoma źródłami | SEC §0 pkt 3 |
| A4 | Drzewo projektów: każdy węzeł to pełny projekt z własną bazą; węzeł grupujący (klient) to projekt z wyłączonymi zadaniami | WF §1a.1 |
| A5 | Drzewo w `projekty.db` (`parent_id`, `path`, `depth`), maks. 4 poziomy (produkt › klient › wdrożenie/utrzymanie › etap) | WF §1a.1 |
| A6 | Osobne bazy per węzeł, bo koniec umowy wymaga eksportu/archiwum/usunięcia jednego klienta | WF §1a.1 |
| A7 | Widoki zbiorcze „piętro wyżej widzi niżej” przez indeks centralny `task_index` zasilany outboxem, opóźnienie < 1 s, przebudowa przy rozjeździe | WF §1a.2 |
| A8 | Zadania poufne w indeksie tylko jako klucz + flaga | WF §1a.2 |
| A9 | Tablica nad podprojektami: kolumny z workflow węzła, kategorie statusów (Do zrobienia/W toku/Weryfikacja/Zakończone), przejścia liczone w projekcie zadania | WF §1a.3 |
| A10 | Sprint należy do węzła, zadanie może wejść do sprintu przodka | WF §1a.4 |
| A11 | Dziedziczenie per obszar: Dziedziczy/Własne; członkowie w dół bez obniżania; podprojekt prywatny dla NDA | WF §1a.5 |
| A12 | Wersje produktu na korzeniu; podprojekt ma „wersję u klienta” z historią wdrożeń | WF §1a.5 |
| A13 | „Którzy klienci mają podatną wersję” wynika z „wersji u klienta” (CRA art. 14 ust. 8) | WF §1a.5 |
| A14 | Prefiks klucza unikalny w organizacji; przeniesienie zadania zmienia klucz, stary zostaje aliasem | WF §1a.6 |
| A15 | Zakończenie podprojektu (koniec umowy): 4 kroki, brak otwartych zadań, zegary SLA stają, eksport dla klienta, retencja domyślnie 5 lat | WF §1a.8a |
| A16 | Portfolio bezpieczeństwa na liście projektów | SEC §0 pkt 3, §13 B01 |
| A17 | Zestaw funkcji projektu konfigurowalny, szablony Programistyczny / Wdrożenie / Prosty, wyłączenie blokuje na serwerze, nie kasuje danych | WF §0 pkt 15, §2.5 |

### 1.B Funkcje, role, uprawnienia

| ID | Decyzja | Źródło |
|---|---|---|
| B1 | Funkcja w zespole ≠ poziom uprawnień; osoba ma kilka funkcji, uprawnienia = suma (maksimum) | WF §0 pkt 1, §2.2 |
| B2 | Katalog funkcji: PM/PO, Analityk, Designer, Developer, Tester, Security, DevOps, Release Manager, Obserwator/Klient | WF §2.1 |
| B3 | Macierz obszar × funkcja z poziomami -/R/W/A, edytowalna per projekt | WF §2.2 |
| B4 | Serwer egzekwuje (obszar, poziom) w każdym handlerze; wyłączony obszar = odmowa na serwerze | WF §0 pkt 2, §2.3 |
| B5 | Migracja ról: owner → admin + wszystkie funkcje; manager → admin + PM; editor → Developer; tester → Tester; viewer → Obserwator | WF §2.3 |
| B6 | `security.confidential` nadawany jawnie, nie dziedziczy go nawet administrator projektu | WF §2.2, SEC §4.1 |
| B7 | Security Champion = Developer + Security, bez osobnej nazwy | WF §2.4, SEC §4.2 |
| B8 | Uprawnienia aplikacji: `project_studio.security.enable`, `.active_scan`, `.tools_admin`, `project_studio.resources.view_all` | SEC §4.1, WF §14.3 |
| B9 | Rozdział obowiązków: autor MR nie zatwierdza review, wnioskodawca wyjątku nie zatwierdza go, propozycję LLM przyjmuje wyłącznie człowiek | SEC §4.3 |
| B10 | Poufność egzekwowana na warstwie danych (RAG, dziennik, powiadomienia, prompty, eksporty) | SEC §4.3 |
| B11 | Konta czasowe (`expires_at`) dla pentesterów i audytorów, sprawdzane także dla otwartych sesji | SEC §3.1, §14 |
| B12 | Zakładanie zadań przez każdego członka, także Obserwatora/klienta (admin może wyłączyć) | WF §0 pkt 7, §4.3 |
| B13 | Akcja niedostępna dla funkcji jest przygaszona z podpowiedzią, nie ukryta | SPEC §1 pkt 9 |

### 1.C Workflow i BPMN

| ID | Decyzja | Źródło |
|---|---|---|
| C1 | Dwie warstwy: procesy (tokeny, czekanie dniami, ludzie, timery) + silnik flow (obliczenia); proces nie ma własnych bloków obliczeniowych [Z] | BPMN §0 pkt 1-2 |
| C2 | Workflow zadania = instancja procesu BPMN na zadanie, kolumna = aktywne zadanie użytkownika, SLA = zdarzenie brzegowe czasowe, zdarzenia git = wiadomości | BPMN §0 pkt 5, §7; WF §0 pkt 3 („ZASTĄPIONE, do potwierdzenia”) |
| C3 | Rozwiązanie przejściowe (stan w bazie projektu, Flow Builder tylko rysuje) obowiązuje tylko, jeśli warstwa procesów nie zostanie przyjęta | WF §0 pkt 3 |
| C4 | Edytor workflow = Flow Builder z rodzajem „Workflow zadań (BPMN 2.0)”, tor = funkcja w zespole | WF §3.2 |
| C5 | Elementy workflow: status, krok ludzki z regułą przydziału (ręcznie / główna osoba modułu / rotacyjnie / najmniej obciążony / ten sam co poprzednio), krok agenta, krok automatyczny, decyzja, bramka równoległa, przejście, zdarzenie zewnętrzne | WF §3.1 |
| C6 | Import/eksport BPMN XML bez strat, rozszerzenia `tentaflow:`; import Camundy tolerancyjny z `Unbound` [Z] | WF §3.2, B3 §6, decyzja 5 |
| C7 | Licznik rund testów (ping-pong), próg (np. 3) → powiadomienie PM | WF §3.3 |
| C8 | Każdy typ zadania może mieć własny workflow (np. ścieżka przyspieszona dla krytycznych) | WF §4.1, MK-d12 |
| C9 | Wersjonowanie workflow z mapą statusów przy publikacji; migracja instancji z równym odciskiem elementu (B4.7-B4.8 w planie) | WF §3.2, B4 §4 |
| C10 | Kontrakt wyniku aktywności `ukończone/błąd/wymaga_człowieka/anulowane`; brak jawnego wyniku nigdy nie jest sukcesem [Z] | BPMN §4, MD |
| C11 | Zadanie agenta kończy się wyłącznie ujściem `task.complete`, wynik weryfikowany (warunek/test/krytyk/człowiek) [Z] | BPMN §4.2-4.3, B3 decyzje 3 |
| C12 | Monitor: dostęp inicjator/przypisany/właściciel/`processes.monitor`; powiadomienia o incydentach jako toast, bez e-maila [Z częściowo] | B4 §0, §3.5, §10 |
| C13 | Polityka ponowień per aktywność, automatycznie tylko awarie z dowodem braku skutku [Z B4.6] | B4 §3.4, §9 |
| C14 | Timery w strefie procesu z opcją kalendarza roboczego, kalendarz przypięty do wersji [Z] | BPMN §3, §10.1 |
| C15 | Kolejność: warstwa procesów B1-B2 przed P2 Projektów; do tego czasu „Kanban prosty” | BPMN §7 |
| C16 | Procesy bezpieczeństwa (PSIRT z zegarem CRA, obowiązki) jako konsumenci warstwy procesów; prototyp B0 obejmował PSIRT | BPMN nagłówek, §8 B0 |

### 1.D Zadania, typy, waga, priorytet, SLA

| ID | Decyzja | Źródło |
|---|---|---|
| D1 | Typy domyślne: Funkcjonalność, Błąd, Zadanie techniczne, Zadanie bezpieczeństwa, Podzadanie, Epik; projekt dodaje własne | WF §4.1, MK-d12 |
| D2 | Waga tylko dla błędów: krytyczny / istotny / mało istotny, definicje jako tekst w ustawieniach | WF §4.2 |
| D3 | Priorytet niezależny od wagi, dla wszystkich typów | WF §4.2 |
| D4 | SLA = polityka przypięta do błędu, definiowana w projekcie lub szablonie organizacji | WF §0 pkt 8, §4.2 |
| D5 | **Brak polityk SLA per klient - decyzja, nie brak** | WF §0 pkt 8, §4.2, §1a.5, §18 pyt. 7 |
| D6 | Polityka: terminy per waga (godziny), podstawa (kalendarzowa/robocza), start (zgłoszenie albo potwierdzenie), statusy pauzy, statusy zatrzymujące zegar (jeden cel do wyboru), progi 50%/80%, eskalacja | WF §4.2 |
| D7 | Domyślne polityki: kalendarzowe 24/48/72 h, robocze 24/48/72 h pracy, Bez SLA | WF §4.2, MK-d04 |
| D8 | Zmiana wagi/polityki/zdjęcie SLA wymaga uzasadnienia w historii | WF §4.2 |
| D9 | Zgłoszenia automatów: „Do weryfikacji”, człowiek kwalifikuje przed startem SLA, deduplikacja odciskiem, limit zgłoszeń na przebieg | WF §4.3 |
| D10 | Podprojekt wybiera politykę z katalogu korzenia, nie tworzy własnej; własny kalendarz dozwolony | WF §1a.5 |
| D11 | Załączniki bez limitów rozmiaru i liczby, kontrola miejsca na węźle, ClamAV opcjonalnie | WF §0 pkt 10, §4.4 |
| D12 | Historia `task_events` z każdą zmianą pola i przejściem, cycle time | WF §4.4 |
| D13 | Przypisz / Zmień osobę / Przekaż z komentarzem, przekazanie hurtowe | WF §4.5 |
| D14 | Archiwizacja zamiast usuwania zadań z historią pracy | WF §4.5 |
| D15 | Znaleziska: SLA ważności (Critical 7 dni, High 30, Medium 90) jako obowiązek | SEC §10 |
| D16 | Typ „Bezpieczeństwo” dostaje politykę „SLA kalendarzowe” (24/48/72 h) | MK-d12 |

### 1.E Kalendarz roboczy

| ID | Decyzja | Źródło |
|---|---|---|
| E1 | Dni i godziny pracy w strefie projektu (domyślnie Europe/Warsaw, 8:00-16:00) | WF §4.2.1 |
| E2 | Wbudowane polskie święta ustawowe jako dane z datą obowiązywania (Wigilia od 2025) + ręczne dni wolne | WF §4.2.1 |
| E3 | Termin roboczy w godzinach pracy („24 h” = 3 dni robocze przy 8 h) | WF §4.2.1, §18 pyt. 6 |
| E4 | Termin liczony przy starcie, przeliczany po pauzie i zmianie wagi | WF §4.2.1 |
| E5 | Dzień w strefie organizacji, tej samej co kalendarz Projektów | ORG §1 |
| E6 | Proces z timerem lub kalendarzem pracy wymaga jawnej strefy IANA, kalendarz przypięty do wersji procesu [Z] | B3 §3 (strefa), BPMN §10.1 |
| E7 | Kalendarz „dziedziczony z ustawień organizacji” | MK-d04 |

### 1.F Git (GitHub/GitLab)

| ID | Decyzja | Źródło |
|---|---|---|
| F1 | GitLab i GitHub od pierwszej fazy git; Gitea później | WF §0 pkt 5, SEC §17 pyt. 2 |
| F2 | Wiązanie automatyczne po kluczu (gałąź, tytuł/opis MR, wiadomość commita), ręczne „Dowiąż” jako uzupełnienie | WF §0 pkt 11, §7.1 |
| F3 | Brak smart commits; status zmieniają zdarzenia MR/PR | WF §7.1 |
| F4 | „Utwórz gałąź” przez API, sprawdzenie „brak klucza” w MR, opcjonalny hook `commit-msg` | WF §7.1 |
| F5 | Konta: (1) GitLab self-managed z LDAP/Entra po tożsamości zewnętrznej, (2) zweryfikowany e-mail po obu stronach, (3) OAuth „Połącz konto”, (4) admin; nigdy e-mail z commita | WF §0 pkt 11, §7.2 |
| F6 | Powiązania kont w globalnym profilu użytkownika | WF §7.2 |
| F7 | MR/PR osoby bez powiązanego konta nie liczy się jako „review innej osoby” | WF §7.2 |
| F8 | GitLab: token grupy/projektu + webhook projektu; GitHub: GitHub App, `X-Hub-Signature-256`, check runs | WF §7.3 |
| F9 | Agenci mają własną tożsamość git z `Co-authored-by` zlecającego | WF §7.3 |
| F10 | Webhooki z odpytywaniem jako rezerwą; zdarzenia: push, MR/PR, review, pipeline, tag | WF §7.4 |
| F11 | Trzy tryby per źródło: A webhook, B odpytywanie `git ls-remote`, C CI wysyła wyniki (SARIF/CycloneDX) | SEC §5.1, MK-d08 |
| F12 | Endpoint `POST /v1/projekty/{project}/hooks/{gitlab|github|gitea}`, podpis przed parsowaniem, idempotencja po identyfikatorze dostawy 7 dni, jednolite 404 | SEC §5.2 |
| F13 | Zdarzenia → akcje bezpieczeństwa (MR, push, tag, zmiana manifestu, codziennie) | SEC §5.3 |
| F14 | Wyzwalanie zewnętrznego CI (Jenkins, GitLab) | SEC §5.4 |
| F15 | Moduł nie generuje `CODEOWNERS`; review modułu jest prośbą, może być bramką | WF §12.2 |
| F16 | PR z forków wyłączone do czasu kontenera per przebieg | SEC §6.2 |
| F17 | Stan: GitLab podpięty do domeny, GitHub nie | WF §7.2, §18 pyt. 8 |

### 1.G Wersje, wydania, changelog

| ID | Decyzja | Źródło |
|---|---|---|
| G1 | Wersja (`fix version`) ze stanem planowana/w stabilizacji/wydana/wspierana/poza wsparciem | WF §6 |
| G2 | „Prawda z git, zamiar z zadań”: zawartość wydania z commitów między tagami, rozbieżności z polem wersji docelowej | WF §6 |
| G3 | Tag rc → środowisko `test-X.Y.Z-rcN`; wydanie = tag + zadania w statusach końcowych + bramki + zatwierdzenie Release Managera | WF §6 |
| G4 | Linia wspierana `X.Y` z datą końca wsparcia; wydanie z SBOM, VEX, bramkami, paczką dowodową; maszyna stanów wydania | SEC §3.2, §3.3 |
| G5 | Changelog żyje w Projektach, do kopiowania; szkic LLM, zatwierdza człowiek; każde zdanie z odnośnikiem do zadań | WF §0 pkt 14, §16 |
| G6 | Wpis changelogu powstaje przy zadaniu (przy „Gotowe do wydania”) | WF §16.2 |
| G7 | Warianty: użytkownik / administrator / wewnętrzny; zadania bezpieczeństwa tylko jedną linią z odnośnikiem do advisory | WF §16.3-16.4 |
| G8 | Changelog między dowolnymi wersjami dla klienta | WF §16.5 |
| G9 | Zatwierdzony changelog niezmienny i wersjonowany | WF §16.6 |

### 1.H Środowiska testowe

| ID | Decyzja | Źródło |
|---|---|---|
| H1 | Środowisko = szablon z repo `.tentaflow/environment.yml` + sterownik + reguła + TTL | WF §8, SEC §7.1 |
| H2 | Reguły: MR (TTL 24 h), `dev` po scaleniu, rc (zamrożone), na żądanie | WF §8 |
| H3 | Sterowniki: docker-local, Portainer, Jenkins, GitLab CI, GitHub Actions (WF); tentavm w v2 (SEC) | WF §8, SEC §7.2 |
| H4 | Ta sama bramka zatwierdzania adresów co cele testów; dane syntetyczne; konta per rola | WF §8, SEC §3.3, §7.1 |
| H5 | Wymaga piaskownicy per przebieg - wspólna inwestycja z bezpieczeństwem | WF §8, §17.1 |
| H6 | Skany aktywne przypinają IP celów (ochrona przed DNS rebinding) | SEC §6.1 |

### 1.I Testy

| ID | Decyzja | Źródło |
|---|---|---|
| I1 | Testy manualne wersjonowane, przebieg robi migawkę przypadku [Z] | MD „Manual testing” |
| I2 | Automaty w `test-runner` z allowlistą hostów w Pythonie; per-run sandbox odroczony [Z] | MD „Automated testing” |
| I3 | Bramka równoległa: tester + agent testujący + agent security, reguła „wszystkie OK / pierwszy błąd wraca” | WF §3.1, §3.3 |
| I4 | Retest jako przebieg testu; zamknięcie znaleziska pentestu wymaga retestu | SEC §8 |
| I5 | Plan pentestu jako zestaw przypadków WSTG/ASVS | SEC §8 |
| I6 | Zdrowie modułu: liczba rund, otwarte błędy, przekroczenia SLA | WF §12.2 |

### 1.J Agenci AI

| ID | Decyzja | Źródło |
|---|---|---|
| J1 | Agent jako uczestnik ścieżki i wykonawca zadania, ta sama ścieżka co człowiek (review, testy, bramki) | WF §0 pkt 4, 9; §9 |
| J2 | Model domyślnie lokalny, dowolny dostawca dopuszczony; każdy werdykt zapisuje model i wersję | WF §0 pkt 4, §9 |
| J3 | Agent nie zatwierdza własnego review, nie scala, nie zamyka zadania, nie wydaje wersji | WF §9 |
| J4 | Po N (domyślnie 2) nieudanych rundach zadanie przechodzi do człowieka | WF §9 |
| J5 | Bezpieczeństwo agenta: piaskownica, token tylko do własnych gałęzi, treść zadania = dane niezaufane, wyłącznik | WF §9 |
| J6 | LLM przygotowuje, człowiek decyduje (`nie_dotyczy`, zgłoszenie ENISA, wyjątek, wydanie, advisory) | SEC §0 pkt 5, §9 |
| J7 | Dane poufne tylko do modeli lokalnych, egzekwuje `AiGateway` | SEC §9 |
| J8 | W procesach dowolny agent, zmiana agenta po publikacji = nowa wersja agenta, brak limitów kosztu i jednoczesności, agenci `cli` odrzucani [Z] | B3 decyzje 1, 2, 4; B3 §1.4 |
| J9 | Plan z dokumentów: flow map-reduce-plan-krytyk, propozycja do zatwierdzenia, nie przydziela osób | WF §0 pkt 17, §15 |

### 1.K Roadmapa

| ID | Decyzja | Źródło |
|---|---|---|
| K1 | Roadmapa narzędziem PM, także dla projektów nieprogramistycznych | WF §0 pkt 13, §13 |
| K2 | Dwie warstwy: plan bazowy (niezmienny, wersjonowany) i realizacja z prognozą | WF §13.5 |
| K3 | Przesunięcia ponad próg wymagają kategorii przyczyny (klient / wykonawca / zewnętrzna / zakres) | WF §13.5 |
| K4 | 4 typy zależności z opóźnieniem, na pozycjach i zadaniach, ścieżka krytyczna, planowanie w przód jako propozycja | WF §13.6 |
| K5 | Dokładność terminu per projekt: daty / miesiąc / kwartał | WF §13.1 |
| K6 | Brak portalu zewnętrznego; udostępnianie przez kopię/PDF | WF §13.4, §18 pyt. 10 |
| K7 | Roadmapa podprojektu własna, rodzic pokazuje zwinięte strumienie, zależności między węzłami dozwolone | WF §1a.5 |

### 1.L Zasoby i czas pracy

| ID | Decyzja | Źródło |
|---|---|---|
| L1 | Planowanie zasobów jest częścią roadmapy; alokacje centralnie w `projekty.db` | WF §0 pkt 16, §14.4 |
| L2 | Zapotrzebowanie na funkcję bez osoby | WF §14.1 |
| L3 | Utylizacja między projektami; widoczność ze struktury (`org.can_view_person_data`) | WF §14.3, ORG §4 |
| L4 | Ewidencja czasu opcjonalna per projekt, bez rankingów osób | WF §14.3a |
| L5 | Wymiar pracy = suma `share` przypisań ze struktury | ORG §4, WF §14.3 |
| L6 | Nieobecności ze struktury, wpis ręczny, eDokumenty jako dodatek na końcu | WF §14.3, ORG §0 pkt 7 |

### 1.M Bezpieczeństwo

| ID | Decyzja | Źródło |
|---|---|---|
| M1 | Perspektywa producenta CRA; NIS2 dotyczy klientów, do nas przez umowy | SEC §0 pkt 1 |
| M2 | Narzędzia w kontenerach, wyniki normalizowane do SARIF i CycloneDX | SEC §0 pkt 6, §6.1 |
| M3 | Skanowanie aktywne tylko na zatwierdzonych środowiskach z listą hostów | SEC §0 pkt 7 |
| M4 | Wspólny wykonawca tylko dla repozytoriów własnych; kontener per przebieg warunkiem F3 | SEC §6.2 |
| M5 | Odcisk SARIF/SCA, jedno znalezisko z listą wydań, „nie wykrywane” zamiast automatycznego zamknięcia | SEC §6.3 |
| M6 | Codzienne dopasowanie SBOM wszystkich wspieranych wydań do bazy podatności | SEC §5.3, §6.3 |
| M7 | CVSS 4.0, EPSS i KEV jako atrybuty; KEV to tylko sugestia „aktywnie wykorzystywanej” | SEC §6.3 |
| M8 | Biblioteki wklejone ręcznie rozpoznawane i wpisywane do CycloneDX; plik bez wpisu blokuje MR | SEC §6.4 |
| M9 | Maszyna stanów znaleziska i sprawy PSIRT; potwierdzone znalezisko tworzy zadanie `security` z terminem | SEC §3.3 |
| M10 | Zegar CRA: 24 h i 72 h od wiedzy o wykorzystaniu, 14 dni od stanu `wydana`; każdy termin to obowiązek z eskalacją | SEC §3.3, §10 |
| M11 | ENISA SRP: v1 generuje treść, checklistę, zapisuje numer; wysyłka ręczna | SEC §1.2, §11 |
| M12 | Advisory CSAF 2.0, VEX CycloneDX, lista kontaktów bezpieczeństwa klientów, dziennik doręczeń | SEC §11 |
| M13 | Silnik obowiązków: reguła → wystąpienie z terminem, właścicielem, eskalacją; katalog 14 reguł | SEC §10 |
| M14 | Wyjątki z wygaśnięciem, środkami kompensującymi, zatwierdzającym | SEC §3.2, MK-e08 |
| M15 | Paczka dowodowa wydania w CAS, niezmienna, 10 lat, także po archiwizacji; podpis cosign | SEC §12, MK-e07 |
| M16 | Projekt z modułem nie da się usunąć w okresie retencji dowodów | SEC §12 (a jednocześnie §17 pyt. 6 otwarte) |
| M17 | Dokumenty CRA z szablonów: ocena ryzyka, tabela Zał. I, informacje dla użytkownika, deklaracja UE | SEC §12 |
| M18 | Pentesty: zlecenia, konta czasowe, import raportu przez LLM jako propozycje | SEC §8 |
| M19 | Ankiety bezpieczeństwa klientów (NIS2/DORA) wypełniane LLM z odnośnikami do dowodów | SEC §9 |
| M20 | Poza zakresem: własne CI, automatyczna wysyłka do ENISA, portal publiczny, fuzzing, RASP | SEC §1.2 |
| M21 | Pierwsze projekty pilotażowe: TentaFlow (Rust), potem NextApp (.NET + npm + biblioteki ręczne) | SEC §16 |

### 1.N Struktura organizacyjna i prywatność

| ID | Decyzja | Źródło |
|---|---|---|
| N1 | Struktura w core, jednostki dowolnej głębokości, stanowiska, linie primary/functional, daty obowiązywania `[od, do)` | ORG §0, §1 |
| N2 | Zapis tylko `org.admin`; zastępstwa czasowe ustawia sama osoba i admin | ORG §0 pkt 6, §2.2 |
| N3 | `org.escalation_chain`: przełożony → zastępcy kierownika (tylko pod nieobecność) → zastępstwo → wyżej; liczony w chwili eskalacji [Z S3] | ORG §2.1a |
| N4 | Nieobecność bez powodu (decyzja 2026-10-09); daty widzi osoba, przełożeni w linii głównej, admin | ORG §1, §2.1a, §6.3 |
| N5 | Ekran „Do przekazania”: odejście / nieobecność / usunięcie z projektu [Z S3 częściowo] | ORG §2.6 |
| N6 | Usługa `privacy/`: rejestr kategorii, pseudonimizacja kluczem organizacji, polityki retencji (domyślnie puste), legal hold, żądania art. 15/17 | ORG §6.4 |
| N7 | Projekty deklarują kategorie danych osobowych, w tym zrzuty ekranu ze zgłoszeń automatów | WF §14.3b |
| N8 | Compliance Core: AI audit z retencją min. 6 miesięcy (183 dni), DSAR, DPIA, rejestr naruszeń, Document Center | CC, MD „Compliance Core” |

### 1.O Model danych

| ID | Decyzja | Źródło |
|---|---|---|
| O1 | Baza projektu: `workflow_defs/versions`, `task_types/fields/values`, `task_events`, `task_links`, `task_git_refs`, `task_step_reviews`, `sla_policies`, `work_calendars`, `calendar_days_off`, `task_sla_clock`, `task_occurrences`, `sprints`, `versions`, `modules`, roadmapa, changelog, `env_templates/instances`, tabele propozycji planu | WF §10 |
| O2 | Baza główna: drzewo, `task_index`, `task_key_aliases`, `resource_allocations`, `time_entries`, `user_forge_identities` | WF §10 |
| O3 | Moduł bezpieczeństwa: tabele `sec_*` w bazie projektu (18 tabel), `project_members.capabilities` i `expires_at` w bazie głównej | SEC §15 |
| O4 | Struktura: `org_units`, `org_positions`, `org_reporting_lines`, `org_assignments`, `org_deputies`, `org_absences`, `org_change_requests` | ORG §1 |
| O5 | BPMN: `bpmn_*` w bazie platformy, ~70 kodów incydentów, dowody przypięte do wersji [Z] | B4 §0 |
| O6 | Protokół `ProjectStudioPayload` append-only, nowe funkcje w nowych pod-enumach | MD „Wire contract” |

### 1.P Fazy

| ID | Decyzja | Źródło |
|---|---|---|
| P1 | P0 uprawnienia → P1 zadanie i historia → P1b podprojekty → P2 workflow → P3 git → P4 wersje/sprinty/moduły → P4b roadmapa/changelog → P4c zasoby i plan z dokumentów → P5 środowiska i agenci | WF §17 |
| P2 | Kolejność łączona P0 → S0 → P1 → P1b → P2 → S1/S2 → P3 → S3 → P4/P4b → P4c → P5 | WF §17.1, ORG §7 |
| P3 | Bezpieczeństwo F0 fundament → F1 SBOM i podatności → F2 PSIRT i obowiązki → F3 bramki i LLM (warunek: kontener per przebieg) → F4 środowiska i DAST → F5 pentesty i dokumenty | SEC §16 |
| P4 | BPMN B0-B5; B1-B3 zamknięte, B4 częściowo | BPMN §8, §10 |
| P5 | Compliance Core C1-C10, większość TODO/PARTIAL | CC „Zadania” |

## 2. Ocena krytyczna per grupa

### 2.A Model projektu i podprojektów

**Spójne.** Drzewo węzłów z osobnymi bazami, indeks centralny z outboxem, aliasy kluczy
i zakończenie podprojektu to przemyślany, wykonalny model. Uzasadnienie osobnych baz (wycinanie
klienta przy końcu umowy, A6) jest trafne. Limit 4 poziomów jest rozsądny.

**Sprzeczne / niedookreślone.**
1. **Klient nie jest bytem, tylko węzłem drzewa pod produktem.** Klient, który ma dwa produkty
   (NextApp i TentaFlow), pojawia się dwa razy, w dwóch poddrzewach, bez wspólnej umowy, kontaktów
   ani SLA. Nie ma encji „Klient”, „Umowa”, „Instalacja” (klient × produkt × wersja × środowisko).
   „Wersja u klienta” (A12) to pole podprojektu, a nie rejestr instalacji (klient może mieć test
   i produkcję w różnych wersjach, kilka lokalizacji). Lista odbiorców powiadomienia CRA (A13)
   jest więc przybliżeniem.
2. **Kontakty klientów zdublowane.** SEC §15 ma `sec_customer_contacts` per projekt, MD mówi, że
   addon `contacts` jest „CRM source of truth”, a ORG §0 pkt 3 zabrania core zależeć od addonu.
   Plan nie rozstrzyga, skąd brać kontakty klienta (powiadomienia o podatnościach, eskalacje
   klienta, raport SLA).
3. **Repozytorium dostosowań klienta** (WF §1a.5 „Integracje git: własne”) oznacza, że klient może
   mieć własny build (produkt + dostosowania). SEC zakłada „bezpieczeństwo na produkcie”: kto
   generuje SBOM i paczkę dowodową dla builda klienta? Niedookreślone.
4. **Projekt = produkt CRA (A3) a drzewo.** Nie jest powiedziane, że moduł bezpieczeństwa wolno
   włączyć tylko na węźle-produkcie, ani co znaczy włączenie go w podprojekcie klienta.

**Przeładowane.** Dziedziczenie per obszar z trybami Dziedziczy/Własne/Przywróć z różnicą (WF §1a.5)
dla 11 obszarów to dużo konfiguracji. Dla zespołu 5-30 osób wystarczy dziedziczenie z możliwością
nadpisania 3 obszarów (workflow, typy, umowa/SLA) i reszta zawsze dziedziczona.

### 2.B Funkcje, role, uprawnienia

**Spójne.** Rozdzielenie funkcji od poziomu uprawnień, macierz egzekwowana na serwerze, jawne
`security.confidential` i poufność na warstwie danych (B10) to dobre decyzje.

**Sprzeczne.**
1. **„capabilities” vs „functions”.** SEC §3.1, §2.2 i §15 nadal mówią o kolumnie
   `project_members.capabilities`, mimo że SEC §4.2 przechodzi na funkcje z WF, a WF §10 dodaje
   `project_members.functions (JSON)`. Dwie nazwy jednej kolumny. SEC §10 (właściciele obowiązków)
   używa starych nazw `psirt`, `champion`, `release`, `editor+`.
2. **Lokalizacja `project_members`.** MD: członkowie są w rejestrze `projects.db`. WF §10 wymienia
   `project_members` w „Zmiany w istniejących” bezpośrednio po tabelach bazy projektu, co sugeruje
   bazę projektu. SEC §15 słusznie mówi o bazie głównej. Do ujednolicenia.
3. **Obserwator a zakładanie zadań.** WF §4.3 daje `tasks: create` każdej funkcji, także
   Obserwatorowi, a macierz WF §2.2 daje Obserwatorowi `tasks: R`. Poziom R nie obejmuje tworzenia.
4. **Lista obszarów niepełna.** WF §2.2 wymienia obszary bez `roadmap`, `modules`, `changelog`,
   `time`, `resources`, a tabela pod nią je zawiera.
5. **Uprawnienie „przydzielanie”** (WF §4.5) nie występuje w macierzy.

**Niedookreślone.** Nie ma funkcji „Klient” jako zewnętrznego użytkownika podprojektu
(zgłaszający w imieniu klienta, akceptujący odbiór, odbiorca raportu SLA). Obserwator/Klient
z WF §2.1 ma za mało praw do pracy w utrzymaniu (zgłoszenie, komentarz, akceptacja obejścia)
i za dużo widoczności (Pulpit, Wydania produktu).

### 2.C Workflow i BPMN

**Spójne.** Dwie warstwy (C1) są zrealizowane i dobrze uzasadnione. Kontrakt wyniku, weryfikacja,
trwałe wywołania usług, incydenty, ponowienia i migracja instancji to solidny fundament pod
procedury.

**Sprzeczne.**
1. **WF nie został zaktualizowany po przyjęciu warstwy procesów.** WF §0 pkt 3 jest oznaczony
   „ZASTĄPIONE … do potwierdzenia”, ale §3.2 nadal mówi „Wykonanie nadal należy do Projektów (stan
   zadania w bazie projektu, §0 decyzja 3)”, a model danych WF §10 ma `workflow_defs`,
   `workflow_versions` („JSON węzłów zgodny z blokami flow”), `task_sla_clock` i kolumnę
   `tasks.status`. Warstwa BPMN ma własne `bpmn_versions`, `bpmn_instances`, `bpmn_user_tasks`,
   `bpmn_timers`. Dwie maszyny stanów i dwa repozytoria definicji w planach naraz.
2. **SLA jako zdarzenie brzegowe na zadaniu użytkownika (BPMN §7) nie pasuje do semantyki SLA.**
   SLA biegnie przez **cały** cykl zgłoszenia (analiza → realizacja → review → testy → wdrożenie),
   przez wiele zadań użytkownika, z pauzami w „Czeka na informacje” i z celami zależnymi od
   polityki (obejście albo poprawka, WF §4.2). Timer brzegowy na jednym zadaniu użytkownika liczy
   czas przebywania w jednym kroku i nie ma pauzy. Plan nie pokazuje, jak zrobić pauzę zegara
   w BPMN (BPMN 2.0 nie ma pauzy timera).
3. **Kalendarz przypięty do wersji procesu** (C14, E6) vs kalendarz projektu/podprojektu
   z danymi świąt aktualizowanymi bez zmiany kodu (E2) i z kalendarzem klienta (D10). Jeżeli
   kalendarz jest przypięty do opublikowanej wersji procesu, aktualizacja świąt lub inny kalendarz
   klienta wymagałyby nowej publikacji i migracji instancji.
4. **Trzy mechanizmy terminów naraz:** `task_sla_clock` (WF §10), silnik obowiązków `sec_obligations`
   z eskalacją (SEC §10) i timery BPMN (BPMN §7). Do tego „SLA” przepływów (SLA-AI). Zegar CRA
   (M10) w SEC jest wierszem `sec_psirt_clock` + obowiązkiem, a BPMN B0 planował PSIRT jako proces.
5. **Dostęp do instancji procesu** (B4 §3.2: inicjator, przypisany, właściciel definicji,
   `processes.monitor`) nie zna członkostwa ani funkcji w projekcie. Gdy zadanie Projektów jest
   instancją procesu, widoczność musi wynikać z macierzy projektu (WF §2.2) i z poufności (B10).
   Plan tego nie łączy. B3 §10 pkt 10 zostawia „wiązanie `process_activity`” z projektem otwarte.
6. **Definicja procesu jest organizacyjna (Flow Builder), a workflow projektu jest per projekt
   z dziedziczeniem.** Nie ustalono, kto jest właścicielem definicji workflow projektu (B4 daje
   właścicielowi definicji prawa monitora, ponowień i migracji) ani jak podprojekt „dziedziczy”
   wersję procesu rodzica.
7. **Agent-programista w procesie.** WF §9 przewiduje agenta piszącego kod (piaskownica
   `code_studio`), a B3 §1.4 odrzuca agentów runtime `cli` przy publikacji. Agent kodujący jako
   krok procesu nie ma dziś ścieżki.

**Niedookreślone (kluczowe dla celu właściciela).**
- **Nie ma ani jednej procedury obsługi z terminami.** BPMN-EX to ścieżka wytwarzania bez timerów.
  Nie istnieje (nawet jako szkic) proces „Obsługa błędu klienta” ani proces „Obsługa podatności”.
  Silnik je umie (timery w kalendarzu roboczym, brzegowe eskalacje, wiadomości), ale plany ich nie
  opisują. Odpowiedź na pytanie (b) w §2.Q.
- Skalowanie: instancja na każde zadanie (tysiące instancji, timery, odpytywanie monitora co 3 s,
  pętla 4 jobów) nie ma pomiaru ani budżetu.
- Kolumna tablicy = aktywne zadanie użytkownika. Przy bramce AND zadanie ma kilka aktywnych zadań
  użytkownika naraz; reguła „do której kolumny trafia karta” jest opisana tylko dla przypadku
  „Testy 2/3”.

**Przeładowane.** Reguły przydziału (5 trybów), kroki agentów, bramki inkluzywne, zdarzenia
w workflow każdego typu zadania to dużo dla zespołu 5-30 osób. Rekomendacja: biblioteka 4-5
procesów referencyjnych utrzymywanych centralnie, a edycja tylko przez właściciela procesów
(nie każdego PM).

### 2.D Zadania, typy, waga, priorytet, SLA

**Spójne.** Rozdzielenie wagi i priorytetu, uzasadnienie przy zmianie wagi, kwalifikacja zgłoszeń
automatów przez człowieka przed startem SLA, deduplikacja, przekazania - wszystko poprawne.

**Sprzeczne.**
1. **SLA per klient: decyzja D5 jest sprzeczna z celem właściciela** („SLA uzgodnionego
   z konkretnym klientem”) oraz z samymi planami:
   - WF §15.2 etap 2 wyciąga z umowy „warunek formalny (SLA wymagane od wykonawcy, kary umowne)”,
     ale nie ma gdzie go zapisać,
   - WF §13.5 przewiduje raport przesunięć „w projektach z karami umownymi”,
   - MK-a07 pokazuje „1 blisko terminu SLA u klienta” i „SLA wstrzymane (czeka na klienta)”,
   - podprojekt utrzymania klienta (WF §1a) istnieje właśnie po to, żeby obsługiwać klienta.
2. **Dwie skale ważności bez mapowania.** Błędy: krytyczny/istotny/mało istotny (D2). Znaleziska:
   CVSS Critical/High/Medium/Low z SLA 7/30/90 dni (D15). Potwierdzone znalezisko tworzy zadanie
   `security` „z terminem SLA” (M9), ale nie wiadomo z jakiej polityki. MK-d12 przypisuje typowi
   Bezpieczeństwo „SLA kalendarzowe” 24/48/72 h, co jest sprzeczne z 7/30/90 dni w SEC §10.
3. **Jeden cel zegara na politykę** (WF §4.2: „wybór w polityce, bo cel bywa różny”). Umowy
   serwisowe mają zwykle trzy cele jednocześnie: reakcja, obejście, rozwiązanie.

**Niedookreślone.** Priorytet nie ma skali (P1-P4?) ani reguły wyprowadzenia (wpływ × pilność).
Brak pojęcia „zgłoszenie serwisowe” (incident) vs „błąd produktu” (defect): jedno zgłoszenie
klienta może prowadzić do błędu produktu naprawianego w innym węźle (NA) i wydanego w wersji
2.5.1, a SLA klienta biegnie na zgłoszeniu ECU. Plan ma tylko „powiązane” zadania.

### 2.E Kalendarz roboczy

**Spójne.** Dane świąt z datą obowiązywania, poprawna obsługa DST, konwencja godzin pracy, podgląd
przeliczenia (MK-d04).

**Niedookreślone.** Tylko polskie święta wbudowane; klient zagraniczny ma „własny kalendarz”, ale bez
zestawów świąt innych krajów. Brak godzin wsparcia zależnych od wagi (np. krytyczne 24/7, reszta
8x5), co jest standardem w umowach. Nie wiadomo, czy kalendarz jest projektu, organizacji (MK-d04:
„dziedziczony z ustawień organizacji”), czy wersji procesu (C14). Godziny 8:00-16:00 jako domyślne
dla wsparcia klienta są wąskie (typowo 8:00-17:00 lub 9:00-17:00 w umowach).

### 2.F Git

**Spójne.** Klucz zadania jako główne wiązanie, brak smart commits, tożsamość z API dostawcy
zamiast pola author, GitHub App zamiast PAT, idempotencja i podpis webhooków przed parsowaniem.

**Sprzeczne.**
1. **Gitea:** SEC §5.2 ma endpoint i weryfikację Gitea, a SEC §17 pyt. 2 mówi „Gitea później”.
2. **Endpoint per projekt a GitHub App.** SEC §5.2 zakłada `…/projekty/{project}/hooks/github`.
   GitHub App ma jeden adres webhooka dla całej instalacji (wszystkie repozytoria wszystkich
   projektów), z `installation.id` i `repository.id` w treści. Routing do projektu musi iść po
   repozytorium, nie po adresie.
3. **MK-d08** opisuje „Utwórz gałąź … przenosi je do W realizacji”, a WF §7.1 mówi, że status
   zmieniają tylko zdarzenia MR/PR. Drobne, ale to jest dokładnie ta klasa „automatycznych przejść”,
   którą trzeba zdefiniować raz.
4. **Klienci forge** są w `project_studio/security/forge/` (SEC §2.2, §15), a potrzebuje ich P3
   (workflow) przed modułem bezpieczeństwa. Powinny być w module wspólnym.

**Niedookreślone (pytanie f w §2.Q).** Różnice API nie są opisane; brak decyzji, czy importujemy
alerty bezpieczeństwa dostawcy (Dependabot, GitHub code scanning, GitLab vulnerability report);
brak decyzji o synchronizacji issues (właściciel mówi „zadania połączone z GitHub/GitLab”, plan
łączy tylko commity/gałęzie/MR); brak obsługi limitów API, ponownego doręczenia
(GitHub deliveries API) i rekoncyliacji po przerwie.

### 2.G Wersje, wydania, changelog

**Spójne.** „Prawda z git, zamiar z zadań”, changelog przy zadaniu z ugruntowaniem i zakazem
szczegółów bezpieczeństwa, changelog między wersjami dla klienta.

**Sprzeczne.** Trzy byty o podobnym znaczeniu: `versions` (WF §10, stany G1), `sec_releases`
z własną maszyną stanów (SEC §3.3) i `sec_support_lines` (SEC §3.2). Stany WF (planowana /
w stabilizacji / wydana / wspierana / poza wsparciem) i SEC (szkic → budowanie → bramki →
zablokowane/gotowe → zatwierdzone → opublikowane → wspierane → poza_wsparciem) się nakładają.

**Niedookreślone.** Pole `fix_version_id` jest pojedyncze (WF §10), a poprawka podatności we
wspieranych liniach wymaga wielu wersji naprawczych (2.4.4, 2.5.1) i backportów (zob. §2.Q g).
Brak rozróżnienia wydania bezpieczeństwa od funkcjonalnego (CRA Zał. I cz. II pkt 2 wymaga
dostarczania poprawek bezpieczeństwa oddzielnie od funkcjonalnych, gdzie to technicznie możliwe).
Brak dystrybucji i potwierdzenia wdrożenia u klienta (kto, kiedy zainstalował 2.5.1).

### 2.H Środowiska testowe

**Spójne.** Jeden szablon w repo, ta sama bramka adresów, przypięcie IP dla skanów aktywnych.

**Sprzeczne.** Lista sterowników różni się (WF: GitHub Actions; SEC: tentavm, brak GitHub
Actions). Tabele `env_templates`/`env_instances` (WF §10) vs `sec_env_templates` (SEC §15) to
duplikat. Faza: WF §8 nazywa piaskownicę wspólną inwestycją „F4 tam”, a SEC §6.2 robi z kontenera
per przebieg warunek wejścia F3.

### 2.I Testy

**Spójne.** Wersjonowane przypadki, migawki przebiegów, retest, licznik rund.

**Niedookreślone.** Brak planu testów wydania (zakres regresji, kryteria wyjścia), brak śledzenia
wymaganie → przypadek → wynik poza planem z dokumentów, brak testów akceptacyjnych klienta (UAT)
jako kroku procesu (MK-a07 ma kolumnę „Odbiór u klienta”, plan nie). Raporty testów jako dowód do
dokumentacji technicznej CRA (Zał. VII) nie są wymienione. Brak widoku testera (kolejka retestów,
środowiska rc, moje przebiegi) w spisie ekranów.

### 2.J Agenci AI

**Spójne.** Ta sama ścieżka dla agenta i człowieka, granice decyzji, ujście z wiązaniem serwera,
dane niezaufane.

**Sprzeczne.**
1. **Egzekwowanie „dane poufne tylko lokalnie” przez `AiGateway`** (SEC §9) a stan CC: wpięcie
   węzła LLM silnika flow do `AiGateway` jest TODO (CC C3.4), streaming addonów PARTIAL (C3.5).
   Agent w procesie wykonuje się przez flow. Obietnica nie ma dziś punktu egzekwowania.
2. **Decyzje B3 (dowolny agent, brak limitów kosztu i jednoczesności, J8)** vs SEC §9
   (polityka projektu dla danych poufnych) i WF §9 (wyłącznik per projekt). W procesie zadania
   poufnego krok z agentem na modelu zewnętrznym nie ma w planie blokady na etapie publikacji.
3. SEC §17 pyt. 1 nadal pyta, czy wymuszać model lokalny dla poufnych, choć SEC §9 to już
   rozstrzyga.

### 2.K Roadmapa

Odpowiedź na pytanie (e) w §2.Q.

### 2.L Zasoby i czas pracy

**Spójne.** Centralne alokacje, widoczność ze struktury, ewidencja czasu bez rankingów.

**Sprzeczne.** WF §14.1 „powód nieobecności widzi tylko osoba i przełożony” vs ORG (decyzja
2026-10-09) „powodu nie przechowujemy wcale”. WF §14.3a „PM widzi ewidencję w zakresie projektu”
vs ORG §2.1a „PM projektu i zarząd nie zamodelowani” w S3.

**Przeładowane.** Planowanie zasobów, utylizacja między projektami, plan bazowy alokacji i ścieżka
krytyczna to funkcje klasy PPM. Nagłówek WF wyklucza „planowanie zasobów”, a WF §0 pkt 16 i §14 je
dodają. Dla celu właściciela (SDLC + SLA + CRA) to nie jest ścieżka krytyczna i może iść na koniec.

### 2.M Bezpieczeństwo

Odpowiedzi na pytania (c) i (d) w §2.Q. Dodatkowo:

**Spójne.** Model zagrożeń modułu (SEC §14) jest dobry: zakres skanów, przypięcie IP, tokeny poza
kontenerem, łańcuch dostaw narzędzi, niezmienność dowodów. Deduplikacja i cykl życia znalezisk
(„nie wykrywane” zamiast cichego zamknięcia) są poprawne.

**Sprzeczne.** M16 (projekt z modułem nie da się usunąć) vs SEC §17 pyt. 6 (otwarte). WF §1a.8a
retencja „domyślnie 5 lat” vs ORG §6.4 „wartości domyślne puste = nie usuwaj do decyzji prawnej”.

### 2.N Struktura organizacyjna i prywatność

**Spójne.** Daty obowiązywania, algorytm eskalacji liczony w chwili eskalacji, pseudonimizacja,
legal hold. Większość zrealizowana (S0-S3 w MD/ORG).

**Niedookreślone.** Eskalacja SLA klienta wymaga dwóch łańcuchów: wewnętrznego (struktura) i po
stronie klienta (kontakty eskalacyjne z umowy). ORG obsługuje tylko pierwszy.

### 2.O Model danych

**Sprzeczne.** Duplikaty i kolizje opisane wyżej: `capabilities`/`functions`, `versions`/
`sec_releases`/`sec_support_lines`, `env_templates`/`sec_env_templates`, `task_sla_clock`/
`sec_obligations`/`bpmn_timers`, `sla_policies` (Projekty) vs `sla_*` (Flow Builder),
`workflow_defs`/`bpmn_versions`, `tasks.task_type` (SEC §3.1 dopisuje `security`) vs
`task_types` (WF §10).

**Niedookreślone.** Brak tabel: klient, umowa, plan SLA, instalacja/wdrożenie u klienta, zgłoszenie
serwisowe, raport SLA, kredyt/kara, incydent bezpieczeństwa (CRA art. 14 ust. 3), wymaganie
bezpieczeństwa/kontrola (mapa Zał. I), ocena zgodności.

### 2.P Fazy

**Sprzeczne.** Trzy niezależne harmonogramy (P, S, F, B) z jedną kolejnością łączoną tylko dla P i S.
F0 (webhooki, klienci forge) dubluje P3. PSIRT (F2) jest za F1, a art. 14 CRA obowiązuje od
11.09.2026. B0 (prototyp PSIRT) nie ma śladu realizacji, mimo że B1-B3 są zamknięte.

### 2.Q Odpowiedzi na pytania szczególne

#### (a) Czy SLA jest modelowane per klient/umowa?

**Nie.** Model to polityka per projekt z katalogu korzenia (D4, D5, D10), z jednym zestawem progów
per waga, jednym celem zegara, jednym kalendarzem na projekt. Brakuje:

| Potrzeba z umowy serwisowej | Stan w planach |
|---|---|
| wielu klientów jednego produktu z różnymi umowami | tylko przez wybór innej polityki z katalogu korzenia w podprojekcie (D10); polityka nie zna klienta ani umowy |
| klient z kilkoma produktami, jedna umowa | niemożliwe (klient jest węzłem pod produktem) |
| różne progi reakcji / obejścia / naprawy | jeden cel na politykę (WF §4.2) |
| macierz priorytetu (wpływ × pilność, P1-P4) | brak; tylko waga 3-stopniowa |
| godziny wsparcia zależne od priorytetu (P1 24/7, reszta 8x5) | jedna podstawa liczenia na politykę |
| kalendarz klienta (święta kraju klienta, godziny klienta) | „własny kalendarz” bez zestawów świąt innych krajów |
| pauzy z powodem i przypisaniem strony (czeka na klienta, brak dostępu, okno serwisowe) | statusy pauzy bez kategorii strony |
| eskalacje po stronie klienta i dostawcy | tylko wewnętrzny łańcuch (ORG) |
| raport SLA dla klienta (okres, % dotrzymania, wykluczenia, uzasadnienia pauz) | brak; tylko „1 naruszenie” w raporcie tygodniowym (MK-b03) |
| cel umowny „X% zgłoszeń w terminie” | brak; mierzone tylko pojedyncze naruszenia |
| kary/kredyty serwisowe | brak; jedynie kategorie przesunięć roadmapy (WF §13.5) |
| SLA na podatności z umów NIS2 (np. „krytyczna poprawka w 72 h”) | SLA znalezisk jest wewnętrzne (D15), bez związku z umową |
| wersja/okres umowy, aneksy | brak |

Wniosek: decyzja D5 („bez polityk per klient”) musi zostać odwrócona, jeżeli system ma pilnować SLA
uzgodnionego z konkretnym klientem. Propozycja modelu w §4 (zmiana Z1).

#### (b) Czy BPMN jest użyte jako procedura z terminami, czy tylko edytor statusów?

**W planach Projektów tylko jako edytor statusów.** WF §3.1-3.3 i MK-d01 opisują statusy,
przejścia, przydziały i bramki. Jedyne odniesienie do terminów w BPMN to „SLA = zdarzenie brzegowe
czasowe na zadaniu użytkownika” (BPMN §7), które jest semantycznie niepoprawne dla SLA (§2.C pkt 2).
BPMN-EX nie ma żadnego timera ani zdarzenia brzegowego. Nie ma procesu obsługi podatności (z krokami:
potwierdzenie przyjęcia 2 dni robocze, triage, ocena wersji, VEX, poprawka per linia, wydanie,
advisory, powiadomienie klientów, art. 14 24 h/72 h/14 dni) ani procesu obsługi błędu klienta
(rejestracja, kwalifikacja, reakcja, obejście, poprawka, wdrożenie u klienta, akceptacja klienta).
Zegar CRA i obowiązki SEC realizuje własnym silnikiem obowiązków (SEC §10), nie BPMN.

Silnik ma już wszystko, co potrzebne: timery w kalendarzu roboczym, zdarzenia brzegowe
nieprzerywające (eskalacja) i przerywające, wiadomości z korelacją (odpowiedź klienta, MR scalony,
wydanie opublikowane), call activity (poprawka w produkcie wywołana z zgłoszenia klienta), polityki
ponowień, monitor i incydenty. Brakuje: (1) pauzowalnego zegara SLA, (2) wiązania instancji
z zadaniem i uprawnieniami projektu, (3) zadań eskalacji wywołujących `org.escalation_chain`,
(4) trwałych powiadomień i e-maila (B4 ma tylko toast), (5) dwóch referencyjnych procesów.

#### (c) Czy CRA jest pokryte w całości?

| Obowiązek CRA | Pokrycie w planach | Ocena |
|---|---|---|
| Ocena ryzyka cyberbezpieczeństwa produktu, aktualizowana przez cały okres wsparcia (art. 13) | szablon „ocena ryzyka” (SEC §12), modele zagrożeń per zmiana (SEC §3.2) | częściowe: brak oceny na poziomie produktu z przeglądem przy każdej istotnej zmianie i powiązaniem z wymaganiami |
| Zał. I cz. I - wymagania zasadnicze (brak znanych podatności przy wprowadzeniu, bezpieczna konfiguracja domyślna, aktualizacje bezpieczeństwa z automatyką domyślnie, kontrola dostępu, poufność, integralność, minimalizacja danych, dostępność, ograniczenie powierzchni ataku, rejestrowanie zdarzeń, bezpieczne usuwanie danych) | tylko „tabela Zał. I” jako dokument z szablonu (SEC §12) | brak: nie ma macierzy wymaganie → kontrola → dowód per produkt i wersja |
| Zał. I cz. II pkt 1 - identyfikacja komponentów, SBOM | SBOM per wydanie, scalanie, komponenty ręczne (SEC §1.1, §6.4) | dobre |
| Zał. I cz. II pkt 2 - usuwanie podatności bez zwłoki, poprawki bezpieczeństwa oddzielnie od funkcjonalnych | SLA znalezisk, zadania `security` | częściowe: brak rozdzielenia wydań bezpieczeństwa i backportów |
| Zał. I cz. II pkt 3 - regularne testy i przeglądy | SAST/DAST/pentest, obowiązki | dobre |
| Zał. I cz. II pkt 4 - publiczne ujawnienie naprawionych podatności | advisory CSAF (SEC §11), ale portal publiczny poza zakresem (SEC §1.2) | luka: nie ma kanału publikacji (strona advisory, `provider-metadata.json` CSAF) |
| Zał. I cz. II pkt 5 - polityka CVD | tylko obowiązek `security.txt Expires` (SEC §10) | luka: brak dokumentu polityki CVD, terminów embarga, procesu z badaczem |
| Zał. I cz. II pkt 6 - adres kontaktowy do zgłaszania podatności | `security@` IMAP (SEC §11) | częściowe |
| Zał. I cz. II pkt 7 - bezpieczna dystrybucja aktualizacji | podpis cosign, provenance (MK-e07) | częściowe: brak modelu kanału dystrybucji do klientów |
| Zał. I cz. II pkt 8 - aktualizacje bezpieczeństwa bez zwłoki i bezpłatnie, z komunikatem | advisory + powiadomienia | częściowe: brak śledzenia „dostarczono klientowi / zainstalowano” |
| Okres wsparcia (co do zasady min. 5 lat, z uzasadnieniem; data końca podana przy zakupie) | „okres wsparcia, linie wspierane” (SEC §1.1), obowiązek 90 dni przed końcem (SEC §10) | częściowe: brak uzasadnienia okresu, powiązania z umową klienta i informacji przy sprzedaży |
| Dostępność poprawek przez min. 10 lat od wydania lub do końca wsparcia | brak | luka |
| Należyta staranność wobec komponentów stron trzecich, w tym open source | ocena nowej zależności (licencja, Scorecard, CVE) (SEC §5.3, §9) | dobre |
| Zgłoszenie podatności w komponencie do opiekuna (upstream) | brak | luka |
| Art. 14 ust. 1-2 - aktywnie wykorzystywana podatność: wczesne ostrzeżenie 24 h, zgłoszenie 72 h, raport końcowy najpóźniej 14 dni po udostępnieniu poprawki lub środka zaradczego | zegar 24/72 h/14 dni (SEC §3.3), MK-e05 | dobre co do terminów; start 14 dni „od stanu wydana” trzeba rozszerzyć o „środek zaradczy” (obejście) |
| Art. 14 ust. 3-4 - poważny incydent mający wpływ na bezpieczeństwo produktu: 24 h, 72 h, raport końcowy w ciągu 1 miesiąca od zgłoszenia | brak | **luka** (incydenty nie istnieją w modelu; rejestr naruszeń CC dotyczy RODO) |
| Art. 14 ust. 8 - informowanie użytkowników, w miarę możliwości w formacie maszynowym | lista klientów z wersji u klienta, CSAF/VEX | częściowe (lista oparta na polu podprojektu, nie rejestrze instalacji) |
| Zgłoszenie przez jednolitą platformę ENISA do CSIRT koordynatora | ręcznie, treść pól (SEC §11, MK-e05) | dobre jak na v1 |
| Pojedynczy punkt kontaktowy dla użytkowników | brak jako konfiguracja produktu | luka |
| Dokumentacja techniczna (Zał. VII) | „komplet dokumentacji technicznej CRA” w F5 (SEC §16) bez struktury | luka strukturalna |
| Informacje i instrukcje dla użytkownika (Zał. II) | szablon „informacje dla użytkownika” | częściowe: brak pól (cel, ryzyka, wsparcie, data końca, instrukcje bezpiecznej instalacji/aktualizacji/wycofania, dostęp do SBOM) |
| Kategoria produktu (domyślna / ważna klasa I / II / krytyczna) i procedura oceny zgodności (moduł A / B+C / H, jednostka notyfikowana, normy zharmonizowane) | „kategoria z uzasadnieniem” w ustawieniach (SEC §1.1) | luka: brak procesu oceny zgodności |
| Deklaracja zgodności UE (Zał. V), oznakowanie CE | szablon deklaracji (SEC §12) | częściowe |
| Przechowywanie dokumentacji i deklaracji przez 10 lat lub okres wsparcia | paczki 10 lat (SEC §12) | dobre dla paczek, brak dla dokumentacji produktu |
| Istotna modyfikacja produktu (nowa ocena) | brak | luka |
| Obowiązki wobec organów nadzoru rynku (udostępnienie dokumentacji, SBOM na żądanie) | eksport audytorski (SEC §12) | częściowe |

Wniosek: pokryty jest dobrze filar „obsługa podatności” (Zał. I cz. II pkt 1-3, art. 14 dla
podatności). Nie są pokryte: wymagania zasadnicze cz. I jako macierz kontroli, incydenty art. 14
ust. 3-4, CVD i publikacja, ocena zgodności, struktura dokumentacji technicznej, okres dostępności
poprawek, upstream. Warto dodać, że źródło szablonów (`CyberSecurity/`) nie jest dostępne (§0.1).

#### (d) Czy SSDLC ma fazy i bramki?

**Nie jako model.** SEC ma elementy SSDLC: klasyfikacja `security-impact` (projektowanie),
modele zagrożeń przy `high`, przegląd MR, SAST/sekrety/SCA w MR, bramki MR i tagu, DAST
i pentest, PSIRT, szkolenia i samoocena SAMM jako obowiązki. To są głównie skanery i bramki
techniczne przy MR i tagu. Brakuje:

- jawnych faz (wymagania → projekt → implementacja → weryfikacja → wydanie → utrzymanie/reakcja)
  z kryteriami wejścia i wyjścia (Definition of Done bezpieczeństwa) w workflow zadania i wersji,
- wymagań bezpieczeństwa (ASVS/wymagania klienta/Zał. I) jako bytu śledzonego do testów,
- mapy praktyk na ramy: NIST SSDF (PO, PS, PW, RV), OWASP SAMM (poziomy dojrzałości per praktyka,
  roczna samoocena z wynikiem w systemie zamiast tylko obowiązku), IEC 62443-4-1 (SM, SR, SD, SI,
  SVV, DM, SUM, SG), która jest istotna dla klientów z energetyki i infrastruktury (DCIM, MK-SPEC
  „Klient Energetyka”),
- polityki bezpiecznej konfiguracji domyślnej i przeglądu hardeningu przed wydaniem,
- SLSA/provenance jako bramki (MK-e07 ma `provenance.intoto.jsonl`, plan o tym milczy),
- metryk dojrzałości (poza czasami naprawy).

#### (e) Roadmapa produktu vs roadmapa projektu wdrożeniowego

Plan ma **jeden** model roadmapy dla obu przypadków (WF §13), z różną dokładnością terminu (K5)
i pokazuje oba przykłady w mockupach (C01 wdrożenie z datami, C02 NextApp Teraz/Następnie/Później).
To dobrze, ale brakuje różnic, które mają znaczenie:

| Aspekt | Roadmapa produktu | Roadmapa wdrożenia klienta | Stan |
|---|---|---|---|
| jednostka | inicjatywa/temat → epik → wersja | etap → kamień milowy → odbiór | jeden model „pozycja” |
| plan bazowy | rzadko (kwartały) | zawsze, z aneksami | dostępne obu |
| zobowiązania wobec klientów | „funkcja X obiecana klientom A, B na Q1” | „wymaga NA 2.6 z funkcją X” | brak bytu „zobowiązanie wobec klienta” i powiązania pozycji wdrożenia z pozycją produktu poza ogólną zależnością między węzłami |
| linie wsparcia, EOL | element roadmapy produktu | data migracji klienta | EOL tylko w SEC (linie), nie na roadmapie |
| źródło pozycji | prośby klientów, strategia | umowa, OPZ | plan z dokumentów tylko dla wdrożeń |
| kary | brak | tak (przesunięcia z przyczynami) | jest |

Propozycja: zostawić jeden silnik, ale dodać typ roadmapy (produktowa / wdrożeniowa), byt
„zobowiązanie” (klient × pozycja produktu × termin obiecany) i widok „co obiecaliśmy którym
klientom” na roadmapie produktu.

#### (f) GitHub vs GitLab

Plan traktuje obu dostawców symetrycznie, choć API się różnią:

| Obszar | GitHub | GitLab | Konsekwencja dla planu |
|---|---|---|---|
| zmiana kodu | Pull Request | Merge Request | wspólny model „żądanie scalenia” z polem dostawcy |
| status zwrotny | Checks API (check runs, tylko GitHub App, adnotacje do linii) oraz starsze commit statuses | commit status API; external status checks dla MR (wyższe plany) | dla GitHub używać check runs, dla GitLab commit status; „blokada scalenia” wymaga konfiguracji required checks / ochrony gałęzi po stronie dostawcy, czego plan nie opisuje |
| CI | Actions: workflow runs, check suites, `workflow_dispatch` | pipelines, jobs, triggery, `environment:` | zdarzenia „pipeline” trzeba mapować osobno |
| webhooki | jeden adres na GitHub App, zdarzenia ze wszystkich instalacji, API ponownego doręczenia | per projekt, per grupa (wyższe plany), system hooks (admin) | routing po repozytorium, nie po adresie per projekt (§2.F pkt 2) |
| zatwierdzenia review | reviews API, required reviewers, CODEOWNERS | approvals, approval rules (wyższe plany), CODEOWNERS | reguła „review innej osoby” trzeba liczyć z różnych API |
| SBOM | eksport SBOM z dependency graph przez REST (SPDX) | dependency list i eksport CycloneDX (wyższe plany), raporty CycloneDX z dependency scanning w artefaktach pipeline | możliwe źródło SBOM „z dostawcy” obok własnego generowania; plan wybiera tylko własne skanery |
| alerty | Dependabot alerts, code scanning (SARIF upload), secret scanning | vulnerability report, security dashboard (wyższe plany) | decyzja: importować jako znaleziska czy ignorować |
| advisory | repository security advisories, prywatne zgłaszanie podatności, GitHub jako CNA (identyfikatory CVE) | brak odpowiednika CNA; confidential issues | kanał CVD dla projektów publicznych na GitHubie |
| tożsamość | OAuth przez GitHub App (brak OIDC dla użytkowników), SAML/EMU tylko Enterprise | OIDC, LDAP/Entra na self-managed | opisane w WF §7.2 poprawnie |
| issues | Issues, Projects | Issues, epiki (wyższe plany) | brak decyzji o synchronizacji |

Wiele funkcji GitLaba zależy od planu licencyjnego; trzeba to sprawdzić na `gitlab.solutio.pl`
przed decyzją, które dane brać od dostawcy.

#### (g) Wiele produktów i wiele wspieranych wersji jednocześnie

**Wiele wersji:** SEC ma linie wspierane i codzienne sprawdzanie SBOM wszystkich wspieranych
wydań (M6), a znalezisko ma listę wydań (M5). Luka: zadanie ma jedno `fix_version_id`, więc
backport do 2.3.x, 2.4.x i 2.5.x nie ma modelu (osobne zadania? podzadania per linia?), a paczka
dowodowa i changelog są per wydanie bez pojęcia „wydanie łatkowe linii”. Brak macierzy „podatność ×
linia × stan poprawki”, która jest podstawowym widokiem PSIRT (MK-e05 pokazuje listę wersji
dotkniętych, ale nie stan per linia).

**Wiele produktów:** każdy produkt to osobny korzeń drzewa. Brakuje: produktów współdzielących
komponenty (biblioteka wspólna, wspólny obraz bazowy - jedno znalezisko dotyka kilku produktów),
klienta z wieloma produktami (§2.A pkt 1), portfela wydań (kalendarz wydań wszystkich produktów)
i wspólnego PSIRT organizacji (sprawa PSIRT dotycząca dwóch produktów, jeden punkt kontaktowy CVD).
Sprawa PSIRT jest w bazie projektu (SEC §15), więc z definicji dotyczy jednego produktu.

## 3. Otwarte pytania z dokumentów i propozycje odpowiedzi

### 3.1 WF §18

| Nr | Pytanie | Propozycja |
|---|---|---|
| 1 | Szacowanie: punkty czy godziny? | Ustawienie projektu, oba dozwolone; domyślnie godziny dla utrzymania i wdrożeń (porównanie z ewidencją i SLA), punkty dla Scrum produktu. Pole ma jednostkę, raporty nie mieszają jednostek. |
| 2 | Dostęp klienta: portal czy raporty? | Ograniczony dostęp klienta w jego podprojekcie (funkcja „Klient”): zgłaszanie i komentowanie własnych zgłoszeń, akceptacja obejścia/odbioru, raport SLA, advisory i changelog dla jego wersji. Bez tablicy, sprintów i zadań produktu. To spełnia CRA (kanał informowania) i umowę SLA bez osobnej aplikacji. |
| 3 | Retencja filmów (limit rozstrzygnięty) | Przez usługę `privacy/` i politykę kategorii „załączniki zgłoszeń”; domyślnie brak kasowania, archiwum dla zamkniętych po roku jako opcja. |
| 5 | Workflow wspólny dla organizacji czy per projekt? | Biblioteka procesów referencyjnych organizacji (Rozwój funkcji, Obsługa błędu, Obsługa podatności, Obsługa zgłoszenia serwisowego, Wydanie) utrzymywana przez właściciela procesów; projekt wybiera wersję i może nadpisać kopią (Własne), z wyjątkiem procesów obowiązkowych (PSIRT/CRA), które są zablokowane do edycji poza organizacją. |
| 6 | Domyślne godziny pracy | 8:00-16:00 dla kalendarza zespołu zostaje; godziny wsparcia klienta wynikają z umowy (zmiana Z1), nie z kalendarza projektu. |

Rozstrzygnięte w WF (3, 4, 6-14) bez uwag poza pyt. 7 („SLA per klient: nie”), które
**rekomenduję otworzyć ponownie i odwrócić** (zmiana Z1).

### 3.2 SEC §17

| Nr | Pytanie | Propozycja |
|---|---|---|
| 1 | Wymuszać model lokalny dla `security.confidential`? | Tak, twardo w `AiGateway`, i to wymaga zamknięcia CC C3.4/C3.5 (węzeł LLM flow i streaming addonów przez bramę) przed F2. Dodatkowo walidacja publikacji procesu: krok agenta w procesie, który może dotknąć zadania poufnego, musi mieć model lokalny. |
| 3 | Jenkins vs GitLab | Najpierw tryb C (CI wysyła wyniki) dla GitLab CI i GitHub Actions, bo nie wymaga sterownika; sterownik Jenkins dopiero po potwierdzeniu, że Jenkins faktycznie buduje wydania NextApp (dziś `jenkinsfile` to szablon). |
| 4 | Trust Center czy eksport? | Dwa poziomy: (1) publiczne advisory CSAF z `provider-metadata.json` i `security.txt` (wymóg ujawnienia naprawionych podatności, Zał. I cz. II pkt 4), (2) dostęp klienta (pytanie WF 2) do SBOM/VEX jego wersji. Pełny Trust Center później. |
| 5 | Slim czy full? | Moduł dostępny w obu; w slim działa tryb C (wyniki z CI) i PSIRT/obowiązki bez lokalnych kontenerów skanerów. Kontenery jako opcjonalna instalacja. |
| 6 | Retencja 10 lat a usuwanie projektu | Blokada usunięcia (zgodnie z SEC §12) plus wydzielenie paczek dowodowych do skarbca dowodów organizacji (poza bazą projektu) z legal hold. Wtedy można archiwizować projekt bez ryzyka utraty dowodów. |

### 3.3 BPMN §9, B3 §11, B4 §10

| Źródło | Pytanie | Stan / propozycja |
|---|---|---|
| BPMN §9 pkt 1 | Dwie warstwy | Rozstrzygnięte wdrożeniem (B3 §11 uwaga końcowa). Zaktualizować WF §0 pkt 3 i §3.2. |
| BPMN §9 pkt 2 | Domyślna weryfikacja agentów | Rozstrzygnięte (B3 decyzja 3): warunek przy schemacie, inaczej człowiek. |
| BPMN §9 pkt 3 | Warstwa procesów dla addonów | Dla Projektów niepotrzebne (moduł natywny). Odłożyć; nie blokuje. |
| BPMN §9 pkt 4 | Zmienne `Static_*` z NextApp | Rozstrzygnięte (B3 decyzja 5): 1:1. |
| B4 §10 pkt 1-6 | Monitor, ponowienia, migracja | Rozstrzygnięte zgodnie z rekomendacjami i wdrożone w B4.1, B4.5, B4.6; pkt 2 (`JobUncertain`) odroczony. Dla Projektów dodać: dostęp do instancji zadania wynika z macierzy projektu (zmiana Z4). Pkt 4 (tylko toast): dla SLA klienta i CRA niewystarczające, potrzebny trwały kanał i e-mail (zmiana Z6). |

### 3.4 ORG §8 i CC „Decyzje otwarte”

| Źródło | Pytanie | Propozycja |
|---|---|---|
| ORG §8 pkt 1 | Okres przechowywania historii struktury | Do decyzji prawnej; technicznie proponuję: historia uprawnień tyle, ile najdłuższa retencja dowodów, które się do niej odwołują (dowody CRA 10 lat), z pseudonimizacją po 5 latach od zakończenia przypisania. |
| ORG §5.1 | WASM czy konektor natywny dla eDokumentów | Addon WASM wystarczy: `http.request` jest fail-closed z regułami sieci zatwierdzanymi przez admina (MD „Addons”), a SOAP to zwykły HTTP POST. |
| CC 1 | Redakcja promptów z hashem | Tak dla danych poufnych PSIRT: hash oryginału + zaszyfrowany payload dostępny tylko dla `security.confidential`/DPO. |
| CC 2 | Sync AI audit | `authority_write` dla organizacji z modułem bezpieczeństwa (dane PSIRT nie powinny się rozchodzić po meshu). |
| CC 3 | DSAR addonów | Tylko addony deklarujące dane osobowe (spójne z rejestrem kategorii ORG §6.4). |
| CC 4 | `policy_claims` | Bez wpływu na Projekty; zostawić. |

### 3.5 Pytania, których dokumenty nie zadają, a powinny

1. Czy klient (organizacja zewnętrzna) jest bytem platformy, czy węzłem drzewa projektów?
2. Jaka jest jednostka SLA: zgłoszenie klienta czy zadanie zespołu?
3. Czy zadania mają być synchronizowane z GitHub/GitLab Issues (dwukierunkowo, jednokierunkowo, wcale)?
4. Kto jest właścicielem procesów BPMN w organizacji (zatwierdza zmiany procedur PSIRT/SLA)?
5. Które produkty podlegają CRA i w jakiej kategorii (DCIM może być domyślny, ale to wymaga oceny)?
6. Czy organizacja ma główną siedzibę w UE i który CSIRT jest koordynatorem (MK-e05 zakłada CSIRT NASK / CERT Polska)?
7. Gdzie są dokumenty `CyberSecurity/` (§0.1 pkt 2)?

## 4. Proponowane zmiany i uzupełnienia założeń

Priorytet: **K** = krytyczne dla celu właściciela, **W** = ważne, **P** = porządkowe.

### Z1 (K). Odwrócić D5: SLA per klient i umowa

Uzasadnienie: cel właściciela, sprzeczność z WF §15.2 i MK-a07 (§2.D pkt 1), tabela w §2.Q a.

Model:
- **Klient** - byt organizacji (w core, z opcjonalnym powiązaniem do rekordu firmy w addonie CRM,
  bez zależności core od addonu): nazwa, kraj, strefa, kontakty (zwykłe, bezpieczeństwa,
  eskalacyjne).
- **Umowa** - klient, produkty, okres obowiązywania, aneksy (wersje umowy z datami), plan SLA,
  kalendarz wsparcia, okres wsparcia produktu wobec klienta, zobowiązania (np. termin poprawek
  bezpieczeństwa), zasady kar/kredytów.
- **Plan SLA** - macierz priorytetu (wpływ × pilność → P1-P4, mapowana z wagi), per priorytet:
  cele reakcji, obejścia i rozwiązania, godziny wsparcia (24/7 albo kalendarz klienta), progi
  przypomnień i eskalacji (wewnętrzne i po stronie klienta), powody pauzy dozwolone umową z kategorią
  strony (klient / dostawca / zewnętrzna), cel umowny (np. 95% w terminie w miesiącu).
- **Zgłoszenie serwisowe** (typ zadania w podprojekcie utrzymania) niesie umowę (z podprojektu albo
  wybraną), a **błąd produktu** w węźle produktu jest z nim powiązany relacją „rozwiązywane przez”.
  SLA biegnie na zgłoszeniu; wydanie poprawki i jej wdrożenie u klienta zamykają cele.
- **Raport SLA** per klient i okres: lista zgłoszeń, cele, dotrzymane/naruszone, pauzy z powodami,
  wykluczenia, wynik vs cel umowny, naliczony kredyt; zatwierdzany przez PM i kopiowany jak changelog.
- Katalog polityk z WF §4.2 zostaje jako **szablony** planów SLA i jako SLA wewnętrzne (OLA)
  dla zespołu produktu.
- Nazewnictwo: w Projektach „Umowy i SLA”, a polityki przepływów z SLA-AI przemianować w UI na
  „Limity i progi przepływów” (albo „SLO przepływów”), żeby nie było dwóch „Polityk SLA”.

### Z2 (K). Jeden zegar terminów dla platformy

Uzasadnienie: trzy mechanizmy terminów (§2.C pkt 4), brak pauzy w BPMN (§2.C pkt 2).

Usługa „zegar” (pauzowalny, kalendarzowy): start, pauza z powodem, wznowienie, cele (wiele na
zegar), przeliczenie przy zmianie priorytetu/umowy, historia. Kalendarz rozwiązywany po
identyfikatorze w chwili liczenia (projekt → umowa → organizacja), nie przypięty do wersji procesu.
Z niej korzystają: SLA zgłoszeń, SLA znalezisk, zegar CRA, obowiązki. BPMN używa zegara przez
zdarzenie czasowe z terminem liczonym przez usługę i przezbrajane wiadomością/sygnałem
„termin zmieniony” po pauzie lub przeliczeniu. `task_sla_clock` i `sec_psirt_clock` znikają jako
osobne mechanizmy; `sec_obligations` zostaje jako rejestr obowiązków korzystający z zegara.

### Z3 (K). Dwie (trzy) referencyjne procedury BPMN z terminami

Uzasadnienie: wymóg właściciela, §2.Q b.

1. **Obsługa zgłoszenia/błędu klienta**: rejestracja (klient, monitoring, automat) → kwalifikacja
   (priorytet, umowa; start zegara) → reakcja (timer celu reakcji, brzegowa eskalacja
   nieprzerywająca) → diagnoza → [obejście?] → dostarczenie obejścia (cel obejścia, akceptacja
   klienta przez wiadomość z timerem „brak odpowiedzi = akceptacja po N dniach”) → call activity
   „Poprawka w produkcie” (błąd w węźle produktu, wersja poprawki) → wydanie (wiadomość „wydanie
   opublikowane”) → wdrożenie u klienta → odbiór klienta → zamknięcie. Pauzy: „czeka na klienta”
   jako wiadomość/zadanie użytkownika z pauzą zegara.
2. **Obsługa podatności (PSIRT/CRA)**: przyjęcie (e-mail, skaner, badacz, klient) → potwierdzenie
   przyjęcia (timer 2 dni robocze) → triage (CVSS, wersje dotknięte, VEX) → [aktywnie
   wykorzystywana?] → równoległy podproces art. 14 z timerami 24 h / 72 h i zadaniami „wyślij do
   SRP” (wysyłka ręczna, potwierdzenie numeru) → poprawka per linia wspierana (wielokrotne
   wykonanie po liniach) → wydanie bezpieczeństwa → advisory (publikacja, embargo) → powiadomienie
   klientów z wersją dotkniętą → raport końcowy (timer 14 dni od poprawki lub środka zaradczego) →
   zgłoszenie upstream (jeśli komponent zewnętrzny) → zamknięcie. Terminy naprawy z SLA znalezisk
   i z umów klientów (najkrótszy wiąże).
3. **Poważny incydent (CRA art. 14 ust. 3-4)**: 24 h / 72 h / 1 miesiąc - może dzielić podproces
   zgłoszeniowy z procedurą 2.

Procesy są organizacyjne, zablokowane do edycji poza właścicielem procesów, a projekt wiąże je
z typem zadania. BPMN-EX zostaje jako przykład procesu rozwoju funkcji.

### Z4 (K). Ujednolicić WF z warstwą procesów

Uzasadnienie: §2.C pkt 1, 5, 6.

- Skreślić z WF rozwiązanie przejściowe (WF §0 pkt 3, §3.2 „Wykonanie nadal należy do Projektów”)
  oraz `workflow_defs`, `workflow_versions`, `task_sla_clock` z WF §10; zadanie ma
  `process_instance_id`, a status/kolumna to projekcja z instancji.
- Zdefiniować wiązanie instancja ↔ zadanie ↔ projekt (B3 §10 pkt 10): dostęp do instancji i jej
  zadań użytkownika liczony z macierzy projektu i poufności, nie tylko z ról B4.
- Zdefiniować regułę kolumny przy wielu aktywnych zadaniach użytkownika (bramka AND) i semantykę
  przeciągnięcia (zamknięcie zadania użytkownika z wyborem przepływu).
- Dziedziczenie workflow w podprojekcie = wskazanie definicji i wersji procesu, nie kopia JSON.
- Pomiar skali: 10 000 instancji, 2 000 timerów, 20 otwartych monitorów, zanim P2 ruszy.

### Z5 (K). PSIRT/art. 14 przed resztą modułu bezpieczeństwa

Uzasadnienie: art. 14 obowiązuje od 11.09.2026 (§0.1 pkt 5); SEC planuje PSIRT w F2, po F0-F1.

Minimalny pakiet teraz: rejestr spraw PSIRT poufny na warstwie danych, procedura Z3.2 na istniejącym
silniku BPMN, zegar 24 h/72 h/14 dni, szkice pól SRP, lista klientów do powiadomienia, punkt
kontaktowy i polityka CVD, obowiązek ćwiczenia procedury. Bez skanerów, bez SBOM. Do tego
rejestr poważnych incydentów (art. 14 ust. 3-4), którego plan nie ma.

### Z6 (W). Powiadomienia i eskalacje dla SLA i CRA

Uzasadnienie: B4 §3.5 daje tylko toast; SLA klienta i terminy CRA wymagają trwałego kanału.

Trwała skrzynka powiadomień platformy (dziś istnieje tylko w Projektach), e-mail jako kanał dla
eskalacji SLA i terminów CRA, eskalacja po stronie klienta z kontaktów umowy, wpis w historii
zadania „do kogo i dlaczego poszło” (ORG §2.1a już to przewiduje).

### Z7 (W). Uzupełnić model CRA

Uzasadnienie: tabela w §2.Q c.

- **Macierz wymagań zasadniczych (Zał. I cz. I)** per produkt: wymaganie → kontrola/środek →
  dowód (test, przegląd, konfiguracja) → stan per wersja; zasila dokumentację techniczną i ocenę ryzyka.
- **Dokumentacja techniczna** jako zestaw sekcji Zał. VII generowany z danych (opis produktu,
  architektura, proces obsługi podatności, ocena ryzyka, zastosowane normy, raporty testów, SBOM,
  deklaracja), wersjonowany per wydanie.
- **Ocena zgodności**: kategoria produktu z uzasadnieniem, wybrana procedura (moduł A / B+C / H),
  jednostka notyfikowana, normy zharmonizowane, deklaracja UE, CE; obowiązek ponownej oceny przy
  istotnej modyfikacji.
- **Okres wsparcia** z uzasadnieniem, datą podawaną klientowi, i regułą dostępności poprawek
  (10 lat od wydania albo do końca wsparcia).
- **CVD**: polityka, embargo, kanał publiczny advisory (CSAF provider), punkt kontaktowy.
- **Upstream**: zadanie „zgłoś do opiekuna komponentu” z obserwacją stanu poprawki upstream.
- **Wydania bezpieczeństwa** odrębne od funkcjonalnych, z backportami (Z9).

### Z8 (W). SSDLC jako fazy i bramki z mapą na ramy

Uzasadnienie: §2.Q d.

Model faz z bramkami w procesie wersji i w procesie zadania: wymagania bezpieczeństwa (kryteria
akceptacji z ASVS/Zał. I), projekt (model zagrożeń przy `security-impact ≥ low`, przegląd
architektury), implementacja (review, SAST, sekrety, SCA), weryfikacja (DAST, testy uprawnień,
pentest okresowy), wydanie (SBOM, podpis, provenance, brak znanych podatności wysokich bez wyjątku,
konfiguracja domyślna), utrzymanie (monitoring, PSIRT). Każda praktyka mapowana na NIST SSDF,
OWASP SAMM i IEC 62443-4-1; samoocena SAMM jako wynik w systemie (poziomy per praktyka, trend),
a raport zgodności z 62443-4-1 jako widok dla klientów z sektora energii.

### Z9 (W). Wiele wersji i wiele produktów

Uzasadnienie: §2.Q g.

- Zadanie ma listę „wersji naprawczych” (per linia), albo poprawka podatności ma podzadania
  „backport do linii X.Y” z własnym stanem; macierz podatność × linia × stan.
- Jeden byt „Wydanie” (scalić `versions`, `sec_releases`, `sec_support_lines`) z typem (funkcjonalne
  / łatkowe / bezpieczeństwa), linią i jedną maszyną stanów.
- Rejestr instalacji klienta (klient × produkt × wersja × środowisko, historia wdrożeń) zastępuje
  pole „wersja u klienta”.
- PSIRT na poziomie organizacji (sprawa może dotyczyć kilku produktów), z zadaniami w projektach
  produktów.
- Komponenty współdzielone: SBOM produktu może odwoływać się do SBOM komponentu wewnętrznego,
  znalezisko w komponencie propaguje się do produktów.

### Z10 (W). Integracja GitHub/GitLab: wspólny moduł i jawne różnice

Uzasadnienie: §2.F, §2.Q f.

Wspólny moduł forge (nie w `security/`), routing webhooków po repozytorium (jeden endpoint dla
GitHub App), statusy: check runs (GitHub) / commit status (GitLab), rekoncyliacja przez
odpytywanie po przerwie, decyzja o imporcie alertów dostawcy jako znalezisk (zalecam: tak, jako
źródło z deduplikacją po odcisku SCA), decyzja o Issues (zalecam: brak synchronizacji
dwukierunkowej w v1; opcjonalny import jednokierunkowy z repozytoriów publicznych, z linkiem
zwrotnym), sprawdzenie planu licencyjnego GitLaba przed oparciem się o dependency list/approvals.

### Z11 (W). Widoki ról

Uzasadnienie: cel właściciela (widoki testerów, programistów, PM); WF §11 ma ekrany obszarowe,
A01 jest jednym widokiem „Moja praca”.

- **Programista**: moje zadania, review na mnie, MR z czerwonymi checkami, błędy wracające z testów,
  zadania bezpieczeństwa (jeśli dostęp), środowisko MR.
- **Tester**: kolejka do testów i retestów (z rundą), środowiska rc z kontami, przebiegi w toku,
  zgłoszenia automatów do weryfikacji, pokrycie wymagań testami dla wersji.
- **PM**: zgłoszenia klientów wg SLA (zagrożone, naruszone, pauzy), stan wersji i bramek,
  roadmapa vs realizacja, zobowiązania wobec klientów, obciążenie.
- **PSO/Security**: sprawy PSIRT z zegarem, macierz podatność × linia, obowiązki, wyjątki.
- **Klient** (zewnętrzny): moje zgłoszenia, raport SLA, advisory i changelog mojej wersji.

### Z12 (W). Testy jako dowód

Plan testów wydania z kryteriami wyjścia, śledzenie wymaganie → przypadek → wynik dla każdej wersji
(rozszerzenie macierzy pokrycia z WF §15), UAT klienta jako krok procesu, raporty testów jako
sekcja dokumentacji technicznej CRA.

### Z13 (W). Egzekwowanie poufności dla agentów

Domknąć CC C3.4/C3.5 przed włączeniem agentów do procesów zadań poufnych; walidacja publikacji
procesu odrzuca krok agenta z modelem zewnętrznym w procesach oznaczonych jako poufne; wyłącznik
agenta per projekt (WF §9) także w procesach.

### Z14 (P). Porządki w dokumentach

- `capabilities` → `functions` wszędzie w SEC (§2.2, §3.1, §4, §10, §15); nazwy właścicieli
  obowiązków na funkcje.
- `project_members` jednoznacznie w `projects.db`.
- Macierz WF §2.2: pełna lista obszarów, uprawnienie „przydzielanie”, Obserwator `tasks: create`
  albo zmiana WF §4.3.
- Gitea: usunąć z SEC §5.2 albo oznaczyć jako później.
- Sterowniki środowisk: jedna lista; tabele środowisk jedne.
- WF §14.1: powód nieobecności nie jest przechowywany (zgodnie z ORG).
- WF §1a.8a: retencja z polityki `privacy/`, bez „domyślnie 5 lat”, albo ORG §6.4 z tą wartością.
- SEC §17 pyt. 1 i 6 zamknąć zgodnie z SEC §9 i §12.
- Odnaleźć i dołączyć do repo dokumenty `CyberSecurity/` albo zastąpić je treścią w `docs/`.
- MK-d12: typ Bezpieczeństwo z polityką znalezisk (dni wg CVSS), nie 24/48/72 h.

### Z15 (P). Uproszczenia

- Ograniczyć dziedziczenie w podprojektach do workflow/typów, umowy/SLA i modułów; resztę zawsze
  dziedziczyć (mniej konfiguracji, mniej przypadków w testach).
- Planowanie zasobów, utylizacja, ścieżka krytyczna i plan z dokumentów przesunąć za SLA/CRA
  (nie są potrzebne do celu właściciela, a są kosztowne).
- Edycja procesów tylko dla właściciela procesów; PM wybiera z biblioteki.

### Z16. Proponowana kolejność łączona

1. **Teraz (obowiązek prawny):** Z5 (PSIRT, art. 14, incydenty, CVD, punkt kontaktowy) na istniejącym
   BPMN, z ręczną wysyłką do SRP.
2. P0 (funkcje i macierz) + Z14 (porządki) + wspólny moduł forge (Z10) z trybem C.
3. Z2 (zegar) + Z1 (klient, umowa, plan SLA, zgłoszenie serwisowe) + Z3.1 (procedura błędu klienta)
   + Z6 (powiadomienia).
4. P1/P1b (zadania, historia, podprojekty) z Z4 (zadanie = instancja procesu).
5. P3 (git) + F1 (SBOM, wydania jako jeden byt Z9, codzienne sprawdzanie).
6. Z7/Z8 (macierz Zał. I, fazy SSDLC, dokumentacja techniczna, ocena zgodności) - przed 11.12.2027.
7. F3/F4 (bramki MR, DAST, kontener per przebieg), P4/P4b (sprinty, roadmapa ze zobowiązaniami,
   changelog), Z11/Z12 (widoki ról, testy jako dowód).
8. P4c (zasoby, plan z dokumentów), F5 (pentesty, ankiety), Trust Center.

## 5. Podsumowanie ryzyk

| Ryzyko | Skutek | Zmiana |
|---|---|---|
| SLA nie zna klienta ani umowy | system nie spełni głównego celu (pilnowanie SLA konkretnego klienta) | Z1 |
| BPMN tylko jako edytor statusów | brak procedur z terminami, mimo gotowego silnika | Z3, Z4 |
| Trzy mechanizmy terminów | rozbieżne terminy, trudne raporty | Z2 |
| Art. 14 CRA obowiązuje, PSIRT w F2 | ryzyko prawne teraz | Z5 |
| Brak macierzy Zał. I, oceny zgodności, incydentów | niepełna zgodność z CRA od 12.2027 | Z7 |
| Źródło `CyberSecurity/` niedostępne | plan bezpieczeństwa bez weryfikowalnej podstawy | Z14 |
| Poufność dla agentów bez punktu egzekwowania | wyciek danych PSIRT do zewnętrznego modelu | Z13 |
| Kolizja nazw „Polityki SLA” | myląca nawigacja, błędne uprawnienia (`sla.manage`) | Z1 (nazewnictwo) |
