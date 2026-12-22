# Projekty + CRM + Kontakty - jedna całość (analiza architekta, 2026-12-03)

Zakres: plany CRM (`tentaflow-core/addons/crm/PLAN.md`, `LIFECYCLE.md`, `plans/00-15`), mockupy
`mockups/crm-v1/`, addon `tentaflow-core/addons/contacts/`, `docs/ORG_STRUCTURE_PLAN.md`, nowe
założenia `docs/PROJEKTY_ZALOZENIA.md` i mockupy `mockups/projekty-cykl-20261203/` (`SPEC.md`,
`SPEC-fala2.md`). Repozytorium nie było zmieniane.

Wniosek w jednym akapicie: **firma (Kontakty) jest kotwicą wszystkiego, szansa (Sprzedaż) jest
rekordem handlowym, projekt (Projekty) jest przestrzenią pracy, a umowa jest zawiasem między
sprzedażą i realizacją**. Projekt handlowy to projekt z włączonymi modułami sprzedażowymi, które są
widokami danych Sprzedaży, a nie ich kopią. Projekt może jednocześnie mieć moduły handlowe
i wytwórcze. Aktywności, pliki, umowy, zegar, kalendarze pracy, powiadomienia, broker AI i rejestr
zasobów to usługi platformy, a nie osobne aplikacje.

---

## 0. Stan faktyczny: co jest w kodzie, a co tylko w planach

| Obszar | Stan | Dowód |
|---|---|---|
| Projekty | **kod** (natywna aplikacja w core, stara wersja założeń); nowe założenia tylko w mockupach | `tentaflow-core/src/project_studio/` (`app-manifest.toml`: `id = "projekty"`), `addon/native_apps.rs` (`package_id: "projekty"`), CLAUDE.md sekcja „Projekty” |
| Projekty: zadania, aktywność, powiadomienia | kod; zadania w `project.db` każdego projektu, projekcja do centralnego rejestru | `project_studio/tasks.rs`, `task_index.rs`, `activity.rs` (dziennik projektu), `notifications.rs` (centralne `projects.db`) |
| Projekty: klienci, umowy, plan SLA, zgłoszenia, instalacje | **tylko założenia i mockupy**; w kodzie brak tabel klientów i umów | `docs/PROJEKTY_ZALOZENIA.md` §7, `mockups/projekty-cykl-20261203/p14-klienci.html`, `p15-sla.html`, `shared/data.js` (`clients`, `contracts`) |
| Kontakty | **kod: addon WASM v0.1** (firmy, osoby, zatrudnienia, relacje osób, role sprzedażowe, tagi, listy; 12 narzędzi LLM; panel UI z zakładkami; lookup MF po NIP) | `addons/contacts/manifest.toml`, `migrations/001_init.sql`, `src/lib.rs` (`build_all_tab`, `build_companies_tab`, `build_relationship_map_tab`, `handle_*`), `DESCRIPTION.md` |
| Kontakty: wkłady innych aplikacji w kartę firmy/osoby | **brak** (DESCRIPTION.md mówi wprost, że to dane przyszłych addonów) | `addons/contacts/DESCRIPTION.md` sekcja „Integracje z przyszłymi addonami” |
| CRM (szanse, lejek, prognoza, karty akceptacji) | **tylko plan**; katalog `addons/crm/` nie ma kodu ani manifestu | `addons/crm/` zawiera `LIFECYCLE.md`, `PLAN.md`, `plans/` |
| Activity, Documents, Billing, Calendar, Email | **tylko plany** 11-14 i mockupy A1, D1, B1, B2, C10, L1 | `addons/crm/plans/11..14`, `mockups/crm-v1/` |
| Outlook (poczta przez Graph) | kod, addon WASM; ma uprawnienia kalendarza (`outlook.read_calendar`, `outlook.manage_events`), ale narzędzia tylko pocztowe | `addons/outlook/manifest.toml` |
| Notatki | kod, addon WASM | `addons/notes/`, CLAUDE.md |
| Katalog ról (00) | **kod, pełny stos** (tabela, seed 14 ról z IntrAppa, i18n, audyt, ekran) | `src/services/role_catalog/`, `src/dispatch/role_catalog.rs`, migracja v41 w `src/db/migrations.rs`, `www/js/modules/roles_catalog.js` |
| Struktura organizacyjna (01 zastąpiony) | **kod** według `ORG_STRUCTURE_PLAN.md`: jednostki, stanowiska, linie, przypisania, zastępstwa, nieobecności, łańcuch eskalacji, historia, import, przekazanie | `src/services/org_structure/` (`escalation.rs`, `history.rs`, `handover.rs`, `import/`), migracja 181 `org_deputies_absences`, `www/js/modules/org-structure/` |
| Uprawnienia (02) | silnik reguł z planu **nie istnieje**; istnieje RBAC (uprawnienia jako napisy) i ACL zasobów z zakresami widoczności | `src/services/rbac/`, tabela `sync_resource_acl` (`visibility_scope IN ('private','own','assigned','department','manager_subtree','explicit_share','all')`) w `src/db/migrations.rs`, sprawdzenie w `src/db/repository.rs` (`allow("owner")`, `allow("manager_subtree")`) |
| Kontrakty zasobów (03) | **brak** rejestru zasobów, slotów widoków i `MaterializedSummary`; jest szyna zdarzeń addonów i komponenty UI addonów ze slotem | `src/addon/event_bus.rs`, `event_publish.rs`, `src/addon/manifest.rs` (pole `slot` komponentu UI) |
| Broker AI (04) | **brak** rejestru z klasą ryzyka i oknem potwierdzenia z diffem; są narzędzia addonów w pamięci, `AiGateway` i audyt AI zgodności | CLAUDE.md „Addons” (rejestr narzędzi w pamięci), „Compliance Core” (`compliance_ai_events`, `AiGateway`) |
| „SLA” w kodzie | oznacza **polityki limitów przepływów** (TB-03), a nie umowę z klientem | `tentaflow-protocol/src/sla.rs`, `docs/SLA_POLITYKI_ADMIN.md` (uprawnienie `sla.manage`) |
| Menu TentaFlow | Projekty, ML Studio, Code Studio, Meeting Bot przeszły na platformę aplikacji (kafelki z `appsListRequest`); Struktura organizacyjna i Użytkownicy w „Zarządzaniu” | `www/js/app.js` (`ADMIN_NAV`, `APPS_NAV`), `www/js/modules/apps-home.js` (komentarz o migracji) |

