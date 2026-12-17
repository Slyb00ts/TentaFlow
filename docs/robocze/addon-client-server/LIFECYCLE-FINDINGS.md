# Cykl życia instancji addonu i replikacja mesh - backlog defektów (2026-12-16)

Status: backlog dla osobnego, przyszłego projektu. Bez zmian w kodzie. Defekty potwierdzone przez
Astrę w przeglądach 19-24 specyfikacji `SPEC.md` (kod klienta i funkcje serwera), wyjęte z niej
decyzją PM po przeglądzie 24: to przeprojektowanie istniejącego modelu aktualizacji i replikacji
addonów, a nie podziału klient/serwer. Do etapu C kod klienta istnieje wyłącznie w addonach
wbudowanych w lokalną binarkę (Q9, `SPEC.md` K9), więc żaden z poniższych punktów nie blokuje tamtej
specyfikacji.

Oznaczenia w kolumnie "Dziś":

- **istniejący** - błąd dzisiejszego kodu, występuje bez żadnej zmiany ze `SPEC.md`;
- **projekt** - luka, którą ujawniły kolejne próby objęcia K9 paczek z mesh i uploadu; dziś nie
  szkodzi, ale każde rozszerzenie zatwierdzania lub kodu klienta na te drogi musi ją rozwiązać.

Numery linii według drzewa z 2026-12-16; przed pracą sprawdzić ponownie.

## 1. Manifest instancji i reguły sieciowe

| # | Defekt | Miejsce | Scenariusz | Dziś |
|---|---|---|---|---|
| L1 | `${port}` podstawiany jako TEKST, odczyt jako liczba z cichym 443; `as u16` zawęża bez kontroli (65 536 → 0), walidator sprawdza tylko zero | `addon/lifecycle.rs:750-752` (podstawienie `toml::Value::String`), `3013` (`as_integer().unwrap_or(443) as u16`), `2759` | przykład hipotetyczny: paczka z `port = "${port}"` i konfiguracją `8080` dostaje regułę na 443, `http.request` do 8080 jest odrzucany; prawdziwy Go2 ma `host = "${ip}"` i stały `port = 9991` (`addons/go2/manifest.toml:48-49`), więc dziś go to nie dotyka | istniejący |
| L2 | Jeden `parse_manifest_toml` dla szablonu paczki i manifestu instancji; ścisły parser portu odrzuciłby szablon przed podstawieniem | `lifecycle.rs:75`, `137`, `1645`, `2404`, `2479` | naprawa L1 samym zaostrzeniem parsera blokuje upload i instalację każdej paczki z `"${port}"` | projekt |
| L3 | Reguły sieciowe przy materializacji z mesh wpisywane przez `INSERT OR IGNORE`, więc zmieniony cel istniejącej reguły nie trafia do tabeli. Lokalne `upgrade_core` uzgadnia reguły przez `sync_network_rules` (`lifecycle.rs:2331`) i tego błędu nie ma | `lifecycle.rs:1146-1182` | aktualizacja paczki na węźle A zmienia host albo port reguły; węzeł B po materializacji trzyma stary cel, `http.request` porównuje cały cel (`host_functions/http.rs:596-608`) i odmawia | istniejący (tylko droga mesh) |
| L4 | Zmiana niesekretnej konfiguracji z mesh nie odświeża manifestu ani reguł instancji; odbiornik tylko unieważnia cache wektorów | `db/repository.rs:19210-19234`, `sync/runtime.rs:3210-3219`, `3370-3382` | zmiana `ip` Go2 na węźle A: węzeł B dalej używa starego hosta. Restart czyta utrwalony `manifest_json`, więc dziś po restarcie nic się nie rozjeżdża; ponowne wyprowadzenie manifestu przy starcie było elementem projektu | istniejący (brak odświeżenia), projekt (rozjazd po restarcie) |
| L5 | Brak uzgodnienia reguł przy rejestracjach bez zdarzenia konfiguracji: start biegnie przed podłączeniem odbiornika sync, aktualizacja paczki zmienia cel bez zmiany konfiguracji | `bootstrap.rs:511-530`, `handlers_addon_lifecycle.rs:2243-2245` | węzeł B odebrał zmianę IP przed aktualizacją TentaFlow; problem powstaje dopiero, gdy start zacznie wyprowadzać manifest z paczki zamiast czytać utrwalony `manifest_json` | projekt |
| L6 | Port nie jest walidowany przed zapisem konfiguracji (sprawdzany jest tylko typ `host`), zapis następuje przed rebind | `lifecycle.rs:582-589`, `handlers_addon_lifecycle.rs:1469` | administrator zapisuje `port = 70000` albo tekst; błąd może nie wyjść nawet przy starcie, bo parser po cichu przyjmuje 443 (L1) | istniejący |
| L7 | Instalacja i ponowne wyprowadzenie biorą różne zbiory wejść: `instance_placeholder_config` całą niesekretną konfigurację, instalacja to, co podał formularz | `lifecycle.rs:2444-2452`, `168-215` | klucz spoza parametrów połączenia zmienia wynik przekształcenia tylko na jednej ścieżce | istniejący |
| L8 | Polityka administratora (automatyczne zatwierdzenie hosta z listy) zależy od zdarzenia, a zbiory operacji sync są per przebieg | `lifecycle.rs:2513-2531`, `sync/runtime.rs:3105-3116` | przebieg 1 przynosi paczkę z nową regułą zależną od brakującego `${port}`, przebieg 2 sam parametr; potraktowany jak zmiana konfiguracji, rebind zatwierdza nową deklarację paczki z listy hostów | projekt |

