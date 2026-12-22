# W5. Core funkcje serwera

Zakres to SPEC rewizja 27, §3.1-3.2, §4.2, §5.1-5.5, K9, K12-K14 i punkty 1-3 oraz 5 z W8. Bez zmian w przeglądarce, addonach i protokole transportu.

## Kanał i wykonawca (§5, K13, K14)

- Przyjęcie pobiera deskryptor z lokalnej binarki. Tor wynika z deskryptora i jest wspólny dla akcji, otwarć i RPC użytkownika w tym panelu. Limit funkcji jest ruchomym oknem sekundy per użytkownik, instancja addonu i funkcja, wspólnym dla kart. Znana funkcja zużywa limit przed sprawdzaniem argumentów, panelu i uprawnień, także przy późniejszej odmowie. Nieznana funkcja i paczka bez zatwierdzenia nie dostarczają limitu.
- Klucz wyparcia rozdziela nazwy akcji i funkcji, uwzględnia połączenie. Zadanie hosta nie podlega wypieraniu. Limit 32 torów połączenia obejmuje też dołączenie na tor już zajęty przez inną kartę. W2 zapewnia aktywne wygaszanie 10 s pod muteksem torów i wywołanie odmowy po zwolnieniu blokady. W5 mapuje tę odmowę na QueueWaitExpired.
- ServerReply kończy intencję przez ten sam push co ActionAck. Korelacja i basis pochodzą z ramki. Komunikaty wywołania trafiają na ten sam outbox przed odpowiedzią. Obowiązuje obsługa przepełnienia W2, w tym odcięcie wyniku, QueueOverflowed, resync i zamknięcie przy braku rezerwy.
- Instancja z puli organizacji dostaje użytkownika, stempel, paliwo i termin toru (2 s albo 120 s). Jedna alokacja mieści długość, argumenty i dokładnie max_reply_bytes na wynik. Nadmiar, pułapka i przekroczenie czasu nie powtarzają eksportu. Worker po przerwaniu jest wycofywany. Na wasmi Core tylko mierzy czas. Blokująca funkcja hosta nie jest przerywana. Na desktopie osobne terminy epoki obejmują alokację i eksport. Po powrocie eksportu pułapka w dealloc wycofuje workera i zachowuje poprawną odpowiedź.
- Core sprawdza pojedynczą kanoniczną wartość CBOR na wejściu i wyjściu oraz limity deskryptora. Typ argumentu i Result sprawdzają wrapper i stub. Brak lub nadmiar klucza względem mutates daje TypeMismatch. user_gesture nie stanowi uprawnienia.
- ADDON_WIRE_REV pozostaje na 3 (W1), SCHEMA_VERSION na 35. Bez nowych numerów drutu.

## Dostęp (§3, K9 i W8)

- Przy przyjęciu i starcie sprawdzane są sesja, konto, członkostwo organizacji, widoczność, włączenie addonu, uprawnienie ui, gotowy panel w lustrze, epoka i generacja. Warunek W4 porównuje niepusty zatwierdzony hash z lokalną paczką. Metadane skompilowanego modułu i pobranego workera muszą wskazywać na ten sam osadzony addon. Po pobraniu workera, bezpośrednio przed eksportem (również tf_auth__) i przed zwrotem zapisanego wyniku kontrole są ponawiane. Zmiana kodu lub wyłączenie oznacza AddonUnloaded, odmowa K9 daje CapabilityNotGranted, brak funkcji UnknownAction. Przy odmowie przed wykonaniem W8 mapuje dwa ostatnie kody na Unavailable.
- Dla paczki z klientem wymagane jest też ogłoszenie funkcji w zaakceptowanej powłoce tej generacji. Paczka wyłącznie serwerowa może używać deskryptora bez client.wasm. Źródłem praw do funkcji jest zawsze binarka.
- Wspólny walidator SDK wymagał deklaracji modułu jeszcze przed przypisaniem go odbiorcy. Dlatego w walk.rs wyodrębniono validate_shell_tree. Pełne validate_shell nadal wymaga check_client_declarations. Core wykonuje ten drugi krok po wstawieniu danych klienta i zapisuje je w PanelOwnership. SlotContent sprawdza handlery względem tego panelu, także w punkcie kontrolnym Batch. Przy NotAdmitted obowiązuje gramatyka nazwy, bez obu pól handler jest niedozwolony.
- call_context_v1 bierze użytkownika z workera, rodzaj i panel ze stempla, locale z panelu tej epoki i organizacji. Bez stempla zwraca Operation. Rodzaje 1 i 2 rozdzielają wykonanie od autoryzacji powtórki. ServerCall może renderować, zapisywać efemeryczny stan panelu, uzyskać grant pliku, otworzyć dokument i uruchomić job. Wiązanie LLM pozostaje dostępne wyłącznie dla Action.
- Organizacja uczestniczy w kontroli właściciela zadania, anulowaniu, odczycie stanu i roszczeniach HostCompletions. Job i jego zakończenie dziedziczą przypięcie kodu. Zakończenie nadal pochodzi z Core jako StreamCompletion z parametrem __host_completion.

