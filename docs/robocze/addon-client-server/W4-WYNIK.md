# W4. Paczka i moduł klienta

Zakres obejmuje §3.4-§3.6, K9, K10 i serwerową część §4.1 specyfikacji w rewizji 27.
Nie zmieniałem numerów drutu, schematu, wektorów golden ani rewizji SDK. Nie tworzyłem commita.

## Co się zmieniło

- Build zapisuje pojedynczą sekcję własną `tentaflow.wire_rev` (u32 LE) w module pakietu.
  Rust ma katalog celu zależny od rewizji. Klucz publikacji C# w kontenerze uwzględnia rewizję,
  a build sprawdza wygenerowane `AddonWire.Rev` i kopiuje także `server_fns.cbor`.
  Stemplowanie usuwa wcześniejsze stemple i zapisuje wynik tylko po zmianie bajtów.
- Core sprawdza sekcję przed kompilacją modułu dla wykonawcy. Cache zawiera tylko sprawdzone
  moduły. Brak, duplikat i zła długość dają `missing`, inna wartość daje `mismatch`.
  Ten sam warunek obejmuje bloki flow. Poprawna rewizja nadal wymaga udanego linkowania,
  inicjalizacji i sprawdzenia wymaganych eksportów przy włączaniu.
- Walidator w `tentaflow-addon-wasm-check` korzysta ze wspólnych definicji ABI i ścisłych
  dekoderów deskryptorów z W6. Sprawdza dozwolone rozszerzenia, sygnatury, zbiory nazw,
  pamięć, tabelę, rozmiary i brak sekcji startowej klienta. Rozróżnia dozwolone importy
  i eksporty przed instrumentacją i po niej.
- Instrumentacja dodaje licznik i kontrole w miejscu, na wejściu funkcji oraz po
  `loop`, `if`, `else` i `end`. Uwzględnia wywołania i koszty zależne od długości
  rozszerzonej bez znaku. Przesuwa indeksy funkcji, zachowuje sekcje własne `tentaflow.*`
  i obsługuje brak sekcji importów lub globali. Instrumentuje wyłącznie bajty z binarki.
  Pierwsze użycie zapisuje zwalidowany wynik w `addon-derived/<sha256 źródła>/1/client.wasm`.
  Core wysyła bajty z pamięci procesu, więc podmiana pliku pochodnego nie wpływa na odpowiedź.
- Hash paczki uwzględnia trzy nazwane fragmenty także wtedy, gdy są puste.
  Wszystkie wbudowane addony WASM wymagają jednorazowego zatwierdzenia nowego hasha.
  Upload i materializacja z mesh odmawiają przyjęcia kodu klienta i funkcji serwera
  z kodem `client_code_bundled_only`.
- `addon::bundled::client_code_admitted(db, addon_id)` odczytuje identyfikator paczki,
  wersję i zatwierdzony hash w jednym zapytaniu. Dopuszczenie wymaga niepustej wartości
  równej hashowi lokalnej binarki. Tylko `Ok(Some(package))` oznacza zgodę.
  W5 może porównać `package.addon` z `server_bundle` skompilowanego modułu i wykonawcy.
  Metadana jest obecna jedynie dla zgodnego SHA-256 serwera z niepustym deskryptorem.
- Core uzupełnia powłokę o `client` lub `client_unavailable = NotAdmitted`
  przy przygotowaniu wiadomości dla odbiorcy, także w partii. Addon bez klienta nie dostaje
  żadnego z tych pól. Dane modułu pochodzą z osadzonego manifestu i deskryptorów.
- Strumień `AddonClientModuleRequest` wymaga sesji użytkownika z organizacją. Sprawdza widoczność jak
  przy otwieraniu panelu, stan runtime, generację, zatwierdzenie i SHA-256 wyniku.
  Zwraca porcje do 512 KiB. Ostatnia porcja ma `last = true` i kończy strumień.

## Decyzje i granice