## 2. Aktualizacja, rollback, usługi

| # | Defekt | Miejsce | Scenariusz | Dziś |
|---|---|---|---|---|
| L9 | Reconcile z mesh nie restartuje usługi: wyrejestrowuje runtime, zatrzymuje instancje i kończy na rejestracji bez `start_addon`; tylko lokalna instalacja startuje usługę jawnie | `addon/mod.rs:1974-1979`, `2355-2363`, `2054-2065`; lokalnie `2420-2426` | Go2 działa na B, A aktualizuje paczkę, B zamienia runtime z sukcesem, a cykl 100 ms (`addons/go2/manifest.toml:26-32`) stoi | istniejący |
| L10 | Rebind restartuje tylko usługę, która już działała | `addon/mod.rs:2578-2602` (`was_running`) | instancja nie wystartowała z powodu brakującej wartości placeholdera; po uzupełnieniu konfiguracji dalej stoi do restartu procesu | istniejący |
| L11 | Rollback nieudanej aktualizacji rejestruje narzędzia i bloki, ale wraca przed restartem usługi; `register_addon_runtime` usług nie uruchamia | `addon/mod.rs:2517-2545` | nieudana aktualizacja Go2 kończy się rollbackiem i zatrzymanym robotem | istniejący |
| L12 | Wyprowadzenie docelowego manifestu (i wykrycie brakującego placeholdera) następuje po zatrzymaniu starej instancji | `addon/mod.rs:2500-2512`, `lifecycle.rs:2420-2424` | aktualizacja dodaje wymagany placeholder bez wartości: stara instancja jest zatrzymana, zanim wiadomo, że nowej nie da się zbudować | istniejący |
| L13 | Żądanie aktualizacji nie niesie konfiguracji, a zwykły zapis przyjmuje tylko pola bieżącego schematu; odpowiedź ma tylko `ok` i `error` | `tentaflow-protocol/src/message_body.rs:6182-6185`, `6188-6191` | nowa wersja paczki wymaga parametru, którego nie da się podać przed aktualizacją | istniejący |
| L14 | Parametry konfiguracji zapisywane każdy we własnej transakcji, po zatwierdzeniu wersji i manifestu i po rejestracji | `lifecycle.rs:2270-2295`, `2331-2334`, `addon/mod.rs:2532-2537`, `db/repository.rs:19190-19236` | błąd zapisu parametru: runtime działa na wejściach, których nie ma w DB, start ponownie wczytujący manifest (`addon/mod.rs:3136-3137`) zawodzi, restart tego nie naprawia | projekt (dziś parametrów w aktualizacji nie ma, L13) |
| L15 | Ponowienie tej samej wersji i hasha zwraca `Ok(())` bez działania | `addon/mod.rs:2462-2480` | po nieudanej rejestracji nowej wersji ponowienie "Aktualizuj" niczego nie naprawia | istniejący |
| L16 | `upgrade_core` może zawieść PO `COMMIT` (metadane, umiejętności, przestrzenie wektorowe, rejestracja przepływów) | `lifecycle.rs:2333-2365` | DB na nowej wersji, część stanu pochodnego na starej, runtime niezarejestrowany | istniejący |
| L17 | Rollback po nieodwracalnej migracji SQL addonu | `addons/go2/migrations/0005_drop_tick_count.sql` (`ALTER TABLE robot DROP COLUMN tick_count`) | aktualizacja Go2 stosuje migrację 0005 (`lifecycle.rs:2247`), a późniejszy krok tej samej aktualizacji zawodzi przed zatwierdzeniem wersji: DB addonu ma już schemat bez kolumny, a wersja i kod zostają stare. Błąd rejestracji po udanym `upgrade_core` nie robi rollbacku, tylko się propaguje (`addon/mod.rs:2532-2536`) | istniejący |
| L18 | `start_addon` tworzy nową instancję, `spawn_service_tick_loop` nową pętlę; brak idempotencji per generacja, a auto-start biegnie także przy starcie | `addon/mod.rs:3175`, `3571`, `bootstrap.rs:615`; lock nie-reentrantny `3122-3128` | dwa wywołania startu tej samej generacji dają dwie pętle cyklu | projekt (ujawnia się przy naprawie L9-L11) |
| L19 | Wyłączenie i odinstalowanie nie mogą zależeć od kompletnego manifestu docelowego | `addon/mod.rs:2267-2275` (dziś nie wymaga) | każda naprawa L12 musi zostawić odinstalowanie niekompletnej instancji | projekt |

