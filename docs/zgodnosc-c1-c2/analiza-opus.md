# Zgodność TentaFlow z kryteriami C.1 i C.2 - analiza (Opus)

Niezależna analiza kodu na HEAD `6243039e6`, wykonana 2026-12-21. Podstawa: zrzut SWZ (swz_5269829, str. 26 z 33) oraz odczyt repozytorium. Nie uruchamiałem aplikacji, testów ani buildów, więc wnioski dotyczą tego, co robi kod, a nie zachowania działającej instalacji.

Oznaczenia: **FAKT** - sprawdzone w kodzie, z linkiem do linii. **DEKLARACJA** - mówi tak komentarz albo dokument, kod tego nie potwierdza. **WNIOSEK** - moja ocena.

## 1. Wynik w skrócie

**Dziś nie spełniamy ani C.1, ani C.2.** Każde wymaga łącznej realizacji wszystkich swoich podpunktów. „TAK” dotyczy zobowiązania do dostarczenia zakresu. Niewykonanie zaoferowanych funkcji stanowi podstawę do zastosowania kary, do której odsyła §16 ust. 8 wzoru umowy.

| Podpunkt | Stan | Najważniejszy powód |
| --- | --- | --- |
| C.1.1 Rejestr czynności i rejestr naruszeń | Nie | Są tabele, nie ma tworzenia, edycji, protokołu ani ekranu. Tabela naruszeń występuje tylko w migracjach |
| C.1.2 Powiązanie wpisów z zasobami, w obie strony | Nie | Nie ma tabeli powiązań ani wspólnego katalogu danych |
| C.1.3 Uprawnienia do wpisów i powiązań | Nie | Uprawnienia istnieją w rolach, ale nie chronią żadnego rejestru |
| C.1.4 Osoba odpowiedzialna, status, historia zmian | Nie | Czynność ma pole właściciela i status, naruszenie tylko status. Historii brak |
| C.1.5 Eksport rejestrów do CSV | Nie | Brak eksportu |
| C.2.1 Automatyczny zapis każdego zadania AI | Częściowo | Zapis powstaje tylko dla LLM i embeddingów w części ścieżek. Brak zbiorów, ich wersji i wersji modelu |
| C.2.2 Jeden widok szczegółów zadania | Nie | Żaden ekran nie czyta ewidencji, dane leżą w kilku magazynach |
| C.2.3 Cel i odwołanie do czynności | Nie | Każde wywołanie dostaje tę samą domyślną podstawę prawną |
| C.2.4 Oznaczenie danych osobowych i wykaz braków | Nie | Brak oznaczenia zadania i zbioru, brak wykazu |
| C.2.5 Filtry i CSV | Nie | Są filtry po statusie, użytkowniku i addonie. Brak okresu, zbioru, wersji modelu i CSV |

**Co z tego wynika (WNIOSEK):**

1. **C.1 to zamknięta, przewidywalna praca**: dwa rejestry, powiązania, historia, eksport. Największą niewiadomą jest „katalog danych platformy”, bo go nie mamy.
2. **C.2 jest trudniejsze**, bo wymaga dotknięcia każdej ścieżki, która uruchamia model: czatu, API, mowy, obrazu, treningu, agentów i narzędzi CLI. Jedna pominięta ścieżka łamie słowo „każdego”.
3. **Drzewo Zdarzeń i ewidencja C.2 potrzebują tego samego fundamentu**: identyfikatorów nadawanych w chwili uruchomienia (zadanie, wywołanie, rodzic, próba). Warto zbudować go raz.
4. **Ewidencji nie wolno oprzeć na obecnych Zdarzeniach.** Zdarzenia mają domyślną retencję 30 dni i mogą gubić wiersze. To narzędzie diagnostyczne, nie dowód.

## 2. Kryterium C.1 - rejestry ochrony danych

### C.1.1 Rejestr czynności i rejestr naruszeń - NIE