- Usunąłem także `link_failure`. Po statycznej kontroli przed kompilacją błąd linkowania
  pochodzi już z modułu o prawidłowej rewizji. Nie ma powodu ponownie tworzyć instancji.
- W1 nie definiuje osobnego `ProtocolErrorCode::Unavailable`. Jedna odmowa w strumieniu
  używa istniejącego `AppUnavailable` z tekstem `Unavailable`.
- Drugi przebieg Cargo z flagami linkera klienta i emitowanie elementów deskryptora w crate
  addonu należą do W6. Ustawianie 20 mln paliwa na odcinek należy do hosta W8.
  W5 wykonuje ponowne kontrole przy RPC. Obsługa deklaracji `Handler::Client` pozostaje
  po stronie W8 zgodnie z §10. W4 nie włącza takiego handlera w żadnym addonie.

## Pliki zmienione w zakresie W4

- `Cargo.toml`, `Cargo.lock`, `tentaflow-core/Cargo.toml`, `tentaflow-core/build.rs`.
- `tentaflow-core/addon-wasm-check/{Cargo.toml,src/lib.rs,src/fuel.rs,tests/abi.rs,tests/client.wat}`.
- `tentaflow-core/src/addon/{mod.rs,bundled.rs,lifecycle.rs,ui_session.rs,host_functions/ui.rs,runtime/runtime_wasmi.rs,runtime/runtime_wasmtime.rs}`.
- `tentaflow-core/src/dispatch/{mod.rs,addon_client.rs,ui_channel.rs}`.
- `tentaflow-core/addon-sdk/sdk/src/lib.rs`, `tentaflow-core/addons/{phone,go2}/src/lib.rs`.
- `tentaflow-sdk-spec/src/lib.rs`, `tentaflow-sdk-gen/src/gen_csharp.rs`,
  `tentaflow-sdk-dotnet/TentaFlow.Sdk/{AddonRuntime.cs,Components.g.cs}`.
- `tentaflow-core/tests/{addon_dotnet_e2e.rs,e2e_smoke_cbor_test.rs}`.
- `CLAUDE.md`, `docs/ADDON_BINARY_PROTOCOL_v1.md`, `tentaflow-core/ADDON_ARCHITECTURE.md`,
  `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`, ten raport.

## Weryfikacja przed przeglądem

- `./scripts/build.sh check -p tentaflow-core --tests -j 6` zakończył się kodem 0.
  Kompilację i testy uruchomiłem przez wspólną kolejkę.
- `python3.12 scripts/check-cargo-workspace.py` potwierdził 72 pakiety.
  `scripts/check-wasm-size.sh` potwierdził 1481 KB z limitu 1536 KB oraz 408 KB z limitu
  420 KB po gzip dla `wasm_glue_bg.wasm`. Ten pomiar nie obejmuje przyszłych klientów addonów.
- `git diff --check` dla zmienionych śledzonych plików W4 nie wykazał błędów.
- `tentaflow-addon-wasm-check` przeszedł 4 testy kontraktów. Obejmują statyczną rewizję,
  deskryptor serwera, zabronione eksporty oraz wykonanie modułu z paliwem w wasmi.
- Zbiorcze `test -p tentaflow-core -j 6 --lib -- addon::bundled addon::lifecycle wire_rev dispatch::`
  zakończyło się wynikiem 201 zaliczonych, 0 błędów, 0 ignorowanych, 2342 poza filtrem.
  Testy objęły odmowę dla uploadu i mesh, porównanie hashy na danych pomocniczych,
  odmowę przed startem i przy błędzie linkowania oraz granice porcji i koniec strumienia.
  Początkowy test strumienia zaczynał od gotowych bajtów. Nie wywoływał `panel_client`
  ani `client_module` i nie sprawdzał utraty zatwierdzenia. Pełny przebieg od powłoki po przeglądarkę
  wymaga addonu z klientem i hosta W8.