## 3. Replikacja mesh i katalog paczek

| # | Defekt | Miejsce | Scenariusz | Dziś |
|---|---|---|---|---|
| L20 | Materializator sync nadpisuje `package_id`, `package_version` i `manifest_json` AKTYWNEGO wiersza, zatwierdza, oznacza operację jako zastosowaną i dopiero potem robi reconcile | `sync/core_materializer.rs:654-672`, `406-411`, `sync/runtime.rs:3194-3219`, `3366-3376` | odmowa przy reconcile zostawia aktywny wiersz na nowej paczce; nowe wykonawcy z puli czytają manifest od nowa (`addon/mod.rs:2877-2880`), po restarcie nic trwale nie wskazuje poprzedniej wersji | istniejący |
| L21 | `installed_bundle_hash` nie jest replikowany, domyślnie pusty; upload i odbiornik mesh zapisują pusty hash, a bramka wykonania przepuszcza pusty zatwierdzony hash | `sync/core_materializer.rs:654-702`, `db/migrations.rs:7970-7974`, `lifecycle.rs:930-938`, `1668-1680`, `addon/mod.rs:5213-5237` | instancja z mesh uruchamia paczkę bez lokalnej akceptacji jej treści | istniejący |
| L22 | Jeden katalog na (`package_id`, `version`) bez hasha: dwie treści tej samej wersji dzielą katalog i nadpisują się w miejscu | `addon/bundled.rs:409-411` (`package_dir`), `227-248` | addon wbudowany zmieniony bez podbicia wersji i paczka z mesh tej samej wersji walczą o jeden katalog; działająca instancja traci pliki | istniejący |
| L23 | Materializacja addonu wbudowanego nie usuwa plików, których nowa wersja już nie ma | `addon/bundled.rs:227-248`, `339-349` | migracja albo przepływ usunięty z paczki zostaje w katalogu | istniejący |
| L24 | Zmiana `admin_only` i reseed emitują pełny `Insert` wiersza `addons` (kolumny `ADDON_INSTANCE_SYNC_COLS` bez hasha, `db/repository.rs:19081-19085`; pola `7495-7535`) - istniejący. Brak kontraktu nadawcy dla kolumn stanu docelowego (`target_*`) - projekt | `db/repository.rs:19081-19085`, `7495-7535` | węzeł odbiorca dostaje ponownie manifest i wersję przy zmianie jednej flagi; po dodaniu stanu docelowego taki `Insert` nadpisałby go starymi polami | istniejący (pełny `Insert`), projekt (`target_*`) |
| L25 | Parametry aktualizacji docierają do odbiorcy jako zwykła zmiana konfiguracji PRZED paczką | `sync/runtime.rs:3105-3116`, `3210-3219` | odbiorca stosuje parametr nowej wersji do starej paczki albo zatwierdza regułę polityką konfiguracji (L8) | projekt |
| L26 | Pełny reconcile traktuje brak wiersza instancji jak odinstalowanie; odbiornik konfiguracji, który by go wywoływał, musi pominąć instancję jeszcze nieobecną | `addon/mod.rs:1853-1865` | konfiguracja dociera przed pierwszym wierszem instancji; dziś odbiornik konfiguracji tylko unieważnia cache wektorów (`sync/runtime.rs:3378-3382`), więc problem powstaje dopiero, gdy zacznie uruchamiać reconcile instancji | projekt |
| L27 | `__node_status/` replikowany przez `addon_config` | `addon/native_apps.rs:52-71` | odbiornik reagujący na każdą zmianę konfiguracji wywołałby zamianę runtime przy zapisie statusu | projekt |