## Trwałość i decyzje K12

- Migracja 234 tworzy dwie lokalne tabele bez kaskad przy odinstalowaniu. BEGIN IMMEDIATE obejmuje podniesienie progu, sprzątanie wpisów poza running, odczyt progu, kontrolę czasu klucza, limit i INSERT ON CONFLICT DO NOTHING RETURNING. Czas to pierwsze osiem bajtów big-endian zgodnie z W8. Okno przyjęcia wynosi 23 h wstecz i 5 min w przyszłość, retencja 24 h. Gdy zegar jest poniżej progu, licznik tentaflow_addon_clock_rollback_total i log pokazują odmowy.
- Przyjęto 1024 wiersze na użytkownika i addon, łącznie dla funkcji i organizacji. Spec nie podaje liczby. Pełna tabela nadal pozwala odczytać istniejący wpis. Core podnosi próg i sprząta wpisy przy rezerwacji, starcie węzła i co godzinę razem z wygasłymi stanami OAuth. Migracja 235 usuwa treść odpowiedzi po skasowaniu konta lub odinstalowaniu addonu. Wyzwalacze zmieniają też trwające rezerwacje na unknown, żeby spóźniony zapis nie odtworzył treści.
- Klucz unikalny obejmuje organizację, użytkownika, addon, nazwę funkcji i klucz przeglądarki. Atrybuty to SHA-256 argumentów, identyfikator logowania i dodatkowo hash paczki. Po zmianie paczki stary wynik nie jest wydawany nowemu kodowi. JWT wymaga jti. Przeglądarka z tokenem bez jti musi się ponownie zalogować. Karty z tym samym JWT mają wspólne logowanie. WebSocket sprawdza termin ważności tokenu przy zestawieniu połączenia. Sesja UI zachowuje jti. Baza nie przechowuje tokenu.
- Ponowienie done wymaga aktualnych praw oraz zgody tf_auth__ dla argumentów i stempla ponawiającego. Kod inny niż zero, brak eksportu i pułapka zamykają dostęp. running daje CallInProgress, failed i unknown nie uruchamiają mutacji drugi raz. Błąd dekodowania argumentów przez wrapper oznacza failed, niejednoznaczne zakończenie oznacza unknown. Po błędzie utrwalenia wyniku Core próbuje utrwalić unknown. Przy ciągłej awarii running blokuje duplikat aż do odtworzenia przy starcie węzła.
- Rozłączenie usuwa kolejkę bez odpowiedzi. Odmowa przed wejściem do eksportu zwalnia rezerwację. Jeśli usunięcie rezerwacji się nie uda, klucz pozostaje zablokowany. Po poprawnym zakończeniu eksportu Core zapisuje done również po wyparciu, rozłączeniu, zamknięciu panelu lub utracie praw. Dopiero potem sprawdza dostęp przed wydaniem wyniku. Odmowa dostarczenia daje Error z zachowaniem kodu przyczyny. Zmiana generacji nie zwraca wyniku nowemu panelowi.

## Przegląd ścieżek odmowy

- K9. Przyjęty deskryptor należy do statycznej paczki, więc po wyjściu z toru sprawdzana jest tożsamość tej samej paczki. Błędne odczyty DB, brak praw, utrata widoczności i niepasujący worker kończą wywołanie bez wydania wyniku. Nie ma ścieżki do funkcji na podstawie samego manifestu z DB. W czasie trwania eksportu nie ma blokady zatrzymującej aktualizację. Po powrocie kontrola generacji, panelu i praw chroni odbiorcę, a pula usuwa starego workera. Odebranie praw nie cofa zapisu gościa.
- K12. Brak rezerwacji przy zajętej bazie wyklucza start eksportu. Po zatwierdzeniu rezerwacji konkurent widzi running albo wynik końcowy. Przerwanie procesu pomiędzy zapisem addonu i zapisem wyniku w Core oznacza unknown przy następnym starcie. Po utracie odpowiedzi powtórzenie nie zmienia właściciela ani argumentów. Zwykła odmowa tf_auth__ kończy się zwolnieniem bufora, pułapka wycofuje instancję.
- K13 i K14. Przyjęcie, wyparcie, zdjęcie do pracy i odłączenie współdzielą blokadę torów. Wygaśnięcie przed startem nie zajmuje klucza. Rozliczenie przy odmowie i przy wykonaniu używa tego samego mechanizmu odpowiedzi. Otwarcia, akcje i RPC zachowują kolejność w panelu, a wyparcie nie przechodzi na drugą kartę. Zamknięcie karty nie anuluje już uruchomionego zadania w tle.