- Docker nie odpowiadał, Colima była wyłączona. Build pominął HelloDotnet i Translator.
  Nie wykonałem E2E nowej publikacji C#. Dodatkowa próba na archiwalnych plikach P0 potwierdziła
  stemplowanie i walidację obu modułów C#. Walidator odrzucił klienta benchmarkowego P0
  z eksportem `tf_cli__bench_copy` bez wpisu w deskryptorze. Usunąłem pomocniczą próbę.

## Pierwsza runda przeglądu

- Dodałem test odmowy nieznanego importu, SIMD i sekcji `start`. Każdy z trzech
  modułów przechodzi ogólną walidację WASM przed kontrolą ograniczeń klienta.
- Odczyt instancji, przygotowanie powłoki i pobranie modułu przyjmują wycinek pakietów.
  W produkcji pochodzi on z lokalnej binarki. Testy korzystają z SQLite w pamięci,
  własnego katalogu wynikowego i wspólnego modułu `tests/client.wat`.
- Tylko rozpoznany pakiet z `client.wasm` może dostać `NotAdmitted`. Brak rozpoznanej
  paczki, błąd odczytu instancji i sama obecność funkcji serwera pozostawiają oba pola puste.
  W każdym z tych przypadków Core odmawia wydania modułu.
- Build wywołuje `instrument_fuel`, więc także przekroczenie 2 MiB po instrumentacji
  przerywa budowę. W procesie Core wynik pierwszej instrumentacji pozostaje w pamięci pakietu.
- Gdy bajty wykonawcy różnią się od wbudowanego serwera z deskryptorem, walidacja wykonawcy
  nadal sprawdza rewizję, poprawność WASM i importy. Pomija wiązanie eksportów RPC i zwraca
  `server_bundle = None`. Dotyczy to także modułu, który zachował nazwy i sygnatury funkcji.
  Walidacja paczki przy przyjęciu nadal wymaga dokładnej zgodności z deskryptorem.
- Generacja kodu pochodzi ze skompilowanego modułu i zostaje przy wykonawcy także po zmianie
  użytkownika lub przejściu do pracy w tle. Powłoka z zadania lub `render_to` nie wymaga
  stempla UI. Usunąłem nieużywaną kopię danych klienta z `PanelOwnership`.
- Obsługa żądania pobrania odmawia sesji bez organizacji. Test ponawia to samo żądanie
  po wycofaniu zatwierdzenia, gdy zwalidowane bajty są już w pamięci.

### Wyniki po poprawkach

- Walidator zaliczył 5 testów. Core zaliczył 255 testów, 0 błędów, 0 ignorowanych,
  2290 poza filtrem. Filtry obejmowały `addon::bundled addon::lifecycle wire_rev dispatch:: unstamped_shell addon::ui_session`.
  Test powłoki odczytał 8 MiB z binarki mimo 64 MiB w `manifest_json`. Przy pustym hashu
  odbiorca dostał `NotAdmitted`, a pakiet wyłącznie z funkcjami serwera nie dostał żadnego pola.
- Podczas równoległych edycji dwukrotnie zniknęły zmiany W4 z `addon/mod.rs`.
  Przywróciłem tylko własne fragmenty. Końcowy `check -p tentaflow-core --tests -j 6`
  zakończył się kodem 0. Kontrola 72 pakietów workspace i `git diff --check` przeszły.
- Końcowy `scripts/check-wasm-size.sh` zgłosił przekroczenie limitu gzip kodeka przeglądarki.
  `wasm_glue_bg.wasm` ma 1500/1536 KB przed kompresją i 422/420 KB po gzip.
  Wcześniejszy pomiar tej rundy wynosił 1481 i 408 KB. Zgłosiłem wynik do koordynacji.
  Nie zmieniałem kodeka ani limitów. Ten pomiar nie dotyczy `client.wasm`.
- W czasie weryfikacji żaden manifest wbudowanego addonu nie deklarował `[client]`.
  Testy wykonują instrumentację i dostarczenie na module testowym. Docker nadal był niedostępny.