## 4. Odczyty `manifest_json` poza runtime

| # | Defekt | Miejsce | Scenariusz | Dziś |
|---|---|---|---|---|
| L28 | Uprawnienia, scheduler i walidacja dashboardu czytają replikowany `manifest_json` zamiast manifestu z zatwierdzonej paczki | `addon/permissions.rs:658-694`, `scheduler/mod.rs:138`, `212`, `516`, `dispatch/{handlers.rs,app_gate.rs,code_studio.rs,vision_import.rs}`; start: `addon/mod.rs:3312`, `3369`, `3449` | replikowany `manifest_json` z innym katalogiem uprawnień albo narzędzi zmienia decyzje węzła, który tej treści nie zatwierdził | istniejący |

## 5. Kierunki rozważone w przeglądach (do oceny w nowym projekcie, nie decyzje)

- Dwa parsery: `validate_package_template` (port: liczba 1-65535 albo dokładnie zadeklarowany
  `"${param}"`) i `parse_instance_manifest` (port: liczba 1-65535 sprawdzana w `i64` przed `u16`) -
  L1, L2, L6.
- Uzgodnienie reguł jako warunek każdej rejestracji z wyprowadzonego manifestu, niezmieniony cel
  zachowuje zatwierdzenie, polityka administratora zależna od przyczyny - L3-L5, L8. Algorytm
  zachowania zatwierdzeń już istnieje (`lifecycle.rs:5003-5106`).
- Stan aktywny oddzielony od docelowego (`target_package_*`, docelowe parametry), promocja w jednej
  transakcji po sprawdzeniu, przyczyna z różnicy stanów - L8, L12-L16, L20, L25. Przegląd 24 pokazał,
  że bez katalogu per hash (L22), kontraktu nadawcy (L24) i odczytów manifestu z paczki (L28) ten
  kierunek nie jest domknięty.
- Start usługi po każdej udanej rejestracji włączonej instancji, po zwolnieniu `addon_op_lock`,
  idempotentnie per generacja - L9-L11, L18.
- Rollback a migracje: albo migracje addonu odwracalne z kontrolą przed aktualizacją, albo kopia
  bazy addonu przed migracją - L17.