## Zmienione pliki W5

Poniżej tylko pliki dotknięte przez W5. Część zawiera również niezależne zmiany z innych pakietów.

- `tentaflow-core/src/addon/{mod.rs,bundled.rs,oauth_cleanup.rs,server_call.rs,server_call/idempotency.rs,ui_session.rs,ui_stream.rs,background/jobs.rs}`
- `tentaflow-core/src/addon/host_functions/{mod.rs,ui.rs,state.rs,files.rs,collab.rs,jobs.rs}`
- `tentaflow-core/src/dispatch/{ui_channel.rs,ui_lanes.rs}`
- `tentaflow-core/src/api/dashboard/{auth.rs,server.rs,ws_binary.rs}`
- `tentaflow-core/src/{bootstrap.rs,db/migrations.rs,db/repository.rs,services/metrics_export/mod.rs}`
- `tentaflow-core/assets/zabbix-template.xml`
- `tentaflow-sdk-spec/src/protocol/ui/walk.rs`
- `docs/robocze/addon-client-server/{SPEC.md,W5-WYNIK.md}`

## Weryfikacja w pierwszej rundzie

Polecenia przez kolejkę i `./scripts/build.sh`, po jednym, z `-j 4`. Filtr `--skip bus::` wyłącza moduł TentaBus. Do obszaru dołączono test logowania WebSocket i zgodności kluczy szablonu Zabbix.

Przed pierwszym uruchomieniem testów kompilator wykrył 8 błędów w kodzie testów. Poprawiono typy i wywołania po dodaniu organizacji.

```text
error[E0308]: mismatched types
error[E0277]: the trait bound `usize: rusqlite::types::FromSql` is not satisfied
error[E0061]: this method takes 5 arguments but 4 arguments were supplied (6 wystąpień)
```

Pierwszy wspólny przebieg `test -p tentaflow-core --lib` z filtrami `addon:: dispatch:: collab:: sync:: db::` trwał 3374,95 s. Wynik wyniósł 1315 zaliczonych, 2 błędy, 1 pominięty. Poniżej fragmenty wyjścia.

```text
db::migrations::tests::allowlist_guard_no_unaccounted_identity_integer
addon_idempotency.user_id (TEXT) match the identity-FK pattern but are on neither the migrated-to-text allowlist nor the intentionally-local-integer list. Add each to child_remaps() (and flip its schema to TEXT) or to intentionally_local_integers() with a WHY comment.

sync::runtime::tests::n3_autosave_retention_trims_source_and_replica
tentaflow-core/src/sync/runtime.rs:17045:13
assertion `left == right` failed
  left: 0
 right: 1000
```

- Dla migracji dopisano właściciela klucza do istniejącego wykazu kolumn tekstowych z uzasadnieniem. Test potwierdził wcześniej brak wpisu.
- Wspólny proces jest istotny dla drugiego błędu. Testy repozytorium i środowiska uruchamiają globalny SYNC_RUNTIME (OnceLock). Wtedy exec_for_addon publikuje zapis od razu przez publish_capture. Test retencji zakłada, że zapisy zaczekają na jawne drain_pending_captures_with. Weryfikację końcową podzielono na dwa procesy, bez zmian w sync ani ledgerze.
- Próba negatywna objęła 12 testów. W jednym przebiegu czasowo zmieniono po jednym warunku dla każdego testu, następnie odwrócono te edycje bez operacji Git. Wynik `0 passed; 12 failed`. Sprawdzone przyczyny to pominięcie odmowy tf_auth__, obniżenie progu po restarcie, przepuszczenie 1025. wiersza, akceptacja niezadeklarowanego handlera, pominięcie organizacji w HostCompletions i przy anulowaniu joba, blokada joba z ServerCall, zezwolenie RPC na wiązanie strumienia, błędne wyparcie, brak wygaśnięcia RPC, wspólne jti dla dwóch logowań i luka w numerach migracji (numery 234 i 235 nadano po przeniesieniu na nowszą gałąź główną, w czasie próby były to 230 i 231).