- **FAKT.** Tabela czynności istnieje: [migrations.rs:14670](../../tentaflow-core/src/db/migrations.rs#L14670). Ma nazwę, cel, rolę administratora, właściciela i status. Nie ma pól wymaganych zwykle w rejestrze czynności: kategorii osób, odbiorców, transferów, terminów usunięcia i opisu zabezpieczeń.
- **FAKT.** Jedyne lokalne zapisy do niej to cztery czynności wpisywane automatycznie: [repository.rs:160](../../tentaflow-core/src/compliance/repository.rs#L160). Nie ma funkcji dodania, zmiany ani wycofania.
- **FAKT.** Tabela naruszeń istnieje ([migrations.rs:15015](../../tentaflow-core/src/db/migrations.rs#L15015)), ale występuje tylko w migracjach. Nie ma dla niej obsługi użytkowej: zapisu, odczytu ani ekranu.
- **FAKT.** Protokół udostępnia tylko trzy odczyty: kategorie danych, retencję i zdarzenia AI ([compliance.rs:76](../../tentaflow-protocol/src/compliance.rs#L76)). Nie ma w nim czynności ani naruszeń.
- **FAKT.** Kodery tych trzech zapytań są w [requests.js:524](../../tentaflow-core/www/js/protocol/requests.js#L524), ale żaden ekran ich nie woła. Pozycja menu „legal” ([app.js:168](../../tentaflow-core/www/js/app.js#L168)) to generator dokumentów RODO w PDF, nie rejestr.

**Do wykorzystania:** tabela czynności, kategorie danych z flagą `personal_data`, podstawy prawne, podmioty przetwarzające i ich synchronizacja między węzłami ([core_registry.rs:677](../../tentaflow-core/src/sync/core_registry.rs#L677)).

**Uwaga:** synchronizacja nie obejmuje naruszeń ani tabeli łączącej czynności z kategoriami. W klastrze naruszenie zapisane na jednym węźle byłoby niewidoczne na innych.

### C.1.2 Powiązanie z zasobami katalogu danych - NIE

- **FAKT.** W schemacie nie ma tabeli łączącej czynność lub naruszenie z zasobem.
- **FAKT.** Nie ma jednego katalogu danych. Ekran „catalog” to katalog usług i silników do wdrożenia ([catalog.js:3](../../tentaflow-core/www/js/modules/catalog.js#L3)).
- **FAKT.** Dane, które klient nazwałby zasobami, leżą w osobnych modułach:

| Zasób | Gdzie | Identyfikator | Wersja stanu |
| --- | --- | --- | --- |
| Zbiór ML Studio | [db.rs:140](../../tentaflow-core/src/ml_studio/db.rs#L140) | `dataset_id` | brak, dane są nadpisywane |
| Źródło i plik projektu | [project_db.rs:389](../../tentaflow-core/src/project_studio/project_db.rs#L389) | `source_id`, `file_id` | SHA-256 każdego pliku, brak wersji całości |
| Zasobnik i obiekt S3 | moduł `s3` | zasobnik, klucz | `versionId`, gdy włączono wersjonowanie |
| Temat TentaBus | moduł `bus` | instancja, temat | wersja schematu i pozycja w temacie |
| Kolekcje addonów (RAG, kontakty, notatki) | bazy addonów | zależny od addonu | zależna od addonu |

**WNIOSEK:** potrzebny jest cienki katalog, czyli lista odnośników do istniejących zasobów (typ, identyfikator, nazwa, właściciel, organizacja, adres ekranu), a nie kopia danych. Każdy moduł dostarcza cztery rzeczy: nazwę, sprawdzenie dostępu, bieżącą wersję i link.

### C.1.3 Kontrola dostępu - NIE (fundament jest)

- **FAKT.** Role `org_admin` i `dpo` dostają `compliance.read` i `compliance.write`: [migrations.rs:11905](../../tentaflow-core/src/db/migrations.rs#L11905).
- **FAKT.** Odczyty sprawdzają `compliance.read` i organizację ([compliance_admin.rs:36](../../tentaflow-core/src/dispatch/compliance_admin.rs#L36)). `compliance.write` nie jest sprawdzane nigdzie, bo nie ma czego zapisywać.

**WNIOSEK:** model „dostęp do zasobu nie daje dostępu do wpisów” da się oprzeć na tych dwóch uprawnieniach. Sprawdzenie musi być po stronie serwera także dla **liczby** powiązań. Sam licznik „3 naruszenia” przy zbiorze już ujawnia informację.

### C.1.4 Osoba odpowiedzialna, status, historia - NIE

- **FAKT.** Czynność ma `owner_user_id` i status `draft / active / retired`. Naruszenie ma status, ale tylko autora wpisu, bez osoby odpowiedzialnej.
- **FAKT.** Usunięcie konta zeruje `owner_user_id` (`ON DELETE SET NULL`), więc wpis traci osobę odpowiedzialną.
- **FAKT.** Historii zmian nie ma, jest tylko `updated_at`.

**Do wykorzystania:** Struktura organizacji ma gotowy format „pole, przed, po, autor, czas” ([org_history.rs:30](../../tentaflow-protocol/src/org_history.rs#L30)) oraz zakładkę historii w interfejsie. Komponent `tf-person-picker` wybiera osobę.

**Pułapka:** historia struktury jest odczytywana z `audit_log` ([history.rs:987](../../tentaflow-core/src/services/org_structure/history.rs#L987)), a administrator może ten dziennik skasować, zostawiając choćby jeden dzień ([handlers.rs:10546](../../tentaflow-core/src/dispatch/handlers.rs#L10546)). Historia rejestrów musi mieć **własną tabelę**, zapisywaną w tej samej transakcji co zmiana.

### C.1.5 Eksport CSV - NIE

**Do wykorzystania:** najlepszy wzór w repozytorium to eksport Struktury organizacji. Tworzy plik po stronie serwera, w UTF-8 z BOM i średnikiem ([export.rs:341](../../tentaflow-core/src/services/org_structure/import/export.rs#L341)), pomija kolumny niedozwolone dla pytającego i neutralizuje formuły arkusza ([export.rs:58](../../tentaflow-core/src/services/org_structure/import/export.rs#L58)).

**Nie powielać** eksportu Audytu: funkcja [handlers.rs:8108](../../tentaflow-core/src/dispatch/handlers.rs#L8108) nie zabezpiecza przed formułami, a limit 100 000 wierszy ucina wynik bez informacji ([handlers.rs:10502](../../tentaflow-core/src/dispatch/handlers.rs#L10502)).

## 3. Kryterium C.2 - ewidencja danych i modeli AI

### C.2.1 Automatyczny zapis każdego zadania - CZĘŚCIOWO

Istnieje tabela `compliance_ai_events`: [migrations.rs:14812](../../tentaflow-core/src/db/migrations.rs#L14812).

| Wymagane pole | Stan | Uwagi |
| --- | --- | --- |
| Identyfikator zadania | Częściowo | `event_id` oznacza raz całą sesję, raz pojedyncze wywołanie, bez rozróżnienia typu |
| Konto inicjujące | Częściowo | `user_id` jest puste dla klucza usługowego bez użytkownika. Usunięcie konta zeruje pole |
| Czas rozpoczęcia | Tak | `started_at` |
| Rodzaj operacji | Częściowo | `backend` przyjmuje tylko `chat` albo `embeddings` |
| Zbiory wejściowe i wersje | Nie | Tabela źródeł istnieje, ale w produkcji zapisuje do niej tylko generator przypadków testowych ([generation.rs:1123](../../tentaflow-core/src/project_studio/generation.rs#L1123)). Czat z bazą wiedzy nie zapisuje tam nic |
| Model | Częściowo | Zapisywana jest nazwa z żądania, często alias, a nie model, który odpowiedział |
| Wersja modelu | Nie | Brak kolumny |

**Które operacje zostawiają ślad (FAKT):**

| Operacja | Ewidencja `compliance_ai_events` | Zdarzenia |
| --- | --- | --- |
| Czat i `/v1/chat/completions` | Tak ([chat.rs:114](../../tentaflow-core/src/routing/chat.rs#L114), [streaming.rs:749](../../tentaflow-core/src/routing/streaming.rs#L749)) | Tak |
| Blok LLM w przepływie | Tak ([llm_impl.rs:135](../../tentaflow-core/src/flow_engine/dispatchers_impl/llm_impl.rs#L135)) | Tak |
| Embeddingi | Tak ([embeddings_impl.rs:81](../../tentaflow-core/src/flow_engine/dispatchers_impl/embeddings_impl.rs#L81)) | Tak |
| Podsumowania plików i TentaGraf w Projektach | Nie ([summary.rs:132](../../tentaflow-core/src/project_studio/summary.rs#L132), [tentagraf.rs:134](../../tentaflow-core/src/project_studio/tentagraf.rs#L134)) | Tak |
| Odpytanie modelu w ML Studio, destylacja | Nie ([infer.rs:71](../../tentaflow-core/src/ml_studio/infer.rs#L71)) | Tak. Źródło „system”, ale [zapis może wskazywać użytkownika](../../tentaflow-core/src/routing/direct_run.rs#L350). Konto przekazują [test modelu](../../tentaflow-core/src/dispatch/ml_studio.rs#L5220) i [destylacja](../../tentaflow-core/src/ml_studio/distill.rs#L155). |
| Wywołanie usługi przez addon | Nie ([service_call.rs:942](../../tentaflow-core/src/services/service_call.rs#L942)) | Tak |
| Samodzielne STT i TTS | Nie | Nie znalazłem rozpoczęcia zapisu w `routing/stt.rs` ani `routing/tts.rs` |
| Reranking, wizja, OCR | Nie | Tylko jako krok przepływu, jeśli w nim działają |
| Trening w ML Studio | Nie | Nie, jest osobna tabela `training_runs` |
| Analiza obrazu z kamer | Nie | Nie znalazłem zapisu per zadanie |
| Agenci CLI w Code Studio | Nie | Osobna tabela `session_runs` ([workspace_db.rs:395](../../tentaflow-core/src/code_studio/workspace_db.rs#L395)) |

**Zapis nie jest gwarantowany:**

- **FAKT.** Domyślnie zapis idzie do kolejki w tle, a błąd kończy się tylko ostrzeżeniem w logu ([ai_gateway.rs:761](../../tentaflow-core/src/compliance/ai_gateway.rs#L761)). Model odpowie mimo braku wpisu.
- **FAKT.** W bloku LLM błąd otwarcia wpisu poza procesami BPMN jest pomijany ([llm_impl.rs:137](../../tentaflow-core/src/flow_engine/dispatchers_impl/llm_impl.rs#L137)).
- **FAKT.** Wykonanie narzędzia jest przypinane do **ostatniego** zdarzenia przebiegu ([repository.rs:530](../../tentaflow-core/src/compliance/repository.rs#L530)). Przy równoległych wywołaniach może trafić do niewłaściwego.

**Wersja zbioru:**

- **FAKT.** Zapis wierszy w ML Studio nadpisuje dane w miejscu ([repository.rs:398](../../tentaflow-core/src/ml_studio/repository.rs#L398)). Po edycji nie da się ustalić, na czym trenował wcześniejszy przebieg. Kod sam to przyznaje: „no separate version column exists yet” ([repository.rs:1425](../../tentaflow-core/src/ml_studio/repository.rs#L1425)).
- **FAKT.** Zbiór typu `coco_path` to tylko ścieżka do katalogu na dysku ([train_recognition.rs:98](../../tentaflow-core/src/ml_studio/train_recognition.rs#L98)). Zawartość może się zmienić poza platformą.
- **FAKT.** Przebieg treningu nie zapisuje, kto go uruchomił ([db.rs:167](../../tentaflow-core/src/ml_studio/db.rs#L167)).
- **FAKT.** Trening LLM celowo nie zapisuje powiązania ze zbiorem ([ml_studio.rs:2317](../../tentaflow-core/src/dispatch/ml_studio.rs#L2317)). Identyfikator jest tylko w konfiguracji JSON.
- **FAKT.** Trening tabelaryczny dostaje wiersz dopiero po sukcesie ([ml_studio.rs:1800](../../tentaflow-core/src/dispatch/ml_studio.rs#L1800)), z równym czasem startu i końca. Nieudany nie zostawia śladu.

**Wersja modelu:**

- **FAKT.** Dla modeli z Hugging Face dokładny commit i sumy plików są na dysku ([model_store.rs:7](../../tentaflow-core/src/hub/model_store.rs#L7), [model_store.rs:766](../../tentaflow-core/src/hub/model_store.rs#L766)). To gotowe źródło wersji, ale nikt nie zapisuje go przy wywołaniu.
- **FAKT.** Rejestr modeli usług nie ma kolumny wersji ([migrations.rs:14519](../../tentaflow-core/src/db/migrations.rs#L14519)).
- **FAKT.** Model faktycznie użyty jest znany w trakcie wykonania ([executor.rs:626](../../tentaflow-core/src/services/runtime/executor.rs#L626)) i trafia do Zdarzeń, lecz nie do ewidencji.

### C.2.2 Jeden widok szczegółów zadania - NIE

- **FAKT.** Ewidencji nie pokazuje żaden ekran, a w protokole nie ma odczytu jednego wpisu.
- **FAKT.** Informacje o jednym pytaniu są dziś w `compliance_ai_events`, `run_events` (osobny plik `events.db`), `audit_log`, `flow_executions`, `agent_runs`, `alias_calls`, a dla treningu w `ml_studio.db`.
- **FAKT.** Kryterium wyklucza „ręczne łączenie danych z odrębnych dzienników”. Dzisiejszy odnośnik z Audytu do Zdarzeń ([audit.js:384](../../tentaflow-core/www/js/modules/audit.js#L384)) jest właśnie takim łączeniem.

### C.2.3 Cel i czynność przetwarzania - NIE

- **FAKT.** Każde wywołanie dostaje stałą podstawę „prawnie uzasadniony interes” ([ai_gateway.rs:269](../../tentaflow-core/src/compliance/ai_gateway.rs#L269), [repository.rs:35](../../tentaflow-core/src/compliance/repository.rs#L35)) i stałą klasę ryzyka „wysokie” ([ai_gateway.rs:305](../../tentaflow-core/src/compliance/ai_gateway.rs#L305)).
- **WNIOSEK.** To gorsze niż brak danych, bo wygląda jak świadoma decyzja, a nikt jej nie podjął. Przed pokazaniem ewidencji komukolwiek trzeba tę stałą usunąć i traktować stare wiersze jako „cel nieustalony”.
- **FAKT.** Nie ma pola na cel ani na identyfikator z rejestru zewnętrznego. Kryterium dopuszcza rejestr zewnętrzny, więc potrzebne są oba warianty.

### C.2.4 Oznaczenie danych osobowych - NIE

- **FAKT.** Flaga `personal_data` jest tylko w kategoriach danych i nie jest połączona z żadnym zbiorem.
- **FAKT.** Najbliższy odpowiednik ma S3: administrator może oznaczyć zasobnik jako archiwum **bez** danych osobowych ([s3.rs:135](../../tentaflow-protocol/src/s3.rs#L135)). Brak oznaczenia nie znaczy, że dane osobowe są.
- **FAKT.** TentaBus umie maskować i skracać pola, ale nie oznacza ich jako danych osobowych ([migrations.rs:3376](../../tentaflow-core/src/db/migrations.rs#L3376)).

**WNIOSEK:** potrzebne są trzy stany: tak, nie, **nie określono**. Dwa stany zamieniałyby niewiedzę w „nie”.

### C.2.5 Filtry i eksport - NIE

- **FAKT.** Zapytanie filtruje po statusie, użytkowniku i addonie ([repository.rs:569](../../tentaflow-core/src/compliance/repository.rs#L569)). Nie ma okresu, zbioru, wersji modelu ani eksportu.
- **FAKT.** Wpisy AI celowo nie są replikowane między węzłami ([core_registry.rs:677](../../tentaflow-core/src/sync/core_registry.rs#L677)). W klastrze lista z jednego węzła będzie niepełna, jeśli ekran nie zapyta wszystkich.
- **FAKT.** Nie znalazłem kodu, który usuwa stare wpisy `compliance_ai_events`. Polityka 183 dni istnieje, ale nikt jej nie wykonuje, więc prompty i odpowiedzi rosną bez końca.

## 4. Zdarzenia: uczciwe drzewo rozmowa → pytania → wywołania

### 4.1 Skąd bierze się dzisiejszy chaos

| Przyczyna | Dowód | Co widzi użytkownik |
| --- | --- | --- |
| Lista jest płaska, grupuje po przebiegu i odcinku | [events.js:181](../../tentaflow-core/www/js/modules/events.js#L181) | Pytania z jednej rozmowy są rozrzucone |
| Strona ma 200 **wierszy**, nie rozmów | [events.js:40](../../tentaflow-core/www/js/modules/events.js#L40) | Rozmowa jest ucięta w środku, a czasy liczone z tego, co się wczytało ([events.js:265](../../tentaflow-core/www/js/modules/events.js#L265)) |
| Serwer umie filtrować po sesji, ekran nie wysyła tego filtra | [browse.rs:143](../../tentaflow-core/src/events/browse.rs#L143), [events.js:697](../../tentaflow-core/www/js/modules/events.js#L697) | Nie da się zobaczyć jednej rozmowy |
| W dzienniku nie ma pola „rodzic” | [db.rs:262](../../tentaflow-core/src/events/db.rs#L262) | Zagnieżdżenie jest zgadywane |
| Krok wewnętrzny trafia do „ostatnio otwartego agenta” | [run-events.js:306](../../tentaflow-core/www/js/lib/run-events.js#L306) | Przy dwóch agentach naraz kroki trafiają do złego |
| Kroki są parowane po `node_id`, nie po numerze wykonania | [run-events.js:371](../../tentaflow-core/www/js/lib/run-events.js#L371) | Dwa równoległe wykonania tego samego bloku nadpisują sobie czas i status |
| Uruchomienie i koniec podagenta nie są zapisywane | [progress_log.rs:527](../../tentaflow-core/src/events/progress_log.rs#L527) | Nie widać, że wywołanie zleciło inne |
| Agent w tle dostaje własną „sesję” i pustą korelację | [run_manager.rs:2158](../../tentaflow-core/src/agents/run_manager.rs#L2158), [run_manager.rs:2174](../../tentaflow-core/src/agents/run_manager.rs#L2174) | Jego praca wygląda jak osobna rozmowa |
| Bezpośrednie wywołanie modelu nie zapisuje sesji, choć żądanie może ją nieść | [direct_run.rs:135](../../tentaflow-core/src/routing/direct_run.rs#L135) | Pytanie „bez rozmowy” |
| Ponowienia LLM są tylko w logu serwera | [llm.rs:661](../../tentaflow-core/src/flow_engine/node_adapters/llm.rs#L661) | Trzy próby wyglądają jak jedno długie wywołanie, a w ewidencji jak trzy osobne |
| Przełączenie na model zapasowy nie zostawia prób | [executor.rs:628](../../tentaflow-core/src/services/runtime/executor.rs#L628) | Widać zwycięzcę, nie widać awarii |
| Zgubione wiersze są tylko w logu serwera | [progress_log.rs:147](../../tentaflow-core/src/events/progress_log.rs#L147) | Luka wygląda jak kompletny przebieg |
| Czat nie zwraca identyfikatora przebiegu | [message_body.rs:831](../../tentaflow-protocol/src/message_body.rs#L831) | Z wiadomości nie da się przejść do zdarzeń |

Dobra wiadomość: dla zwykłego czatu dwa pierwsze poziomy już są w danych. `session_id` wskazuje rozmowę, a `correlation_id` jedno pytanie. Brakuje jawnego trzeciego poziomu i ekranu, który z tego korzysta.

### 4.2 Cztery poziomy, każdy z jednym znaczeniem

1. **Rozmowa** - ciąg pytań jednej osoby w jednym miejscu. Klucz to organizacja + źródło + aktor + identyfikator sesji. Sam `session_id` nie wystarczy: w czacie i `/v1` nadaje go klient, więc dwie osoby mogą podać tę samą wartość.
2. **Pytanie** - jedno żądanie użytkownika wraz ze wszystkim, co wywołało. Odpowiada „zadaniu” z C.2.
3. **Wywołanie** - jedna logiczna praca: model, narzędzie, wyszukiwanie, podagent.
4. **Próba** - jedno wykonanie wywołania na konkretnym modelu i węźle.

```text
Rozmowa „Urlopy 2027”                              3 pytania
└─ Pytanie 12:41 „Ile dni urlopu mam w styczniu?”  zakończone, 8,2 s
   ├─ Wyszukiwanie w projekcie „Kadry”             0,4 s
   ├─ Model rag-odpowiedz                          2 próby, 6,1 s
   │  ├─ próba 1  węzeł A  błąd połączenia
   │  └─ próba 2  węzeł B  zakończona
   ├─ Podagent „badacz”                            zakończony po odpowiedzi
   └─ Luka: 14 zdarzeń nie zostało zapisanych
```

### 4.3 Reguły uczciwości

- **Rodzica nadaje uruchamiający, w chwili uruchomienia.** Ekran niczego nie wnioskuje z czasu ani kolejności.
- **Każde wykonanie ma własny identyfikator**, także kolejna runda pętli i każdy element mapowania. `node_id` zostaje jako nazwa bloku.
- **Start zapisujemy przed wywołaniem**, koniec po nim. Start bez końca to osobny stan.
- **Stany:** w toku, zakończone, błąd, anulowane, **przerwane - wynik nieznany**. Ostatni nadaje serwer po restarcie. Nie wolno zamieniać go na błąd ani sukces.
- **Brak danych jest widoczny.** Zgubienie wierszy zapisuje wiersz „luka” z liczbą.
- **Nieznany rodzic** trafia do gałęzi „Powiązanie nieustalone”. Dotyczy to też starych danych, których nie dopasowujemy wstecz na podstawie czasu.
- **Pytania bez rozmowy** (klucz API, harmonogram, kamera, proces) mają osobną gałąź „Bez rozmowy”, pogrupowaną według źródła.

### 4.4 Współbieżność, ponowienia i wiele węzłów

- **Dwa pytania naraz w jednej rozmowie** to dwie gałęzie, uporządkowane po czasie rozpoczęcia.
- **Równoległe wywołania** są rodzeństwem z oznaczeniem „równolegle”. Czas pytania to czas od startu do końca, nie suma dzieci.
- **Praca w tle, która kończy się po odpowiedzi**, zostaje pod pytaniem, które ją zleciło.
- **Ponowienie automatyczne** to kolejna próba tego samego wywołania. Licznik „wywołania” rośnie o 1, licznik „próby” o liczbę prób, a tokeny sumują wszystkie próby.
- **„Wygeneruj ponownie” przez użytkownika** to nowe pytanie z odnośnikiem „ponowienie pytania z 12:41”.
- **Ponowne wysłanie żądania przez sieć** rozpoznaje klucz idempotencji i nie tworzy drugiego pytania.
- **Między węzłami** kolejność wewnątrz gałęzi bierzemy z numeru kolejnego, nie z zegarów. Niedostępny węzeł daje opis „część wywołań na węźle B, obecnie niedostępnym”.
- **Brak uprawnień** daje opis „część wywołań jest niewidoczna”, bez liczby i nazw.

### 4.5 Stronicowanie

Serwer zwraca strony **rozmów** posortowanych po ostatniej aktywności, a pytania i wywołania dociąga po rozwinięciu. Potrzebny jest indeks po organizacji i sesji, dziś go nie ma ([db.rs:280](../../tentaflow-core/src/events/db.rs#L280)). Podsumowania (liczba pytań, czas, błędy) liczy serwer z całości.

`tf-tree` obsługuje już dociąganie dzieci, plakietki i klawiaturę ([tf-tree.js:3](../../tentaflow-core/www/js/components/tf-tree.js#L3)), a `tf-run-timeline` pokaże przebieg jednego pytania. Wzorem relacji rodzic-dziecko może być `parent_run_id` w `agent_runs` i `session_runs`.

### 4.6 Granica między Zdarzeniami a ewidencją

| | Zdarzenia | Ewidencja zadań AI |
| --- | --- | --- |
| Po co | Diagnoza: co się stało i gdzie zwolniło | Dowód: kto, na jakich danych, jakim modelem, w jakim celu |
| Jak długo | Domyślnie 30 dni, termin ustawiany dla organizacji | Co najmniej 183 dni według polityki |
| Utrata wiersza | Dopuszczalna, ale oznaczona | Niedopuszczalna |
| Treść | Kroki, wejście i wyjście | Metadane, treść tylko gdy polityka na to pozwala |
| Wspólne | Identyfikator pytania i wywołania | Te same identyfikatory |

Po upływie retencji Zdarzeń szczegóły zadania nadal pokazują kto, dane, model i cel, a w miejscu przebiegu stoi „Szczegółowy przebieg wygasł”.

## 5. Deklaracje, których kod nie potwierdza

| Deklaracja | Stan w kodzie |
| --- | --- |
| „Compliance Core scala RODO, AI audit, retencje i rejestry zgodności” ([mod.rs:3](../../tentaflow-core/src/compliance/mod.rs#L3)) | Rejestry to same tabele. Audyt AI obejmuje LLM i embeddingi |
| Konfiguracja RODO jest „editable by org_admin/dpo on any node” ([core_registry.rs:677](../../tentaflow-core/src/sync/core_registry.rs#L677)) | Nie ma kodu edycji |
| Audyt AI jest „no prompt bodies” ([repository.rs:297](../../tentaflow-core/src/compliance/repository.rs#L297)); podobnie [PLAN_SLEDZENIE_ZDARZEN.md:20](../PLAN_SLEDZENIE_ZDARZEN.md#L20) | Prompty i odpowiedzi czatu trafiają jawnym tekstem do `compliance_ai_payloads` ([migrations.rs:14863](../../tentaflow-core/src/db/migrations.rs#L14863)). Wyjątkiem są dokumenty oznaczone jako prywatne |
| Retencja audytu AI nie może być krótsza niż 183 dni | Prawda dla ustawienia polityki. Czyszczenie `audit_log` tej polityki nie sprawdza ([handlers.rs:10558](../../tentaflow-core/src/dispatch/handlers.rs#L10558)) |

Inwentaryzacja jest uczciwa: [COMPLIANCE_CORE_INVENTORY.md:21](../COMPLIANCE_CORE_INVENTORY.md#L21) mówi wprost, że rejestrów czynności i naruszeń brak. W odpowiedzi na SWZ nie należy powoływać się na nazwy tabel jako na funkcje.

## 6. Rekomendacje do wspólnego planu

### 6.1 Kolejność

1. **Ustalenia z rozdziału 8.** Zmieniają zakres, więc muszą być pierwsze.
2. **Wspólny fundament**: identyfikatory pytania, wywołania, rodzica i próby, nadawane w jednym miejscu dla wszystkich ścieżek.
3. **Ewidencja zadań AI**: zapis zadania z danymi, wersjami i modelem. Osobno lista ścieżek z rozdziału 3 do odhaczenia jedna po drugiej.
4. **Katalog danych i oznaczenie danych osobowych.** Potrzebują go oba kryteria.
5. **Rejestry C.1** z powiązaniami, historią i eksportem. Mogą iść równolegle z punktem 3.
6. **Ekrany**, na końcu **pakiet odbiorowy**.

### 6.2 Zasady techniczne, których bym bronił

- **Najpierw wpis, potem model.** Krótki wpis startowy (kto, kiedy, co, na czym) musi się udać, zanim ruszy model. Gdy się nie uda, zadanie nie startuje. Treść i pomiary mogą iść w tle. Koszt trzeba zmierzyć, a dla kamer zapisywać sesję analizy, nie każdą klatkę.
- **Nazwy i wersje zapisujemy z chwili zadania.** Późniejsza zmiana aliasu, nazwy zbioru lub usunięcie konta nie zmienia historii.
- **Wersja modelu ma podane pochodzenie**: commit Hugging Face, suma pliku, obraz kontenera albo „podana przez dostawcę”. Przy chmurze nie udajemy, że znamy wagi. Gdy nic nie wiadomo, piszemy „nieznana”.
- **Wersja zbioru to utrwalony stan.** Dla plików projektu: lista ścieżek i SHA-256 z własnym identyfikatorem. Dla ML Studio: nowa wersja przy każdej zmianie zamiast nadpisania. Dla katalogu na dysku: spis plików z sumami wykonany przy starcie.
- **Test kompletności w CI**: lista wszystkich wejść do modeli i sprawdzenie, że każde tworzy wpis. To jedyna obrona przed nową ścieżką dodaną za pół roku.

### 6.3 UX

**Nawigacja.** Jedna pozycja „Ochrona danych” z zakładkami: Czynności, Naruszenia, Zadania AI, Do uzupełnienia, Dokumenty RODO (dzisiejszy ekran „legal”). Zdarzenia zostają osobno jako diagnostyka, z odnośnikami w obie strony.

**Szczegóły zadania na jednej stronie**, w stałej kolejności:

1. **Kto i kiedy**: osoba albo klucz API, czas, rodzaj operacji, status.
2. **Dane**: zbiory z wersją i oznaczeniem danych osobowych, z linkiem do zasobu.
3. **Model**: nazwa, wersja, skąd ją znamy, węzeł. Przy przełączeniu wszystkie użyte modele.
4. **Cel i czynność**: wartość, kto ją ustawił albo skąd ją odziedziczono.
5. **Przebieg**: zwinięte drzewo wywołań.

Identyfikatory techniczne na końcu, z przyciskiem kopiowania.

**Cel bez pytania przy każdej wiadomości.** Okno „podaj cel” przed każdym pytaniem skończyłoby się klikaniem czegokolwiek. Lepiej ustawić cel i czynność raz, na projekcie, zbiorze lub przepływie. Zadanie je dziedziczy i pokazuje „z projektu Kadry, ustawił(a) Anna K.”. Gdy nie ma skąd dziedziczyć, zadanie trafia do „Do uzupełnienia”.

**„Do uzupełnienia” jako kolejka pracy**, nie raport: licznik w zakładce, grupowanie po projekcie, zaznaczenie wielu i jedno przypisanie. Osobny filtr „nie określono, czy dane osobowe”, żeby niewiedza nie znikała z oczu.

**Zasób pokazuje rejestry tylko uprawnionym.** Zakładka „Ochrona danych” przy zbiorze jest widoczna wyłącznie z `compliance.read`. Osoba bez uprawnienia nie widzi zakładki, licznika ani komunikatu o blokadzie. W drugą stronę inspektor bez dostępu do zbioru widzi typ i identyfikator oraz opis „brak dostępu do zasobu”, bez linku.

**Usunięty zasób** zostaje w powiązaniach jako „usunięty 12.03.2027”, z zachowanym identyfikatorem.

**Historia zmian** jednym zdaniem na zmianę: „Anna K. zmieniła status: otwarte → zgłoszone”, z rozwinięciem przed i po.

**Eksport** bierze dokładnie te filtry, które widać na ekranie, i przed pobraniem mówi, ile wierszy obejmie. Nigdy nie ucina po cichu. Pobranie zapisuje się w audycie.

**Słownictwo:** w interfejsie „pytanie”, „wywołanie”, „próba”, „zadanie”. Słowa „run”, „span”, „korelacja” tylko w szczegółach technicznych.

**Zadbać od początku:** pięć języków, tryb jasny i ciemny, wąski ekran (drzewo na telefonie jako kolejne poziomy, nie wcięcia), pełna obsługa klawiaturą, filtry w adresie strony.

### 6.4 Odbiór

Ewidencja musi dać się pokazać zamawiającemu bez programisty. Proponuję zestaw danych pokazowych i scenariusz na każdy podpunkt.

| Podpunkt | Czynność odbiorowa | Próba negatywna |
| --- | --- | --- |
| C.1.1 | Dodać, zmienić i zamknąć czynność oraz naruszenie | Konto bez `compliance.write` nie zapisze zmiany |
| C.1.2 | Powiązać wpis z trzema zasobami różnych typów, przejść w obie strony | Usunąć zasób: powiązanie zostaje z identyfikatorem |
| C.1.3 | Inspektor widzi wpisy zbioru | Właściciel zbioru bez uprawnienia nie widzi wpisów, licznika ani odpowiedzi serwera |
| C.1.4 | Zmienić osobę i status, sprawdzić autora, czas i zakres w historii | Wyczyścić dziennik audytu: historia zostaje |
| C.1.5 | Pobrać CSV, porównać z ekranem, otworzyć w Excelu | Konto z węższym dostępem dostaje węższy plik. Nazwa `=1+1` nie jest formułą |
| C.2.1 | Uruchomić po jednym zadaniu każdego rodzaju i znaleźć komplet pól | Zmienić zbiór i alias po zadaniu: stary wpis pokazuje stare wersje |
| C.2.2 | Otworzyć szczegóły i odczytać wszystko z jednej strony | Po wygaśnięciu Zdarzeń kto, dane, model i cel nadal są |
| C.2.3 | Przypisać czynność z rejestru wewnętrznego i z zewnętrznego | Zadanie bez celu nie pokazuje wartości domyślnej |
| C.2.4 | Zbiór oznaczony jako dane osobowe daje oznaczone zadanie. Bez celu trafia na wykaz | Osoba nieuprawniona nie zmieni oznaczenia |
| C.2.5 | Filtr po okresie, koncie, zbiorze i wersji modelu, potem CSV | Wynik z dwóch węzłów jest kompletny albo ma ostrzeżenie |

**Próby odporności dla drzewa i ewidencji:**

- dwa pytania wysłane jednocześnie w jednej rozmowie,
- dwóch podagentów naraz, z których jeden kończy po odpowiedzi,
- model padający dwa razy, potem działający; przełączenie na model zapasowy,
- zatrzymanie procesu w trakcie odpowiedzi i ponowny start,
- zablokowany zapis ewidencji: zadanie nie rusza i mówi dlaczego,
- przepełnienie kolejki zdarzeń: w drzewie widać lukę.

**Dokumenty do odbioru:** instrukcja administratora i inspektora, opis pól CSV, lista rodzajów zadań objętych ewidencją, jawna lista ograniczeń.

## 7. Ryzyka

| Ryzyko | Skutek | Ograniczenie |
| --- | --- | --- |
| Pominięta ścieżka uruchamiania modelu | Niespełnione „każdego zadania” | Lista wejść i test kompletności |
| Wewnętrzne wywołania narzędzi CLI są dla nas niewidoczne | Spór o zakres | Zadaniem jest zlecenie dla CLI, z deklarowanym modelem. Zapisać to w dokumentacji |
| Dostawca chmurowy zmienia model bez zmiany nazwy | Wersja nie jest jednoznaczna | Zapisywać wersję i datę podaną przez dostawcę, oznaczać pochodzenie |
| Migawka zbioru a prawo do usunięcia danych | Konflikt dowodu z RODO | Trzymać sumy i identyfikatory, a nie kopię danych; ustalić z prawnikiem |
| Ewidencja sama zawiera dane osobowe w promptach | Nowy zbiór do ochrony | Domyślnie metadane i skrót, treść za osobną polityką, działająca retencja |
| Zapis przed każdym wywołaniem | Większe opóźnienie | Pomiar przed decyzją, wpis zbiorczy dla kamer |

## 8. Pytania do uzgodnienia przed planem

1. **Co jest „zadaniem”?** Proponuję: jedno pytanie, jeden trening, jedna sesja kamery, jedno zlecenie dla CLI. Wywołania są jego szczegółami.
2. **Czy migawka ma pozwolić odtworzyć dane, czy tylko je rozpoznać?** Proponuję rozpoznanie: spis z sumami. Zapis kryterium („jednoznacznie ustalić dane”) na to pozwala, ale warto potwierdzić u zamawiającego.
3. **Co wchodzi do katalogu danych w pierwszej wersji?** Proponuję zbiory ML Studio, źródła Projektów i zasobniki S3, potem tematy TentaBus i kolekcje addonów.
4. **Czy brak możliwości zapisu ewidencji ma blokować zadanie?** Proponuję tak, bez wyjątków dla zadań z danymi osobowymi.
5. **Czy naruszenia mają mieć węższe uprawnienie niż czynności?** Kryterium tego nie wymaga. Proponuję na start wspólne `compliance.read` i `compliance.write`.
6. **Czy składamy ofertę na oba kryteria?** C.1 oceniam jako bezpieczne do zobowiązania. C.2 dopiero po uzgodnieniu punktów 1, 2 i 4.

## 9. Czego nie sprawdziłem

- Nie uruchamiałem platformy. Opisy ekranów pochodzą z kodu.
- Nie mierzyłem kosztu zapisu przed wywołaniem ani rozmiaru istniejących baz.
- Dla STT, TTS i kamer stwierdziłem brak kodu zapisującego w tych modułach. Nie prześledziłem każdego pośredniego wejścia.
- Nie sprawdzałem addonów z osobnych repozytoriów ani wzoru umowy, do którego odsyła SWZ.
- Uwagi o RODO są techniczne i nie zastępują opinii prawnej.