Uwagi techniczne do planów CRM, które trzeba poprawić przy implementacji:
- Plany zakładają PostgreSQL (ENUM, JSONB, indeks trigramowy), a TentaFlow ma SQLite. `plans/00-impl.md` już to odnotował („Realia stack'u”), pozostałe plany nie.
- Plany mówią `tenant_id`, kod używa `org_id` (`role_catalog`, `sync_resource_acl`).
- Linki do mockupów w planach wskazują `~/.gstack/...`, a mockupy są w repo w `mockups/crm-v1/`.

---

## 1. Mapa aplikacji w menu

### 1.1 Zasada podziału

- **Osobna aplikacja w menu** = miejsce, gdzie ktoś spędza dzień pracy i które ma własny pierwszy
  ekran (handlowiec: „Na dziś”; PM: „Moja praca”; każdy: firmy i osoby).
- **Moduł projektu** = część przestrzeni pracy zespołu, włączana w ustawieniach projektu
  (`PROJEKTY_ZALOZENIA.md` §2). Moduł może być widokiem danych należących do innej aplikacji.
- **Byt lub usługa platformy (core)** = coś, czego potrzebuje więcej niż jedna aplikacja, i do czego
  odwołuje się kod core. Core nie może zależeć od addonu WASM (ta sama zasada, którą przyjął
  `ORG_STRUCTURE_PLAN.md` §0 pkt 3 przy wyborze `user_accounts` zamiast `contacts.persons`).
- **Addon WASM** = konektor do świata zewnętrznego albo funkcja opcjonalna (poczta, synchronizacja
  kalendarza, KSeF, eDokumenty, wyszukiwanie firm online, Teams).

### 1.2 Tabela

| Pozycja w menu | Co zawiera | Rodzaj | Stan |
|---|---|---|---|
| **Projekty** | portfel projektów, Moja praca, moduły (Dane, Chat, Dokumentacja, Zadania, Sprinty, Roadmapa, Czas pracy, Repozytoria, Wydania, Testy, Bezpieczeństwo, Zgodność CRA, ML Studio, Agenci, **nowa grupa Klient i sprzedaż**: Szanse, Oferty, Aktywności, Umowa i SLA, Finanse), Organizacja: Projekty, Umowy i SLA, SLA, PSIRT, Procedury, Integracje | aplikacja natywna (core, `project_studio`) | kod starej wersji; nowe założenia w mockupach |
| **Sprzedaż** | Na dziś (Daily Sales Inbox), Lejek, Szanse, Leady, Oferty, Akceptacje budżetu, Umowy i odnowienia (część handlowa), Prognoza, Pulpity ról, Wymaga uwagi (sygnały i reguły), Ustawienia lejka | aplikacja natywna (nowy pakiet w `native_apps.rs`, wzór `project_studio/app-manifest.toml`) | tylko plan (`plans/15-addon-crm.md`) i mockupy C1-C14 |
| **Kontakty** | firmy, osoby, zatrudnienia, relacje, grupy kapitałowe, mapy relacji, listy (segmenty), karta firmy i osoby z sekcjami innych aplikacji (Projekty, Umowy, Zgłoszenia SLA, Instalacje, Szanse, Faktury, Aktywności, Dokumenty) | **aplikacja natywna w core** (przeniesienie z addonu WASM, uzasadnienie w 1.3) | addon WASM v0.1 w kodzie; wkłady innych aplikacji tylko w planie |
| **Notatki** | notatki, nagrania, graf notatek; notatkę można przypiąć do firmy, szansy, projektu | addon WASM (bez zmian) | kod |
| **Kalendarz** | tydzień spotkań, brief przed spotkaniem, podsumowanie po spotkaniu, powiązanie spotkania z firmą, szansą, projektem | aplikacja natywna (widok); dane to Aktywności typu „spotkanie”; synchronizacja przez konektory WASM (Outlook, Google) | tylko plan 14 i mockup L1; Outlook ma uprawnienia kalendarza bez narzędzi |
| **Rozliczenia** | faktury sprzedaży, inbox kosztów, rozksięgowanie na projekty i szanse, harmonogram fakturowania z umów, marża | aplikacja natywna (dla księgowości); KSeF jako osobny konektor | tylko plan 13 i mockupy B1, B2, C10 |
| **Chat** | rozmowa ogólna z narzędziami wszystkich aplikacji przez broker | istniejąca aplikacja platformy | kod (bez brokera z 04) |
| **Skrzynka** | powiadomienia ze wszystkich aplikacji, filtr po aplikacji, ustawienia kanałów | core (ekran platformy) | plan: `SPEC-fala2.md` P27 (pliku mockupu jeszcze nie ma) |
| Zarządzanie → **Użytkownicy** | konta, grupy, role dostępu | core | kod |
| Zarządzanie → **Struktura organizacyjna** | drzewo, lista, historia, zastępstwa, nieobecności, **zakładka Katalog ról** | core | kod |
| Zarządzanie → **Uprawnienia** | role dostępu (RBAC), inspektor „kto widzi co i dlaczego”, nadania dla addonów WASM | core | RBAC i ACL w kodzie; inspektor i nadania tylko w planie |
| Zarządzanie → **Narzędzia AI** | rejestr narzędzi z ryzykiem, potwierdzeniem, limitem, audytem | core | tylko plan 04 i mockup P3 |

Znikają jako osobne aplikacje (z mockupu `p01-app-switcher.html`): **Activity**, **Documents**,
**Email**. Activity staje się usługą Aktywności i osią czasu wpinaną w karty. Documents staje się
usługą Plików i renderera PDF. Poczta zostaje w Outlooku, a TentaFlow trzyma powiązane wątki jako
aktywności.

### 1.3 Dlaczego Kontakty i Sprzedaż jako aplikacje natywne, a nie WASM

1. **Projekty (core) odwołują się do firmy i osoby.** Klient projektu, kontakty umowy, instalacja,
   adresaci advisory. Gdyby źródłem prawdy był addon WASM, który administrator może wyłączyć,
   core zależałby od addonu. `ORG_STRUCTURE_PLAN.md` §0 pkt 3 odrzucił to samo dla osób w strukturze.
2. **Obowiązek prawny.** Powiadomienie użytkowników o podatności (CRA art. 14 ust. 8,
   `PROJEKTY_ZALOZENIA.md` §7.3, §11) idzie na adres kontaktu bezpieczeństwa z umowy. Ta ścieżka nie
   może zależeć od opcjonalnego addonu.
3. **Agregacje ponad projektami.** Lejek, prognoza i „Na dziś” liczą po wszystkich szansach naraz.
   Projekty trzymają treść każdego projektu w osobnym `project.db` (pula LRU 16, CLAUDE.md
   „Projekty”), więc dane handlowe nie mogą żyć w bazach projektów. Muszą być w bazie centralnej,
   tak jak już dziś `task_index.rs` rzutuje zadania do centralnego rejestru.
4. **Wzorzec już istnieje.** Projekty, ML Studio, Code Studio, Meeting Bot i TentaNas to natywne
   pakiety platformy aplikacji (`native_apps.rs`), z kaflem i uprawnieniami.

Koszt: przepisanie addonu Kontakty (około 1 900 linii Rust i jedna migracja) do `services/contacts`
w core i migracja danych z SQLite addonu. Narzędzia LLM (`search_contacts`, `get_company`,
`extract_from_text`, `lookup_company_online` itd.) zostają pod tymi samymi nazwami w rejestrze
narzędzi. Jeśli właściciel woli zostawić WASM, trzeba najpierw zbudować rejestr zasobów (03) i
pogodzić się z tym, że projekt pokaże „firma niedostępna”, gdy addon jest wyłączony - nie polecam.

Kontrakt zasobów z planu 03 zostaje jako **wspólny interfejs**: rejestr zasobów, sloty widoków
i zdarzenia działają tak samo dla aplikacji natywnych (dostawca w Rust) i addonów WASM (dostawca
z manifestu). Dzięki temu Outlook, eDokumenty czy przyszły addon ankiet wpinają się w kartę firmy tym
samym mechanizmem co Projekty.

---

## 2. Byty wspólne i ich właściciele

### 2.1 Tabela właścicieli

| Byt | Właściciel (jedno źródło prawdy) | Identyfikator, którego używają inni | Czego inni NIE kopiują |
|---|---|---|---|
| **Firma** (klient, dostawca, partner, mocodawca, klient końcowy) | Kontakty | `company:<id>` | nazwy, NIP, adresu, strefy czasowej, grupy kapitałowej |
| **Osoba kontaktowa** (zewnętrzna) | Kontakty | `person:<id>` | imienia, e-maila, telefonu, zgody RODO |
| **Użytkownik / pracownik** | core: `user_accounts` + struktura org | `user:<id>` | Kontakty nie trzymają pracowników (`persons.kind = 'internal'` i `user_id` do usunięcia z `addons/contacts/migrations/001_init.sql`) |
| **Jednostka organizacyjna** | core: `org_units` | `org_unit:<id>` | szansa ma `org_unit_id` zamiast `section_id` z planu 15 |
| **Rola** (katalog) | core: `role_catalog` | `role:<slug>` | Projekty nie mają własnej listy funkcji; Kontakty nie mają wolnego `sales_roles.role_key` |
| **Funkcja w pracy** (osoba × rola w projekcie lub szansie) | Projekty (członkowie projektu) i Sprzedaż (zespół szansy) - każda dla swojego obiektu | para `(user, role)` przy obiekcie | |
| **Szansa (deal) i lead** | Sprzedaż | `deal:<id>` | Projekty pokazują szanse modułem Szanse, ale ich nie zapisują u siebie |
| **Oferta** (wersje, kalkulacja, PDF) | Sprzedaż | `offer:<id>@v<n>` | zaakceptowana wersja jest zamrożona i służy jako budżet bazowy projektu i źródło umowy |
| **Umowa** (handlowa i serwisowa) | **core: usługa Umów** (jeden rekord z częściami) | `contract:<id>` (numer `UM-2025-031`) | Projekty nie mają własnej tabeli umów; Sprzedaż nie ma `contract_number` na szansie |
| **Plan SLA** | core: usługa Umów (szablony planów i plan jako część umowy) | `sla_plan:<id>` | zegar czyta plan z umowy w chwili liczenia |
| **Instalacja** | Projekty (moduł Wydania) | `install:<id>` | firma końcowa i umowa jako odnośniki |
| **Zgłoszenie klienta** | Projekty (zadanie w projekcie klienta) | `ticket:EC-118` | umowa, firma i osoba zgłaszająca jako odnośniki |
| **Faktura, koszt, rozksięgowanie** | Rozliczenia | `invoice:<id>`, `cost:<id>` | obiektem rozliczenia jest `project:` albo `deal:` albo `contract:` |
| **Aktywność** (e-mail, spotkanie, telefon, notatka z rozmowy, zaplanowany krok) | **core: usługa Aktywności** | `activity:<id>` z listą powiązanych zasobów | Kalendarz, Sprzedaż, Kontakty i Projekty tylko ją pokazują |
| **Plik / dokument** | **core: usługa Plików** (treść adresowana skrótem + metadane + powiązania + renderer PDF) | `file:<id>` | element Danych projektu to powiązanie pliku z projektem i stan przetwarzania RAG |
| **Dokument projektu** (generowany i zatwierdzany) | Projekty (moduł Dokumentacja) | `doc:<id>` | |
| **Notatka** | Notatki (WASM) | `note:<id>` | przypięta do zasobów przez powiązanie |
| **Kalendarz pracy** (godziny, święta, strefa) | core (wspólny dla zegara, struktury org i umów) | `work_calendar:<id>` | umowa wybiera kalendarz wsparcia; Projekty nie mają kopii |
| **Spotkanie w kalendarzu** | core: Aktywności (typ `spotkanie`), synchronizowane konektorem | `activity:<id>` | |
| **Zegar terminów** | core (`PROJEKTY_ZALOZENIA.md` §6) | `clock:<id>` | |
| **Powiadomienie** | core: Skrzynka (P27) | | |

### 2.2 Jak Projekty się odwołują (kontrakt zasobu z planu 03)

- Projekt i jego obiekty przechowują **tylko identyfikatory** `(typ, id)`: `company:`, `person:`,
  `contract:`, `deal:`, `file:`, `activity:`. Nazwę do wyświetlenia daje `ResourceDescriptor`
  (typ, id, nazwa, kanoniczny adres, aplikacja-właściciel) z pamięci podręcznej hosta
  (`MaterializedSummary`), filtrowanej uprawnieniami czytającego (plan 03, „Materialized Summaries”).
- Wkłady w ekrany innych aplikacji idą przez sloty: Projekty dostarczają do karty firmy sekcje
  `company.detail.main` „Projekty”, „Zgłoszenia SLA”, „Instalacje”; Kontakty dostarczają do panelu
  kontekstu Projektów encję `client:` (karta firmy w skrócie). Widok to model danych renderowany
  przez `tf-*`, nie HTML (plan 03, zasada 2).
- Zmiany przychodzą zdarzeniami (`contacts.company_updated`, `sales.deal_won`,
  `contracts.amended`, `projects.ticket_breached`), a nie przez odpytywanie.
- Usunięcie jest blokowane, gdy istnieją odwołania z obowiązkiem retencji (firma z umową, której
  dowody CRA są trzymane 10 lat; `PROJEKTY_ZALOZENIA.md` §12). Zamiast usunięcia: archiwizacja
  i pseudonimizacja osób (usługa `privacy/`, `ORG_STRUCTURE_PLAN.md` §6.4).

### 2.3 „Klient” w Projektach to firma z Kontaktów

Rozstrzygnięcie: **tak, Klient = firma z Kontaktów, bez osobnego bytu „Klient”**. To zmienia
`PROJEKTY_ZALOZENIA.md` §7.1 („Klient jest bytem organizacji... Może być powiązany z firmą w addonie
Kontakty”) i założenie P1 w `docs/PROJEKTY_ANALIZA_20261203.md`.

| Atrybut klienta z §7.1 | Gdzie trafia | Powód |
|---|---|---|
| nazwa, kraj | firma (Kontakty) | już są w `companies` |
| strefa czasowa | nowe pole firmy `timezone` (domyślnie ze strefy organizacji) | potrzebne zegarowi i harmonogramom |
| kalendarz | **umowa** (kalendarz wsparcia) | dwie umowy tej samej firmy mogą mieć różne godziny (24/7 i 8x5) |
| kontakty: techniczny, bezpieczeństwa, eskalacyjny, zwykły | **umowa**: lista `(person:, rola umowna, kolejność)`; osoby z Kontaktów | rola jest własnością umowy, nie osoby; ta sama osoba bywa techniczna w jednej umowie i eskalacyjna w drugiej |
| „klient” jako status | wyliczany: firma ma aktywną umowę albo wygraną szansę | nie trzeba ręcznie utrzymywać flagi |

Mocodawca i klient końcowy (`LIFECYCLE.md` „Strony”, `plans/15` `client_company_id`,
`end_client_company_id`): umowa ma **zamawiającego** (strona umowy, płaci) i **użytkownika
końcowego** (gdzie jest instalacja). Instalacja wskazuje firmę końcową, faktura - zamawiającego.

Lista „Klienci i umowy” w Projektach przestaje być osobną listą klientów. Staje się listą **umów**
(z firmą jako odnośnikiem do Kontaktów) i nazywa się „Umowy i SLA”. Lista firm z aktywną umową to
filtr w Kontaktach.

### 2.4 Umowa handlowa i umowa serwisowa - gdzie żyją

Rozstrzygnięcie: **jeden byt Umowa, właściciel: usługa Umów w core**, z częściami:

| Część | Pola | Kto edytuje | Gdzie widać |
|---|---|---|---|
| Nagłówek i część handlowa | numer, typ, zamawiający, użytkownik końcowy, przedmiot, wartość i waluta, okres, odnowienie (automatyczne / z wypowiedzeniem, termin), warunki płatności, harmonogram fakturowania, szansa źródłowa, oferta bazowa | Sprzedaż (handlowiec, dział umów) | Sprzedaż → Umowy i odnowienia; Rozliczenia (harmonogram); karta firmy |
| Część serwisowa (opcjonalna) | produkty z liniami, plan SLA (macierz P1-P4), kalendarz wsparcia, okres wsparcia produktu, zobowiązania (np. poprawka krytyczna w 72 h), kredyty, dozwolone pauzy, eskalacje po obu stronach, kontakty umowy | Projekty (PM, Koordynator zgłoszeń) | Projekty → Umowy i SLA; moduł Umowa i SLA w projekcie; karta firmy |
| Część wdrożeniowa (opcjonalna) | kamienie odbioru i kryteria akceptacji, termin go-live | Projekty (PM) | harmonogram wdrożenia w Roadmapie |
| Aneksy | każda zmiana to nowa wersja z datą obowiązywania (jak w §7.1) | ten, kto edytuje część | historia umowy |

Typy umów: `ramowa`, `wdrożeniowa`, `serwisowa` (utrzymanie), `licencyjna`, `mieszana`. Umowa
wykonawcza może wskazywać ramową. Gdy firma podpisuje dwa dokumenty (wdrożenie + utrzymanie), to są
dwa rekordy Umowy z tą samą szansą źródłową. Gdy jeden dokument zawiera oba zakresy (jak w mockupie
UM-2025-031 z „Aneksem 2: wdrożenie DCIM”), to jest jedna umowa z częścią serwisową i wdrożeniową.

Dlaczego core, a nie Sprzedaż albo Projekty:
- organizacja bez Sprzedaży (dzisiejsza Solutio z mockupów) musi prowadzić umowy serwisowe i SLA;
- organizacja bez modułów wytwórczych (handel licencjami, sprzętem) musi prowadzić umowy handlowe;
- zegar SLA (core), harmonogram faktur (Rozliczenia), odnowienia (Sprzedaż) i advisory CRA
  (Projekty) czytają ten sam rekord.

Nazwy: w kodzie „SLA” to już **polityka limitów przepływu** (`tentaflow-protocol/src/sla.rs`,
`docs/SLA_POLITYKI_ADMIN.md`, uprawnienie `sla.manage`). Umowny plan nazywamy **„Plan SLA”**
i dajemy mu osobne uprawnienia (`contracts.read`, `contracts.commercial.write`,
`contracts.service.write`, `contracts.sla_plans.manage`). W interfejsie Flow Buildera proponuję
zmienić nazwę zakładki na „Polityki limitów”, żeby „SLA” znaczyło w produkcie jedno.

---

## 3. Projekt handlowy

### 3.1 Model: szansa jest rekordem, projekt jest przestrzenią

- **Szansa** żyje w Sprzedaży (baza centralna). Większość leadów i małych szans **nie ma
  projektu**: handlowiec prowadzi je w „Na dziś” i w Lejku.
- **Projekt handlowy** to projekt z włączoną grupą modułów „Klient i sprzedaż”. Zakłada się go,
  gdy szansa potrzebuje zespołu i przestrzeni: przetarg, presales z architektem, przygotowanie
  oferty z dokumentów, rozmowa z danymi klienta. Projekt ma 0..N szans, szansa ma 0..1 projekt.
- **Moduły sprzedażowe w projekcie są widokami danych Sprzedaży** filtrowanymi po `project_id`.
  Zapis idzie do Sprzedaży (przez jej akcje), więc lejek organizacji i moduł w projekcie zawsze
  pokazują to samo.
- Ten sam projekt może mieć moduły handlowe i wytwórcze naraz (`PROJEKTY_ZALOZENIA.md` §2.2: „Typ
  jest etykietą i szablonem”). Przykład: projekt „Energetyka - utrzymanie NextApp” ma Umowa i SLA,
  Zadania i Czas pracy, a od października także Szanse (odnowienie umowy, rozszerzenie o wdrożenie
  DCIM). Projekt produktu NextApp może mieć Szanse dla klientów pilotażowych.

Odrzucona alternatywa „szansa = projekt” (jak w IntrAppie, `LIFECYCLE.md`: „Cały lifecycle handlowy
żyje w jednym rekordzie projektu”): setki leadów byłyby setkami katalogów `projects/<id>/` z własną
bazą i wektorami, a lejek musiałby otwierać każdą bazę. Do tego handlowiec dostałby na start listę
projektów, przed czym przestrzega `PLAN.md` („pierwszy ekran to lista akcji na dziś”).

### 3.2 Moduły, które projekt może włączyć (nowa grupa „Klient i sprzedaż”)

| Moduł | Co daje w projekcie | Dane należą do | Wymaga |
|---|---|---|---|
| **Szanse** | lejek szans projektu (lista i tablica etapów), wartość ważona, panel szansy, zespół szansy, „Przekaż do realizacji” | Sprzedaż | aplikacja Sprzedaż; przy jej braku moduł jest przygaszony z podpowiedzią |
| **Oferty** | wersje ofert z kalkulacją (pozycje, koszty planowane, przychody planowane, marża), generowanie PDF, wysyłka, akceptacja budżetu | Sprzedaż | Szanse |
| **Aktywności** | oś: e-maile, spotkania, telefony, notatki z rozmów z osobami klienta; zaplanowane kroki | core: Aktywności | - |
| **Umowa i SLA** | (już w założeniach) umowa, plan SLA, zgłoszenia, raport SLA | core: Umowy; zgłoszenia Projekty | Zadania |
| **Finanse** | budżet bazowy (zamrożona oferta), koszty przypisane, faktury, harmonogram fakturowania, marża plan kontra wykonanie | Rozliczenia (+ oferta bazowa ze Sprzedaży) | aplikacja Rozliczenia |

Czego nie dodajemy jako modułów:
- **Prognoza** - to widok organizacji w Sprzedaży; w projekcie wystarczy wartość ważona w Szansach.
- **Dokumenty handlowe** - PDF ofert są w Ofertach, karta akceptacji w Akceptacji, umowy w Umowie,
  reszta (SIWZ, NDA, korespondencja) w Danych projektu z etykietą. Wszystko to pliki z usługi Plików.
- **Rozliczenia** jako moduł - w projekcie jest to moduł Finanse, a pełna aplikacja Rozliczenia
  służy księgowości.

Nowy typ projektu (szablon): **Projekt handlowy** = Dane, Chat, Zadania (procedura prosta), Szanse,
Oferty, Aktywności, Dokumentacja. Typy Wdrożenie u klienta i Utrzymanie u klienta dostają na start
także Aktywności, a Finanse tam, gdzie jest aplikacja Rozliczenia.

### 3.3 Cykl życia: lead → szansa → oferta → umowa → wdrożenie → utrzymanie → odnowienie

| Krok | Gdzie | Co się dzieje | Odpowiednik w `LIFECYCLE.md` / `plans/15` |
|---|---|---|---|
| Lead | Sprzedaż (Leady), firma i osoba w Kontaktach (`find_or_create_*`) | lead z maila, formularza, importu, rozmowy; AI wyciąga firmę i osobę (`contacts.extract_from_text` już w kodzie) | `stage = lead` |
| Szansa | Sprzedaż; opcjonalnie projekt handlowy | kwalifikacja, zespół szansy (role z katalogu), osoby klienta z rolami zewnętrznymi (decydent, influencer) | `qualifying`, `deal_responsible_persons`, `deal_client_contacts` |
| Oferta | Sprzedaż (moduł Oferty w projekcie) | wersje v1..vn z kalkulacją; plan kosztów i przychodów jest częścią wersji oferty | `trade_costs`, `project_incomes` (plan) przenoszą się do wersji oferty |
| Akceptacja budżetu | Sprzedaż; przebieg jako **procedura BPMN** „Akceptacja budżetu” z biblioteki | zatwierdzający z łańcucha struktury i progów roli (`org.escalation_chain`, `ORG_STRUCTURE_PLAN.md` S4); zatwierdzenie w aplikacji po zalogowaniu, e-mail tylko powiadamia | `commit`, `acceptance_card_*`, C9 |
| Wygrana i umowa | Sprzedaż → usługa Umów | z zaakceptowanej oferty powstaje szkic umowy (część handlowa); szansa dostaje stan „wygrana” | `sign_date`, `contract_number` przenoszą się do Umowy |
| Przekazanie do realizacji | jedna akcja „Przekaż do realizacji” z oknem diffu (broker) | (1) zamraża ofertę jako budżet bazowy, (2) tworzy projekt z szablonu (Wdrożenie / Utrzymanie) albo wiąże z istniejącym, (3) zespół szansy → członkowie z funkcjami, (4) klient = firma, umowa = umowa, (5) pliki szansy → powiązania z projektem, (6) zdarzenie `sales.deal_won` → Rozliczenia proponują harmonogram faktur | zastępuje „PROMOCJA DO REALIZACJI” i klon `trade_realization_costs` |
| Wdrożenie | Projekty (typ Wdrożenie u klienta) | harmonogram z kamieniami odbioru z części wdrożeniowej umowy, czas pracy, koszty w Finansach | `realization_status`, `realization_date` znikają ze szansy; stan realizacji widać w szansie jako wkład z Projektów |
| Utrzymanie (SLA) | Projekty (typ Utrzymanie) albo ten sam projekt z przełączonymi modułami | część serwisowa umowy, zgłoszenia pod SLA, instalacje, raport SLA | brak w IntrAppie |
| Odnowienie | Sprzedaż | sygnał 90 dni przed końcem umowy (albo końcem linii wsparcia z Wydań) tworzy szansę typu „Odnowienie” powiązaną z umową i projektem utrzymania; wygrana = aneks (nowa wersja tej samej umowy) | brak |

Etapy szansy po zmianie: `lead | kwalifikacja | oferta | commit | wygrana | przegrana`. Etap
`realization` z `plans/15` znika: realizacja to projekt, a jej stan szansa pokazuje jako wkład.
To rozstrzyga otwartą decyzję 2 z `PLAN.md` („Czy faza Realizacja w `crm`... czy dedykowany
`delivery` addon”): dedykowanym miejscem realizacji są Projekty.

Bez dublowania danych:
- wartość, marża, etap - tylko w Sprzedaży;
- budżet bazowy - zamrożona wersja oferty (nie kopia do tabel realizacyjnych);
- koszty i przychody rzeczywiste - tylko w Rozliczeniach, z obiektem `project:` albo `deal:`;
- strony, okres, plan SLA - tylko w Umowie;
- osoby - tylko w Kontaktach (umowa, szansa, zgłoszenie trzymają `person:`).

---

## 4. Konflikty i podwójne miejsca - rozstrzygnięcia

| # | Konflikt | Gdzie | Rozstrzygnięcie |
|---|---|---|---|
| 1 | **Struktura organizacyjna**: plan 01 (działy + sekcje, osoba = `contacts.persons`) kontra `ORG_STRUCTURE_PLAN.md` (`org_units`, osoba = `user_accounts`) | `plans/01`, `ORG_STRUCTURE_PLAN.md` §0, `addons/contacts/migrations/001_init.sql` (`persons.kind`, `user_id`) | Wiąże `ORG_STRUCTURE_PLAN.md` (już w kodzie). Konsekwencje: szansa ma `org_unit_id`; Kontakty tracą osoby wewnętrzne; zatwierdzający kartę wynika z łańcucha eskalacji i progów roli (faza S4); mockupy O1/O2 z `crm-v1` są historyczne |
| 2 | **Role i funkcje**: katalog ról (kim ktoś jest), funkcje Projektów (PM, Developer, Tester...), role projektu w kodzie (owner/manager/editor/tester/viewer), role w zespole szansy, wolne `sales_roles.role_key` w Kontaktach, role dostępu RBAC | `role_catalog`, `PROJEKTY_ZALOZENIA.md` §16, CLAUDE.md „Permissions” Projektów, `plans/15` `deal_responsible_persons`, `contacts/migrations/001_init.sql` | **Jeden katalog ról** w trzech użyciach: stanowisko (struktura), funkcja w projekcie lub szansie, rola osoby zewnętrznej (`kind = external`). Funkcje Projektów stają się rolami systemowymi katalogu (stały `slug`, nieusuwalne, bo od nich zależy rozdział obowiązków). Słownik: „rola dostępu” = RBAC, „rola” = katalog, „funkcja” = rola w danej pracy. Stanowisko podpowiada funkcję (ORG §4) |
| 3 | **Uprawnienia**: silnik reguł z planu 02 (`permission_rules`, `effective_access`, grupy dynamiczne) kontra istniejący RBAC + `sync_resource_acl` + macierz Projektów | `plans/02`, `src/db/migrations.rs` (`sync_resource_acl`), `src/db/repository.rs` | **Nie budujemy silnika 02.** Warunki z 02 mają już odpowiedniki w ACL: `owner_is_self` = `owner`, `assigned_to_self` = `assigned`, `section_of_self` = `department`, `subordinate` = `manager_subtree`. Sprzedaż i Kontakty zapisują ACL każdej szansy i firmy. RBAC daje uprawnienia aplikacji (`sales.read`, `sales.forecast.view_all`, `contacts.merge`). Macierz Projektów działa w projekcie. Członkostwo w projekcie z modułem Szanse daje odczyt jego szans; marża i kalkulacja są widoczne tylko funkcjom z dostępem do finansów (jedyna reguła na poziomie pól). Z planu 02 bierzemy inspektor „dlaczego widzę / nie widzę” na podstawie istniejących powodów `allow(...)`, oraz nadania dla addonów WASM |
| 4 | **Katalog ról** w trzech miejscach menu (CRM: „Struktura → Katalog ról”, mockup O2 jako osobny ekran, kod: `roles_catalog.js` z zakładkami wyłączonymi) | `plans/00`, `ORG_STRUCTURE_PLAN.md` §3.4, `www/js/app.js` | Jedno miejsce: Zarządzanie → Struktura organizacyjna, zakładka Katalog ról. Ekrany Projektów (członkowie) i Sprzedaży (zespół szansy) mają tylko wybór roli z katalogu |
| 5 | **Dokumenty**: aplikacja Documents (D1) kontra Dane i Dokumentacja Projektów kontra Notatki | `plans/12`, `PROJEKTY_ZALOZENIA.md` §4, §2.1, `project_studio` (`files/<sha256>`) | Usługa **Pliki** w core: treść adresowana SHA-256, metadane, powiązania z wieloma zasobami (`file_links` z planu 12), dziennik dostępu do poufnych, renderer PDF z szablonów (Typst). Element Danych projektu = powiązanie pliku z projektem + stan RAG. Fizyczny układ `projects/<id>/files` może zostać jako backend, ale logicznie plik ma jeden identyfikator. Brak osobnej aplikacji Dokumenty; przegląd plików firmy to sekcja karty firmy, a wyszukiwanie w plikach to paleta |
| 6 | **Kalendarz**: dwa znaczenia - kalendarz pracy (godziny, święta) w Projektach i strukturze, kalendarz spotkań w CRM | `PROJEKTY_ZALOZENIA.md` §6, §7.1, `plans/14`, `ORG_STRUCTURE_PLAN.md` §1 | „Kalendarz pracy” (core, jeden słownik dla zegara, struktury i umów) i „Kalendarz” (aplikacja spotkań). W ustawieniach projektu sekcja „Kalendarz” → „Kalendarz pracy”. Spotkanie jest Aktywnością; konektory Outlook i Google synchronizują |
| 7 | **Czat AI**: C11 (czat w pasku bocznym każdego addonu), moduł Chat projektu (RAG z przypisami), aplikacja Chat, czat w Notatkach | `plans/04`, `mockups/crm-v1/c11-ai-chat.html`, `PROJEKTY_ZALOZENIA.md` §2.1, §18 | Jeden broker, trzy powierzchnie: aplikacja **Chat** (ogólna), moduł **Chat projektu** (rozmowa z danymi, przypisy), zakładka **Asystent** w panelu kontekstu każdej aplikacji (narzędzia w kontekście otwartego obiektu, zamiast osobnego paska C11). Historia rozmów w jednym magazynie platformy, prywatna dla użytkownika (jak dziś czaty Projektów) |
| 8 | **Broker narzędzi AI**: plan 04 (`ai_tools`, `ai_tool_invocations`, potwierdzenie z diffem) kontra istniejące narzędzia addonów, `AiGateway`, `compliance_ai_events`, agenci Projektów i zasada „poufne tylko model lokalny” | `plans/04`, CLAUDE.md „Compliance Core”, „Addons”, `PROJEKTY_ZALOZENIA.md` §15 | Broker w core jako warstwa nad `AiGateway`: rejestr z `[[tool]]` addonów i dostawców natywnych, z polami ryzyka (`read` / `draft` / `act`) i potwierdzenia; mutacje zawsze z oknem diffu; audyt w `compliance_ai_events` (bez nowej tabeli `ai_tool_invocations`); wymuszenie modelu lokalnego dla zasobów poufnych na każdej ścieżce. Ten sam broker obsługuje kroki agentów w procedurach |
| 9 | **„SLA”**: polityki limitów przepływów w kodzie kontra plan SLA umowy | `tentaflow-protocol/src/sla.rs`, `docs/SLA_POLITYKI_ADMIN.md`, `PROJEKTY_ZALOZENIA.md` §7 | „Plan SLA” = umowa; zakładka Flow Buildera → „Polityki limitów”; osobne uprawnienia (patrz 2.4) |
| 10 | **Aktywności, zadania, skrzynki**: Activity (tasks, reminders, signals, notes), Zadania Projektów (instancje procedur), Skrzynka platformy (P27), Moja praca, Daily Sales Inbox, Smart inbox C12 | `plans/11`, `plans/15` C1/C12, `PROJEKTY_ZALOZENIA.md` §5, §14, `SPEC-fala2.md` P27 | **Aktywność** (core): e-mail, spotkanie, telefon, notatka z rozmowy, zaplanowany krok (stan: zaplanowana / wykonana / pominięta). **Zadanie** (Projekty): instancja procedury. „Zadzwoń jutro” to zaplanowana aktywność, nie zadanie. **Skrzynka** (core): powiadomienia ze wszystkich aplikacji. **Na dziś** (Sprzedaż) i **Moja praca** (Projekty): kolejki pracy w swojej aplikacji. **Sygnały** i reguły higieny szans należą do Sprzedaży (są handlowe), a krytyczne trafiają też do Skrzynki. Oś czasu zasobu = widok usługi Aktywności + zdarzeń biznesowych |
| 11 | **Słowo „projekt”**: `PLAN.md` zakazuje go przed wygraną; Projekty mają „projekt handlowy” | `PLAN.md` „Język UX”, `plans/15` „Cel” pkt 4 | Rekord handlowy zawsze nazywa się **Szansa** (i Lead, Oferta). „Projekt” = przestrzeń pracy, także przed wygraną. Słownik w §1 założeń dostaje oba pojęcia |
| 12 | **Podprojekty Presales / Realizacja / Utrzymanie**: odrzucone w `LIFECYCLE.md`, a Projekty mają typy Wdrożenie i Utrzymanie | `LIFECYCLE.md` „Z czego REZYGNUJEMY”, `plans/README.md` „Co nie jest w scope” | Nie tworzymy ich automatycznie. Projekt powstaje tylko akcją użytkownika (projekt handlowy, „Przekaż do realizacji”). Wdrożenie i utrzymanie to osobne projekty, gdy różni je zespół, budżet i horyzont (odbiór kontra lata), albo jeden projekt z przełączonymi modułami. Wiąże je firma, umowa i relacja „następnik” |
| 13 | **Klient**: osobny byt w Projektach (§7.1) kontra firma w Kontaktach | `PROJEKTY_ZALOZENIA.md` §7.1, `PROJEKTY_ANALIZA_20261203.md` P1, `shared/data.js` (`clients`) | Klient = firma (2.3) |
| 14 | **Koszty i realizacja finansowa**: klon planu do tabel realizacyjnych (`LIFECYCLE.md`), `cost_allocations.deal_id` (plan 13) | `LIFECYCLE.md` „PROMOCJA DO REALIZACJI”, `plans/13` | Plan = wersja oferty (zamrożona przy wygranej); wykonanie = Rozliczenia z obiektem `project:` (realizacja), `deal:` (koszt presales) albo `contract:` (koszt utrzymania). Bez klonowania |
| 15 | **Karta akceptacji przez link z tokenem bez logowania** | `plans/15` C9, `PLAN.md` otwarta decyzja 5 | Zatwierdzający jest pracownikiem, więc zatwierdza w aplikacji (procedura BPMN, krok zatwierdzenia z rozdziałem obowiązków). E-mail tylko powiadamia i linkuje do aplikacji. Bez nowego wyjątku Tier 2 REST. Spójne z decyzją „bezpieczeństwo i separacja” z §7.3 |
| 16 | **Paleta i skróty**: C13 ⌘K w CRM, Ctrl+K w Projektach, ⌘⇧A i ⌘1-9 w przełączniku P01 | `mockups/crm-v1/c13-command-palette.html`, `p01-app-switcher.html`, `SPEC.md` §3 | Jedna paleta platformy z wynikami od dostawców (`SearchProvider` z 03): firmy, osoby, szanse, projekty, zadania po kluczu, zgłoszenia, umowy, akcje, narzędzia AI. Bez ⌘⇧A i ⌘1-9 |
| 17 | **E-mail wychodzący**: addon Email (plan) kontra obowiązkowy e-mail eskalacji SLA i CRA | `PLAN.md` „Dekompozycja”, `PROJEKTY_ZALOZENIA.md` §17, §19 | Jedna usługa e-mail w core (powiadomienia, eskalacje, advisory, raport SLA). Konektor Outlook zostaje do poczty osobistej handlowca i synchronizacji wątków jako aktywności |
| 18 | **Lista „Klienci” w panelu Projektów i lista firm w Kontaktach** | `PROJEKTY_ZALOZENIA.md` §3, `mockups/crm-v1/k01-contacts-list.html` | Projekty → Organizacja: „Umowy i SLA” (lista umów). Firmy tylko w Kontaktach |

---

## 5. Nawigacja

### 5.1 Sidebar TentaFlow

```
Aplikacje
  Projekty        (licznik: moje terminy dziś)
  Sprzedaż        (licznik: sprawy na dziś)
  Kontakty
  Notatki
  Kalendarz       (licznik: spotkania dziś)
  Rozliczenia     (licznik: koszty do rozksięgowania; tylko z uprawnieniem)
  Chat
  ML Studio, Code Studio, Meeting Bot ... (jak dziś)
Skrzynka          (licznik nieprzeczytanych)
Zarządzanie
  Użytkownicy, Struktura organizacyjna (z Katalogiem ról), Uprawnienia, Narzędzia AI, ...
```

To zastępuje `NAV` z `mockups/projekty-cykl-20261203/shared/pj.js` (dziś: Projekty, Notatki, ML
Studio, Agenci, Flow Builder) i sekcję „Moje aplikacje” z mockupów CRM (CRM, Contacts, Activity,
Calendar, Documents, Billing).

### 5.2 Przełącznik aplikacji z `p01-app-switcher.html`

Mockup pokazuje okno z kaflami addonów, podświetleniem bieżącego, „pulsem” (np. „3 sygnały AI”,
„38 do auto-tagowania”) i skrótami ⌘⇧A, ⌘1-9. Rozstrzygnięcie: **nie budujemy osobnego okna**.
- „Puls” trafia do liczników w sidebarze i do jednego zdania pod kaflem na ekranie startowym
  (`apps-home.js`), z danych `MaterializedSummary`.
- Przejście między aplikacjami: sidebar, paleta („Przejdź do: Sprzedaż”) i odnośniki między obiektami.
- Kafle Activity, Documents, Email znikają; pojawiają się Projekty, Sprzedaż, Kontakty, Notatki,
  Kalendarz, Rozliczenia.
Powód: preferencja właściciela „minimalna rama” (pamięć `tentaflow-ui-owner-preferences.md`)
i fakt, że sidebar już pełni tę rolę.

### 5.3 Jedna powłoka dla aplikacji biznesowych

Kontakty, Sprzedaż, Kalendarz i Rozliczenia używają szkieletu Projektów i Notatek 2.0
(`SPEC.md` §3): `sidebar TentaFlow | panel aplikacji | praca | kontekst`, karty u góry, jeden pasek
widoku, panel kontekstu z „Otwórz w karcie”, pływające elementy z rozmyciem, układ w `localStorage`.

| Aplikacja | Panel aplikacji (lewy) |
|---|---|
| Projekty | przełącznik projektu (nazwa, typ, **firma jako odnośnik**), Dla mnie, moduły projektu, Organizacja: Projekty, Umowy i SLA, SLA, PSIRT, Procedury, Integracje |
| Sprzedaż | Na dziś, Wymaga uwagi, Lejek, Szanse, Leady, Oferty, Akceptacje, Umowy i odnowienia, Prognoza, Pulpit, Ustawienia lejka |
| Kontakty | Wszystkie, Firmy, Osoby, Listy (zapisane filtry), Mapy relacji, Grupy kapitałowe |
| Kalendarz | Dziś, Tydzień, Miesiąc, kalendarze (mój, zespołu) |

### 5.4 Przejścia między Kontaktami, Sprzedażą i projektem

**Firma → wszystko o firmie** (karta firmy w Kontaktach, sekcje od właścicieli przez sloty):

| Sekcja karty firmy | Dostawca | Klik |
|---|---|---|
| Osoby i role | Kontakty | karta osoby |
| Szanse (aktywne, wygrane, przegrane) | Sprzedaż | szansa w Sprzedaży (nowa karta) |
| Umowy (typ, okres, plan SLA, koniec, odnowienie) | Umowy | umowa w Projektach → Umowy i SLA albo w Sprzedaży → Umowy (zależnie od uprawnień) |
| Projekty (typ, PM, zdrowie jednym zdaniem) | Projekty | projekt w Projektach |
| Zgłoszenia SLA (otwarte, zagrożone, przekroczone, wynik SLA ostatniego miesiąca) | Projekty | zgłoszenie w karcie Projektów |
| Instalacje (produkt, wersja, środowisko, koniec wsparcia linii) | Projekty (Wydania) | instalacja w Wydaniach |
| Faktury i płatności | Rozliczenia | faktura |
| Aktywności (oś) | Aktywności | aktywność w panelu kontekstu |
| Dokumenty (pliki powiązane z firmą, jej szansami, umowami i projektami) | Pliki | podgląd w panelu kontekstu |
| Grupa kapitałowa | Kontakty | firma matka / zależna |

Sekcja niewidoczna dla użytkownika bez uprawnień nie pojawia się wcale (zasada z
`k02-person-detail.html`: „zamiast pustego stanu - w ogóle”). Odnośniki do obiektu innej aplikacji
otwierają nową kartę przeglądarki albo nową kartę w powłoce (preferencja właściciela: linki w nowych
kartach).

**Osoba → jej role**: szanse (jako decydent, influencer), umowy (jako kontakt techniczny,
eskalacyjny, bezpieczeństwa), zgłoszenia, które zgłosiła, aktywności.

**Projekt → firma**: w przełączniku projektu firma jest odnośnikiem; najechanie pokazuje kartę
podglądu (umowa, plan SLA, kontakty umowy), klik otwiera encję `client:` w panelu kontekstu z sekcjami
od Kontaktów i „Otwórz w Kontaktach”.

**Szansa ↔ projekt**: szansa w Sprzedaży ma pole „Projekt” (odnośnik) i sekcję „Realizacja” (wkład
z Projektów: harmonogram, kamienie, zgłoszenia). Moduł Szanse w projekcie ma „Otwórz w Sprzedaży”.

**Umowa ↔ wszystko**: z umowy do firmy, szansy źródłowej, projektów, zgłoszeń, faktur.

---

## 6. Zmiany w `docs/PROJEKTY_ZALOZENIA.md` i w mockupach

### 6.1 Lista zmian w założeniach

| Sekcja | Zmiana |
|---|---|
| Nagłówek | dopisać odwołanie do tego dokumentu i do planów `addons/crm/plans/` jako źródła szczegółów Sprzedaży; zaznaczyć, że wiążą założenia |
| §1 Słownik | dodać: **Firma** (Kontakty; klient to firma z aktywną umową), **Osoba kontaktowa**, **Szansa**, **Lead**, **Oferta** (wersje), **Projekt handlowy**, **Aktywność**, **Rola** / **Funkcja** / **Rola dostępu**, **Kalendarz pracy** / **Kalendarz**, **Plan SLA** (nie „polityka limitów”); zmienić **Umowa** (byt platformy z częściami handlową, serwisową, wdrożeniową) |
| §2.1 Moduły | grupę „Klient” zamienić na „Klient i sprzedaż”: Szanse, Oferty, Aktywności, Umowa i SLA, Finanse; kolumna „Wymaga” z zależnością od aplikacji (Szanse - Sprzedaż, Finanse - Rozliczenia); zasada: moduł widoku danych innej aplikacji przy jej braku jest przygaszony z podpowiedzią |
| §2.2 Typy | dodać typ **Projekt handlowy**; Wdrożenie i Utrzymanie z Aktywnościami (i Finansami, gdy są Rozliczenia); zdanie „projekt może łączyć moduły handlowe i wytwórcze” |
| §3 Układ | przełącznik projektu: klient = firma (odnośnik); Organizacja: „Klienci i umowy” → „Umowy i SLA”; sidebar TentaFlow z listą z 5.1; wspólna paleta platformy |
| §6 Zegar | kalendarz: najpierw umowy (kalendarz wsparcia), potem projektu, potem organizacji - bez zmian, ale z nazwą „kalendarz pracy” z jednego słownika core |
| §7.1 Model | Klient = firma z Kontaktów (tabela z 2.3); Umowa jako byt core z częściami i typami (2.4); kontakty umowy = osoby z Kontaktów z rolą umowną; zamawiający i użytkownik końcowy; plan SLA jako część umowy z szablonów |
| §7.2 Widoki | Umowa: obie części, edycja części serwisowej w Projektach, handlowej w Sprzedaży (u drugiej strony tylko odczyt z „Edytuj w ...”) |
| §7.3 | dopisać: osoby z Kontaktów nie mają kont; wszystkie dane do klienta idą z usługi e-mail core |
| nowa §7.4 | **Sprzedaż i realizacja**: model 3.1, cykl 3.3, akcja „Przekaż do realizacji”, odnowienia |
| §13 Roadmapa | zobowiązania i prośby klientów wskazują firmę i (opcjonalnie) szansę lub aktywność, z której pochodzą |
| §14 Moja praca | PM projektu utrzymania: „Odnowienia umów w 90 dni”; Handlowiec nie ma układu w Mojej pracy (jego dzień to Sprzedaż → Na dziś) |
| §16 Uprawnienia | funkcje = role systemowe katalogu ról; ACL szans i firm na `sync_resource_acl`; członkostwo projektu z modułem Szanse daje odczyt jego szans; marża i kalkulacja tylko dla funkcji z dostępem do finansów |
| §17 Powiadomienia | Skrzynka platformy (P27) i jedna usługa e-mail core dla wszystkich aplikacji |
| §19 Luki | dopisać: rejestr zasobów i sloty widoków (03, także dla aplikacji natywnych); broker AI nad `AiGateway` (04); usługa Aktywności; usługa Plików z rendererem PDF; Kontakty w core (migracja z addonu); usługa Umów; wspólna paleta; nazwa „Polityki limitów” w Flow Builderze |
| §20 Nadpisane decyzje | dopisać decyzje z planów CRM: etap `realization` i klon kosztów (`plans/15`, `LIFECYCLE.md`) → przekazanie do Projektów; Activity, Documents, Email jako addony → usługi core; Calendar jako konektor bez aplikacji → aplikacja widoku + konektory; plan 01 → `ORG_STRUCTURE_PLAN.md`; silnik reguł 02 → RBAC + ACL; przełącznik P01 → sidebar; C11 → zakładka Asystent; link akceptacji bez logowania → zatwierdzenie w aplikacji; „Klient” jako byt → firma |
| §21 Kolejność | przed krokiem 3 („Zegar, klienci, umowy”) wstawić: Kontakty w core (firmy, osoby) i usługa Umów; po kroku 3: rejestr zasobów (03) i karta firmy z wkładami Projektów; Sprzedaż (MVP: szanse, lejek, Na dziś, przekazanie do realizacji) po krokach 1-5; Rozliczenia, Kalendarz, prognoza i pulpity później |

### 6.2 Mockupy Projektów (`mockups/projekty-cykl-20261203/`) do zmiany

| Ekran | Zmiana |
|---|---|
| `shared/pj.js` (NAV) i `shared/data.js` | sidebar z 5.1; `clients` → firmy z identyfikatorami Kontaktów; `contracts` z częściami handlową i serwisową, zamawiającym, użytkownikiem końcowym, kontaktami jako `person:`; nowe dane: szanse, oferty, aktywności (jedno źródło liczb, SPEC §1 pkt 6) |
| P02 Projekty, scena `nowy` | typ „Projekt handlowy”; klient = wybór firmy z Kontaktów (szukaj, ostatnie, „Nowa firma” z NIP przez lookup MF); umowa z listy umów firmy; nowa scena `z-szansy` (projekt tworzony z wygranej szansy, pola wypełnione) |
| P04 Ustawienia, Moduły | grupa „Klient i sprzedaż”; przygaszone Szanse z podpowiedzią „Wymaga aplikacji Sprzedaż”; sekcja „Kalendarz” → „Kalendarz pracy”; „Członkowie i funkcje” z rolami z katalogu |
| P14 Klienci i umowy → **Umowy i SLA** | lista umów (firma jako odnośnik do Kontaktów); umowa z częścią handlową (odczyt, „Edytuj w Sprzedaży”) i serwisową; kontakty umowy wybierane z osób firmy; sceny `nowy-klient` → `nowa-umowa` z wyborem firmy |
| P15 SLA, scena `nowe` | zgłaszający wybierany z osób firmy z umowy; wiadomość e-mail zgłoszenia zapisana jako aktywność |
| P27 Skrzynka (do zrobienia) | filtr aplikacji: Projekty, Sprzedaż, Kontakty, Notatki, Kalendarz, Rozliczenia, Serwisy, System |
| **nowy P30 Szanse** (moduł) | lejek szans projektu handlowego „Energetyka - rozbudowa DCIM 2027”, panel szansy, „Otwórz w Sprzedaży”; scena `przekaz` - okno „Przekaż do realizacji” z diffem (umowa, projekt, zespół, budżet, pliki) |
| **nowy P31 Oferty** (moduł) | wersje v1..v3, kalkulacja, PDF, akceptacja budżetu jako pasek procedury |
| **nowy P32 Aktywności** (moduł) | oś projektu: e-maile, spotkania, telefony, zaplanowane kroki; filtr po osobie klienta |
| **nowy P33 Finanse** (moduł) | budżet bazowy z oferty, koszty i faktury z Rozliczeń, marża plan kontra wykonanie, harmonogram faktur z umowy |
| panel kontekstu `client:` | encja firmy z sekcjami od Kontaktów (kontakty umowy, inne umowy, otwarte szanse) i „Otwórz w Kontaktach” |

### 6.3 Nowy zestaw mockupów Sprzedaży i Kontaktów w nowej powłoce

Proponowany katalog `mockups/sprzedaz-kontakty-2026xxxx/`, ta sama powłoka i ta sama historia
(Solutio, Energetyka, Wodociągi, Szpital, ludzie z SPEC §5 plus handlowiec), żeby liczby się
zgadzały między zestawami.

| ID | Ekran | Źródło w `crm-v1` | Co nowego |
|---|---|---|---|
| K01 | Kontakty: lista | K1 | kolumny Umowa (aktywna), Projekty, SLA (wynik), Szanse |
| K02 | Osoba | K2 | role umowne (kontakt bezpieczeństwa w UM-2025-031), zgłoszenia zgłoszone przez osobę |
| K03 | **Firma** | K3 | sekcje z 5.4: Projekty, Umowy, Zgłoszenia SLA, Instalacje obok Szans i Faktur |
| K04 | Mapa relacji | K4 | bez zmian treści, nowa powłoka |
| S01 | Sprzedaż: Na dziś | C1 | sygnały odnowień z umów i końca linii wsparcia |
| S02 | Lejek | C2 | etapy bez „Realizacja” |
| S03 | Szansa | C3 | sekcja Realizacja (wkład Projektów), pole Projekt, zespół z rolami z katalogu |
| S04 | Nowa szansa (AI) | C4 | bez zmian idei, okno diffu z brokera |
| S05 | Oferta i akceptacja budżetu | C9 | akceptacja w aplikacji jako procedura, bez linków z tokenem |
| S06 | Przekaż do realizacji | brak | okno diffu z 3.3 |
| S07 | Umowy i odnowienia | brak | część handlowa umów, kalendarz odnowień |
| S08 | Prognoza | C8 | bez zmian treści |
| S09 | Pulpity ról | C5-C7 | jeden silnik, trzy presety |
| S10 | Wymaga uwagi | C12 | reguły Sprzedaży |
| L01 | Kalendarz | L1 | spotkania jako aktywności, odnośniki do firmy, szansy, projektu, zgłoszenia |
| R01-R03 | Rozliczenia | B1, B2, C10 | obiekt rozliczenia: projekt, szansa, umowa |

Do odrzucenia z `crm-v1` (zostają jako historia): P01 przełącznik aplikacji, A1 Activity jako
aplikacja, D1 Documents jako aplikacja, O1 i O2 (zastąpione kodem struktury i katalogu ról), P2
w części reguł użytkowników (zostaje tylko macierz nadań addonów WASM), C11 jako osobny pasek (zastępuje
go zakładka Asystent).

---

## 7. Otwarte pytania do właściciela

1. Czy zgoda na przeniesienie Kontaktów z addonu WASM do core (1.3)? Od tego zależy, czy Projekty
   mogą przechowywać sam identyfikator firmy.
2. Czy Umowa jako byt core z dwiema częściami edytowanymi w dwóch aplikacjach (2.4) jest
   akceptowalna, czy właściciel woli jednego właściciela aplikacyjnego (wtedy Projekty, bo Sprzedaż
   bywa nieobecna)?
3. Domyślny wariant po wdrożeniu: osobny projekt Utrzymania czy ten sam projekt z przełączonymi
   modułami?
4. Czy Rozliczenia mają być w pierwszej wersji, czy moduł Finanse czeka na nie?
5. Zmiana nazwy „Polityki SLA” w Flow Builderze na „Polityki limitów” (dotyka istniejącego
   interfejsu i `docs/SLA_POLITYKI_ADMIN.md`).