### Wynik pierwszej rundy po przywróceniu wszystkich zabezpieczeń

| Filtry testów biblioteki Core | Zaliczono | Błędy | Pominięto | Czas testów |
|---|---:|---:|---:|---:|
| `addon:: dispatch:: collab:: db:: template_item_keys_match_format_zabbix_keys ws_session_rejected_for_unknown_and_inactive_accounts --skip bus:: --skip sync::` | 879 | 0 | 1 | 1078,39 s |
| `sync:: --skip bus::` | 438 | 0 | 0 | 2344,75 s |

Porównanie nazw potwierdza dokładnie ten sam zbiór 1318 testów, bez nakładania się obu grup. W samych pięciu obszarach zaliczono 1315, z dodatkowymi dwoma testami 1317. Wszystkie 12 testów z próby negatywnej przeszło. Test retencji autosave przeszedł w procesie sync. Pozostaje zależność od wspólnego stanu testów przy uruchomieniu w jednym procesie.

Test integracyjny wykonuje moduł WASM z WAT przez wejście kanału UI, tor, pulę, import kontekstu i wyjście z korelacją. Dwie karty jednego logowania mają różne epoki i locale. Ponowienie odzyskuje pierwszy wynik albo dostaje odmowę tf_auth__. Osobno sprawdzono wycofanie zatwierdzenia po przyjęciu, cofnięcie ui, wyłączenie addonu, za mały bufor i pułapkę. Testy SQLite korzystają z dwóch połączeń, prawdziwego BEGIN IMMEDIATE i ponownego otwarcia bazy.

`check -p tentaflow --all-targets -j 4` zakończył się kodem 0 po 5 min 18 s. Biblioteka Core zgłosiła 40 ostrzeżeń poza zmianami W5. `git diff --check` bez błędów.

### Granice weryfikacji w pierwszej rundzie

- Pominięty przez repozytorium test `bundled_panels_pass_the_routing_checks` ma powód `needs the bundled addons built to wasm`. Skrypt budowania na macOS pominął addony C# `hello-dotnet` i `translator` z powodu niedostępnego demona Docker.
- Bez testu Notatek po W9, Playwright, urządzeń mobilnych i rzeczywistego kodu C#. Przegląd awarii zapisu po wykonaniu, rozłączenia w trakcie eksportu i zmiany paczki podczas tf_auth__ obejmował kod. Nie wymuszano tych trzech wyścigów na działającym RPC. Testy torów i cyklu życia obejmują rozłączenie, terminy i aktualizacje niezależnie od testu RPC.

## Runda 2

- JWT bez jti nie przechodzi walidacji. Otwarte połączenie zachowuje dostęp po upływie terminu JWT, o ile użytkownik nadal ma wymagane prawa. Odczyt członkostwa korzysta z puli odczytu. Drugi wywołujący w TentaBus sprawdza członkostwo przed zapisem, poza transakcją.
- Core oddziela wykonanie od dostarczenia odpowiedzi. Audyt zapisuje `server.call` lub `server.replay`, zasób `ui.<panel>.<funkcja>` i kod błędu przy niepowodzeniu. Logi pułapek zawierają etap, rodzaj i czas. Logi błędów bazy zawierają przyczynę. Argumenty, wyniki i tokeny nie trafiają do logów.
- Testy odbierały prawa podczas alokacji i podczas zapisu. Sprawdziły też zamknięcie panelu, błąd utrwalenia wyniku, pułapkę w dealloc, powrót po 2,2 s z blokującego wywołania WASI na desktopie, sprzątanie bez nowej mutacji i usuwanie treści. Nie uruchamiano urządzenia mobilnego.
- Dwie próby negatywne wykryły odpowiednio 8 i 9 celowo wprowadzonych błędów. Po każdej próbie przywrócono warunki ręcznie.
- Wspólny przebieg `addon:: dispatch:: collab:: db:: api::dashboard::auth:: api::dashboard::server::tests:: --skip sync:: --skip bus::` zakończył się po 1077,19 s. Zaliczone 886, bez błędów. Pominięto `bundled_panels_pass_the_routing_checks`, który wymaga zbudowania addonów WASM.
- Wyzwalacze migracji 235 działają też przy usuwaniu danych przez sync. Osobny przebieg `sync:: --skip bus::` zaliczył wszystkie 444 testy w 2355,77 s. Bez zmian w kodzie sync.
- `check -p tentaflow --all-targets -j 4` przeszedł w 5 min 10 s. Wszystkie 40 ostrzeżeń biblioteki Core pochodzi spoza plików W5. `git diff --check` bez błędów.
