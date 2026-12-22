# Notatki N3 - wyniki E2E (P8)

Data: 2026-12-10. Kod: upstream `4a7d00759` z poprawkami review UI oraz poprawkami B4 (menu
`select` z `{id}`), B5 (timer palety), B6 (`DEFAULT_FUEL_LIMIT` 1 G, prefiks 240 znaków listy)
i ABI SQL w CBOR. Binarka `release-fast` z 18:20 (`./scripts/build.sh --profile release-fast -j 4`,
EXIT 0). W tym buildzie przebudowały się WASM-y `notes`, `contacts`, `go2`, `tentavision`
(17:55-17:56). Addony C# `hello-dotnet` i `translator` są pomijane przez build.rs także we
wcześniejszych buildach: `dotnet publish` kończy się NU1101 (brak pakietu
`runtime.osx-arm64.Microsoft.DotNet.ILCompiler.LLVM` w źródłach NuGet), więc ich ścieżka CBOR
nie została tu sprawdzona.
Przeglądarka: Playwright Chromium (budżety: kanał chromium z GPU, ANGLE Metal, Apple M1),
język UI angielski.

## Podsumowanie kryteriów

Stan końcowy (po poprawkach z review P9): binarka `release-fast` z 22:26, WASM `notes` 21:37,
`tentavision` 21:26. Każda specyfikacja uruchomiona raz, `--workers=1`, jeden serwer.

| Kryterium | Wynik | Spec / dowód |
|-----------|-------|--------------|
| C.1 Budżety A.11 | ZALICZONE (run6: wszystkie budżety czasowe w normie; `local_ui` p95 72 ms = baza 56 + 16, 0 ramek addonu, 0 HTTP) | `addon-action-budget`, `budzety-run6.json` |
| C.2 Kolekcje per użytkownik | ZALICZONE | `notes-workspace` test 1 |
| C.3 Foldery | ZALICZONE (nowy, podfolder, zmiana nazwy z odmową pustej nazwy, przeniesienie bez cyklu, notatka w folderze, liczniki, usunięcie wg D7) | `notes-folders-trash` test 2 |
| C.4 Tagi | ZALICZONE (`#tag`, jawny tag, filtr lokalny, znikanie, zmiana nazwy jako zadanie z postępem) | `notes-folders-trash` testy 3, 4 |
| C.5 Kosz | ZALICZONE | `notes-folders-trash` test 1 |
| C.6 Wiki-linki | ZALICZONE (w tym utworzenie notatki z brakującego linku) | `notes-wikilinks-fts` test 1 |
| C.7 FTS | ZALICZONE | `notes-wikilinks-fts` test 2 |
| C.8 Tryby | ZALICZONE (ostatnio na binarce 20:33, przed P9) | `addon-ordering` test 3 |
| C.9 Paleta | ZALICZONE (sekcja lokalna p95 0,1 ms od input do DOM, pełnotekstowa p95 124 ms, wybór trafienia otwiera notatkę) | `notes-workspace` test 3 |
| C.10 Regresje | ZALICZONE: po P9 `addon-local-ui` 3/3, `sidebar-collapse` 1/1, `sdk-showcase-components` 6/6 (inline `tf-menu`); wcześniej `addon-ordering` 5/5 + 1, `addon-workspace`, `addon-collections`, `addon-hard-limit`; prywatność: 0 trafień we wszystkich przebiegach budżetu | patrz niżej |

Run6 (binarka 22:26), p95 w ms: open_app zimne 155,2 / ciepłe 47,4; open_from_list 31,7;
switch_tab ciepłe 30,1 / zimne 30,2; quick_filter 2,6; fts_search 15,0; save_content 327,0
(wszystkie wiersze zapisane); open_app 10k zimne 335,6 / ciepłe 42,2; fts_search 10k 13,4.

Smoke `tentavision` po P9 (helpery SQL z SDK): instalacja i włączenie bez błędów konsoli
i bez ostrzeżeń SQL/addonu.

Wcześniejsze przebiegi (historia, poniżej) pozostają jako dowód przebiegu prac.

## N3a - kontrola końcowa (2026-12-11)

Binarka `release-fast` z 07:42 (WASM `notes` 07:30): `open_note` wysyła edytor osobno przed
panelem kontekstu, jeden odczyt SQL panelu, "Zapisano" zaraz po commit; aktualizacje w miejscu
Box/Callout/Select/TagInput, `field-sizing` w `tf-textarea`; `exec_for_addon` w transakcji
IMMEDIATE. Każda specyfikacja raz (budżet dwa razy), `--workers=1`, jeden serwer, bez
`DYLD_LIBRARY_PATH` (binarka ładuje biblioteki przez rpath).

### Budżety N3a (p95 w ms, dwa przebiegi)

| Akcja | limit | run7 | run8 | p50 run7 / run8 | max run7 / run8 | wynik |
|-------|-------|------|------|-----------------|-----------------|-------|
| open_from_list | 20 | 20,3 | 19,7 | 18,3 / 18,4 | 25,1 / 23,3 | NIE (run7 o 0,3 ms ponad) |
| switch_tab (ciepłe) | 20 | 20,1 | 20,1 | 18,4 / 18,3 | 20,9 / 20,8 | NIE (o 0,1 ms ponad w obu) |
| switch_tab (zimne) | 150 | 19,4 | 18,7 | 18,6 / 17,6 | - | TAK |
| fts_search | 20 | 12,5 | 12,1 | 10,5 / 10,3 | 16,3 / 12,5 | TAK |
| fts_search 10k | 200 | 12,0 | 11,3 | 10,3 / 10,2 | - | TAK |
| save_roundtrip | 16 | 11,9 | 16,9 | 10,6 / 10,6 | 11,9 / 16,9 | NIE w run8 (jedna próbka z 15; p95 = max) |
| save_content | 600 | 316,9 | 321,8 | 313,4 / 313,6 | - | TAK |
| quick_filter | 30 | 2,2 | 2,3 | 1,9 / 1,9 | - | TAK |
| open_app zimne / ciepłe | 800 / 300 | 135,7 / 41,6 | 135,5 / 35,1 | - | - | TAK (pomiar) |
| open_app 10k zimne / ciepłe | 800 / 300 | 325,1 / 35,7 | 330,9 / 35,7 | - | - | TAK (pomiar) |

`local_ui` (90 interakcji): Event Timing p95 56 ms = baza 56 ms (margines 8 ms), 0 ramek addonu,
0 HTTP w obu przebiegach - TAK. Prywatność: 0 trafień w konsoli i logu serwera. Wszystkie
zapisy `save_content` zgodne z bazą.

Mediana open/switch to ok. 18,3 ms; p95 leży na samym limicie 20 ms, a przekroczenia wynoszą
0,1-0,3 ms. `save_roundtrip` w run8 przekracza limit jedną próbką 16,9 ms przy p50 10,6 ms.

### Specyfikacje

| Spec | Wynik |
|------|-------|
| `notes-workspace` | 3/3 (paleta: lokalna p95 0,1 ms, pełnotekstowa p95 123,6 ms) |
| `notes-folders-trash` | 4/4 |
| `notes-wikilinks-fts` | 2/2 |
| `addon-ordering` | 3/4 - "node restart": brak toastu "not sent" |

Logi serwera wszystkich przebiegów: brak `draft expiry failed` i `database is locked`.

### `addon-ordering` "node restart" - przyczyna

Przyczyna leży w naszej (niezacommitowanej) zmianie N3/P9, nie w innej sesji. W
`tentaflow-core/www/js/modules/addon-app.js` (zmieniony w drzewie roboczym, `git diff HEAD`)
`sendHandlerAction` przy braku połączenia lub oczekiwaniu na shell zapisuje akcję z
debounce do `s.heldActions` i wysyła ją po ponownym otwarciu panelu ("debounced save held
across a resync" z P9). Toast `addon.action_not_sent` pokazuje tylko `sendAction`, do którego
taka akcja już nie trafia. Zmiana tytułu jest akcją z debounce, więc po zabiciu węzła nie ma
toastu, a po powrocie tytuł zostanie zapisany - co przeczy też dalszemu sprawdzeniu testu
("the unsent title must not appear as saved"). To konflikt kontraktu: test opisuje stary
model (edycja bez połączenia jest odrzucana z komunikatem), P9 - nowy (edycja jest
wstrzymywana i dosyłana). Potrzebna decyzja, który obowiązuje; testu nie zmieniano.
Właściciel wybrał wstrzymanie z toastem `addon.edit_held`; test przepisano (koordynator).

### Zamknięcie N3a (run9, 2026-12-11)

Binarka `release-fast` z 08:49 (`-j 4`, przed buildem brak procesów `rustc`), WASM `notes`
08:43, nowszy od ostatniej zmiany źródeł `notes` (08:01). W `addon-action-budget.spec.js`
`ITER.save_content` podniesiono z 15 do 40 (z tej pętli pochodzą próbki `save_roundtrip`);
limity bez zmian.

**Wynik: blokada. Żaden budżet N3a nie został zmierzony.** Każde kliknięcie elementu wewnątrz
slotu `ws-note-body` (edytor notatki) kończy się przekroczeniem czasu testu: Playwright widzi
element jako widoczny, aktywny i stabilny, ale w punkcie kliknięcia trafienie odbiera inny
element - sam `div.tf-inspector__body[data-slot-id="ws-note-body"]`, `tf-inspector__header`,
`ws-stage-col` albo sąsiedni panel `div.tf-split__pane[data-slot-id="ws-status"]`. Element
docelowy nie dostaje kliknięcia przez cały timeout (setki ponowień).

| Spec | Wynik | Zablokowany element (linia) |
|------|-------|-----------------------------|
| `addon-action-budget` run9 | 0/1, timeout 20 min | `note-content` textarea (537), pierwsza iteracja zapisu: baza instancji `notes-24a25f68` ma 0 zapisanych dopisków `z<k>`; JSON nie powstał |
| `addon-action-budget` run10 | nie uruchomiono | ta sama deterministyczna blokada w k=0; ponowienie zabrałoby 20 min bez nowej informacji |
| `addon-ordering` | 3/4 | "node restart": `note-title` textarea (871); przypadek 2 (konflikt nieaktualnego zapisu: `ws-conflict` widoczny, po `ws-conflict-overwrite` znika) - TAK |
| `notes-workspace` | 0/3 | `btn-share-open` (183), `note-content` textarea (341, 400) |
| `notes-folders-trash` | 3/4 | `ws-ed-restore` (182); drzewo folderów, tagi, zmiana nazwy tagu - TAK |
| `notes-wikilinks-fts` | 0/2 | `btn-share-open` (134), `ws-ed-trash` |

Przechodzą wyłącznie przypadki, które w edytorze używają `fill` (bez testu trafienia) lub nie
klikają w edytor. W run7/run8 te same testy, z tymi samymi selektorami, przechodziły; zmiana
przyszła z nowym układem (`ws-note-body`, `ws-editor` poziom głębiej) albo z drzewem roboczym
`www`. Kandydat (hipoteza, niezweryfikowana - bez pętli diagnostycznej): niezacommitowane
`field-sizing: content` dla `tf-textarea[autogrow]` (`www/css/controls.css`,
`components/tf-textarea.js`) - textarea z `field-sizing: content` dopasowuje do treści także
szerokość, więc wiersz edytora może wyjść poza obcinający `tf-inspector__body`
(`overflow-y: auto`) i punkt kliknięcia trafia w przodka lub sąsiedni panel. Blokada przycisków
(`btn-share-open`, `ws-ed-restore`, `ws-ed-trash`) wskazuje, że przesunięty/obcięty jest cały
obszar zawartości `ws-note-body`, nie tylko pola tekstowe. Dla użytkownika oznacza to, że
przycisków i pól edytora nie da się kliknąć (przynajmniej w oknie 1440x1000 i 1280x720).

Logi serwera wszystkich pięciu przebiegów: 0 `draft expiry failed`, 0 `database is locked`,
0 `panicked`. Po przebiegach brak procesów `tentaflow` i przeglądarki testowej.


### Przyczyna blokady i poprawka (run10, 2026-12-11)

**Przyczyna (zmierzona w przeglądarce, nie hipoteza).** Nowy pionowy Split `ws-note-split`
(slot `ws-conflict-slot` nad `ws-editor`) stoi w `tf-inspector__body`, czyli w rodzicu
blokowym, który nie nadaje mu wysokości. Panel wtórny Splitu miał `flex: 1 1 0`
(`www/css/controls.css`); w kolumnie flex o wysokości wyznaczanej przez treść zerowa podstawa
daje panelowi 0 px, więc cały Split miał 0 px. Zmierzone `getBoundingClientRect` przy 1280x720:
`ws-note-split` i `ws-editor` 483x0, `tf-inspector__body` 515x32, a `ws-ed` (edytor) 483x535
wylewa się poza panel. `overflow: auto` panelu obcina tę treść dla trafień (`elementFromPoint`
w środku textarea tytułu i treści zwracał `ws-stage-col`), a rysowanie poza obcięciem
zostaje - stąd "widoczny, aktywny, stabilny", a kliknięcie trafia w przodka lub sąsiedni panel.
`field-sizing` nie ma udziału: textarea ma swoją szerokość 483 px i właściwą pozycję.

**Poprawka.** W `www/css/controls.css` pionowy Split daje panelowi wtórnemu
`flex-basis: auto` (`.tf-split--vertical > .tf-split__pane--secondary`). W rodzicu bez wysokości
panel przyjmuje wysokość treści; w rodzicu z wysokością nadal wypełnia resztę i kurczy się
(`min-height: 0`) z przewijaniem - zmierzony `ws-stage` w `ws-center-split` ma te same 432 px co
przed poprawką. Układ Notatek nie wymagał zmian. Po poprawce `elementFromPoint` w środku obu
textarea zwraca same textarea, `ws-note-split` = `ws-editor` = 535 px.

**Test regresji.** `tests/e2e/sdk-split-layout.spec.js` (projekt `sdk-split-layout`, bez węzła):
prawdziwy `controls.css`, Split pionowy w ciele inspektora; panel wtórny musi mieć wysokość
treści, a `elementFromPoint` w polu i przycisku pod nim musi trafić w ten element. Bez poprawki
test nie przechodzi ("the secondary pane collapsed"), z poprawką przechodzi. happy-dom nie liczy
układu, więc test jednostkowy nie złapałby tego błędu.

**Przebiegi** na binarce `release-fast` z 10:08 (`-j 4`, przed buildem 0 procesów `rustc`),
każda specyfikacja raz, budżet dwa razy, `--workers=1`, jeden serwer:

| Spec | Wynik |
|------|-------|
| `notes-workspace` | 3/3 |
| `notes-folders-trash` | 4/4 |
| `notes-wikilinks-fts` | 2/2 |
| `addon-ordering` | 4/4 - "node restart" w nowym kontrakcie: toast `addon.edit_held` raz w czasie postoju węzła, tytuł niezapisany przed powrotem (lista, plakietka "Zapisano", baza addonu), po powrocie dokładnie jeden `save_note` i tytuł zapisany na tej samej notatce |
| `addon-action-budget` | 1/1 i 1/1 |

| Akcja | limit | run10a p95 | run10b p95 | p50 a / b | max a / b | wynik |
|-------|-------|------------|------------|-----------|-----------|-------|
| open_from_list | 20 | 19,5 | 19,4 | 18,1 / 18,1 | 22,1 / 22,4 | TAK |
| switch_tab (ciepłe) | 20 | 19,8 | 19,7 | 18,1 / 18,2 | 20,1 / 20,1 | TAK |
| fts_search | 20 | 10,8 | 11,9 | 10,5 / 10,7 | 11,6 / 12,5 | TAK |
| save_roundtrip | 16 | 11,3 | 12,3 | 10,2 / 10,2 | 15,4 / 20,7 | TAK |
| save_content | 600 | 316,5 | 316,2 | 313,3 / 312,7 | - | TAK |
| switch_tab (zimne) | 150 | 19,0 | 19,0 | - | - | TAK |
| fts_search 10k | 200 | 10,7 | 11,1 | - | - | TAK |

`local_ui` (90 interakcji): Event Timing p95 56 ms = baza 56 ms (margines 8 ms), 0 ramek addonu,
0 HTTP w obu przebiegach - TAK. Prywatność: 0 trafień w konsoli i logu serwera; wszystkie zapisy
`save_content` zgodne z bazą. `save_roundtrip` liczony od wysłanej ramki `save_note` do
widocznego "Zapisano" (40 próbek na przebieg). Marginesy open/switch są wąskie (p95 19,4-19,8 ms
przy limicie 20 ms).

Logi serwera wszystkich przebiegów: 0 `draft expiry failed`, 0 `database is locked`,
0 `panicked`. Po przebiegach brak procesów `tentaflow` i przeglądarki testowej.

## Porcja 1.10 cbor-int - wspólny przebieg E2E (2026-12-11)

Stan: kompaktowy CBOR protokołu UI addonów (enumy jako uint, unie `{0:d,1..}`, gołe
`PathSegment`), bramka ABI `tentaflow_wire_rev`, pola bajtowe jako ciągi bajtów CBOR,
`SCHEMA_VERSION` 34, poprawki przeglądu N3a (CR-002, CR-003 i pozostałe). Binarka
`release-fast` z 13:37 (`-j 4`, przed buildem brak procesów `rustc`), WASM `notes` z 12:36,
nowszy od wszystkich źródeł `notes` i `addon-sdk`. Przed przebiegami usunięto
`.runtime/e2e-home` (7,2 GB), więc każda instancja instalowała nowe wersje addonów od zera.
Każda specyfikacja raz, `--workers=1`, jeden serwer i jedna przeglądarka naraz; budżet dwa razy.

### Specyfikacje

| Spec | Wynik |
|------|-------|
| `notes-workspace` | 3/3 |
| `notes-folders-trash` | 4/4 |
| `notes-wikilinks-fts` | 2/2 |
| `sdk-showcase-panel` | 5/5 |
| `sdk-showcase-components` | 6/6 |
| `addon-ordering` | 4/4 (z nową asercją CR-002, niżej) |
| `addon-local-ui` | 3/3 |
| `addon-collections` | 2/2 |
| `sdk-split-layout` | 1/1 |
| `addon-action-budget` | run11 1/1, run12 1/1 |

Razem 32 z 32 przypadków.

### CR-002 w przypadku "node restart" (`addon-ordering`)

Do istniejącego przypadku dopisano drugiego pisarza bez nowej specyfikacji i bez nowego
harnessu. Gdy węzeł jest zatrzymany, a tytuł wstrzymany przez debounce czeka w przeglądarce,
test zmienia tytuł tej samej notatki bezpośrednio w bazie addonu
(`UPDATE notes SET title = 'Obcy tytul …', title_ms = <teraz>`). To odpowiednik zmiany
zreplikowanej z innego węzła, bo `find_conflict` porównuje `title_ms` z pieczątką, przy
której edytor został wyrenderowany. Po powrocie węzła:

- wstrzymany zapis wychodzi raz i trafia na konflikt: callout `ws-conflict` jest widoczny,
  a w bazie zostaje tytuł drugiego pisarza (brak cichego nadpisania);
- `ws-conflict-overwrite` zapisuje wstrzymany tytuł na tej samej notatce, callout znika,
  lista i edytor pokazują ten tytuł;
- po ponownym połączeniu wychodzi dokładnie jeden `save_note` (nadpisanie jest osobną akcją
  `conflict_overwrite`).

Pozostałe sprawdzenia przypadku (toast `addon.edit_held` raz, nic nie udaje zapisu w czasie
postoju, jeden shell po resynchronizacji, działający panel po restarcie) przeszły bez zmian.

### Budżety (p95 w ms) obok run10

| Akcja | limit | run10a | run10b | run11 | run12 | p50 run11 / run12 | max run11 / run12 | wynik |
|-------|-------|--------|--------|-------|-------|-------------------|-------------------|-------|
| open_from_list | 20 | 19,5 | 19,4 | 18,8 | 19,0 | 17,7 / 17,9 | 30,4 / 22,3 | TAK |
| switch_tab (ciepłe) | 20 | 19,8 | 19,7 | 19,0 | 19,3 | 17,9 / 17,8 | 19,3 / 20,2 | TAK |
| fts_search | 20 | 10,8 | 11,9 | 11,4 | 11,7 | 10,5 / 10,6 | 11,6 / 22,8 | TAK |
| save_roundtrip | 16 | 11,3 | 12,3 | 11,9 | 11,5 | 10,0 / 10,1 | 17,0 / 19,2 | TAK |
| save_content | 600 | 316,5 | 316,2 | 316,4 | 315,4 | 312,5 / 312,9 | - | TAK |
| switch_tab (zimne) | 150 | 19,0 | 19,0 | 19,4 | 19,7 | - | - | TAK |
| fts_search 10k | 200 | 10,7 | 11,1 | 12,0 | 11,3 | - | - | TAK |
| quick_filter | 30 | - | - | 2,4 | 2,6 | - | - | TAK |

Liczności: 40 próbek open_from_list, switch_tab ciepłe, save_content i save_roundtrip, 20 dla
fts_search. `local_ui` (90 interakcji): Event Timing p95 56 ms = baza 56 ms (margines 8 ms),
0 ramek addonu, 0 HTTP w obu przebiegach - TAK. Prywatność: 0 trafień w konsoli i logu serwera;
wszystkie 40 zapisów `save_content` w każdym przebiegu zgodne z bazą. open/switch są o 0,4-0,8 ms
dalej od limitu niż w run10, ale to mieści się w rozrzucie między przebiegami; regresji po
przejściu na kompaktowy CBOR nie widać. JSON: `budzety-cbor-run11.json`, `budzety-cbor-run12.json`.

### Logi

Wszystkie jedenaście przebiegów (log serwera na stderr z prefiksem `[ui:port]`, poziom `warn`):
0 `draft expiry failed`, 0 `database is locked`, 0 `panicked`, 0 `addon_wire_rev_refused`,
0 `bad_request`, 0 linii ERROR. Jedyne ostrzeżenia to oczekiwane: `local_action_not_approved:copy`
(przypadek Copy bez zgody w `addon-local-ui`), CSRF dla `waitForServer` (POST bez Origin z
helpera) oraz brak `nsys`. Skan obejmuje poziom `warn` i wyżej; komunikaty na niższym poziomie
nie trafiają do logu przy domyślnym `RUST_LOG=warn` helpera. Po przebiegach brak procesów
`tentaflow` i przeglądarki testowej.

## Porcja 2.6 cbor-int - E2E kroku 2 (2026-12-12)

Stan: host functions i eksporty addonów (`on_request`, akcje UI, wywołanie bloku, `on_event`)
na CBOR z kluczami całkowitymi, `ADDON_WIRE_REV` = 2. Binarka `release-fast` z 02:57
(`-j 4`, przed buildem brak procesów `rustc`), świeży glue wasm (02:13) i wszystkie 16 addonów
Rust przebudowane w tym buildzie; `hello-dotnet` i `translator` pominięte (`dotnet publish` na
macOS arm64, znane). Przed przebiegami usunięto `.runtime/e2e-home` (756 MB), więc każda
instancja instalowała addony od zera. Każda specyfikacja raz, `--workers=1`, jeden serwer naraz;
budżet dwa razy. Kodu testów ani produktu nie zmieniano.

### Specyfikacje zestawu 1.10

| Spec | Wynik |
|------|-------|
| `notes-workspace` | 3/3 |
| `notes-folders-trash` | 4/4 |
| `notes-wikilinks-fts` | 2/2 |
| `sdk-showcase-panel` | 5/5 |
| `sdk-showcase-components` | 6/6 |
| `addon-ordering` | 4/4 |
| `addon-local-ui` | 3/3 |
| `addon-collections` | 2/2 |
| `sdk-split-layout` | 1/1 |
| `addon-action-budget` | run13 1/1, run14 1/1 |

Razem 32 z 32 przypadków.

### Specyfikacje addonów z narzędziami, blokami i HTTP

W `tests/e2e/` nie ma specyfikacji dla `rag`, `deep-research`, `contacts`, `go2` ani
wywołań LLM/HTTP z addonu; nie ma więc czego pomijać z powodu zewnętrznych usług czy modeli.
Uruchomiono specyfikacje, które przechodzą przez zmienione eksporty:

| Spec | Co sprawdza na nowym ABI | Wynik |
|------|--------------------------|-------|
| `addon-hard-limit` | akcje UI `sdk-showcase`, cięcie po 2 s (`AddonTimeout`) | 1/1 |
| `addon-workspace` | panele `sdk-showcase` i Notatek w trybie workspace | 5/5 |
| `addon-panel-flicker` | akcje UI `tentavision` (przełączniki, select) | 1/1 |
| `process-b3-palette` | narzędzie addonu Notatek (`search_notes`) i blok flow w palecie BPMN, zapis i ponowne otwarcie | 1/1 |
| `flows-system-readonly` | flow systemowy RAG tylko do odczytu | 0/1 |

`flows-system-readonly` nie ma związku z krokiem 2: czeka 120 s na wiersz z
`tf-chip[data-flow-system="00000000-0000-4000-8000-000000000051"]`, a ten flow
(`LEGACY_RAG_QUERY_FLOW_ID`, `core:rag-query`) został wycofany migracją 217 i nie jest już
systemowy (`ae9f475f7`, 2026-12-01). Seed nie tworzy dziś żadnego flow z `is_system = 1`
(przepływy RAG są fabryczne, `is_system = 0`), więc test jest nieaktualny wobec produktu
sprzed tej porcji. Nie poprawiano go, bo nie dotyczy formatu drutu; do decyzji: usunąć albo
oprzeć na wierszu z `is_system = 1` wstawionym przez test.

### Budżety (p95 w ms) obok run11/run12

| Akcja | limit | run11 | run12 | run13 | run14 | p50 run13 / run14 | max run13 / run14 | wynik |
|-------|-------|-------|-------|-------|-------|-------------------|-------------------|-------|
| open_from_list | 20 | 18,8 | 19,0 | 19,6 | 19,0 | 18,0 / 17,9 | 22,1 / 22,1 | TAK |
| switch_tab (ciepłe) | 20 | 19,0 | 19,3 | 19,6 | 18,9 | 18,1 / 17,9 | 20,2 / 19,9 | TAK |
| fts_search | 20 | 11,4 | 11,7 | 11,6 | 11,3 | 10,4 / 10,5 | 11,9 / 12,6 | TAK |
| save_roundtrip | 16 | 11,9 | 11,5 | 11,0 | 11,6 | 8,5 / 9,6 | 17,2 / 15,2 | TAK |
| save_content | 600 | 316,4 | 315,4 | 314,9 | 315,0 | 311,8 / 312,5 | - | TAK |
| switch_tab (zimne) | 150 | 19,4 | 19,7 | 19,4 | 18,6 | - | - | TAK |
| fts_search 10k | 200 | 12,0 | 11,3 | 10,6 | 11,8 | - | - | TAK |
| quick_filter | 30 | 2,4 | 2,6 | 2,5 | 2,3 | - | - | TAK |

Liczności jak w 1.10. `local_ui` (90 interakcji): Event Timing p95 56 ms = baza 56 ms, 0 ramek
addonu, 0 HTTP w obu przebiegach - TAK. Prywatność: 0 trafień w konsoli i logu serwera; 40 z 40
zapisów `save_content` zgodnych z bazą. open_from_list w run13 jest 0,4 ms od limitu (p95 19,6),
podobnie jak w run11/run12; to rozrzut między przebiegami, nie regresja. Specyfikacja budżetu
nie mierzy rozmiaru odpowiedzi otwarcia panelu Notatek, więc tej liczby tu nie ma (pomiar
z 1.6: 3 437 B). JSON: `budzety-cbor2-run13.json`, `budzety-cbor2-run14.json`.

### Logi

Wszystkie przebiegi (poziom `warn` i wyżej): 0 `panicked`, 0 `addon_wire_rev_refused`,
0 `database is locked`, 0 `draft expiry failed`, 0 `bad_request`, 0 `TypeMismatch`,
0 linii ERROR. Ostrzeżenia tylko oczekiwane: `local_action_not_approved:copy` (z
logiem addonu `ui_render_cbor rejected payload (rc=-2)`, przypadek Copy bez zgody), cięcie
`n2-slow` po 2 s z odrzuceniem workera (`addon-hard-limit`), CSRF z `waitForServer` i brak
`nsys`. Po przebiegach brak procesów `tentaflow` i przeglądarki testowej.

## Porcja 2.6 poprawki przeglądu - E2E (2026-12-12)

Stan: poprawki przeglądu kroku 2 (limit głębokości dekodowania, kody błędów, parametry jobów
jako `CborMap`, unia `service_request`, enum poziomu `ui_notify`, usunięte funkcje renderowania
JSON z SDK). Binarka `release-fast` z 04:59 (`-j 4`, przed buildem brak procesów `rustc`).
Przed przebiegami usunięto `.runtime/e2e-home` (934 MB). Każda specyfikacja raz, `--workers=1`,
jeden serwer naraz. Kodu testów ani produktu nie zmieniano.

### Build addonów

Przebudowane do wasm i osadzone (13): `company-lookup`, `contacts`, `deep-research`,
`embeddings-chunker`, `eureka`, `go2`, `ibm-mcp`, `mcp`, `notes`, `phone`, `rag`,
`sdk-showcase`, `tentavision`. Ostrzeżeń w kodzie addonów brak (11 ostrzeżeń przy każdym
addonie to manifest workspace: nieużywane `approx`, metadane semver `toml`).

Pominięte: `hello-dotnet`, `translator` (`dotnet publish` na macOS arm64, znane) oraz
**`outlook`, `sharepoint-rag`, `teams` - błąd kompilacji (regresja tej porcji)**:

```
error[E0425]: cannot find function `render_panel` in this scope
   --> tentaflow-core/addons/outlook/src/lib.rs:281:21
```

(to samo w `sharepoint-rag/src/lib.rs:258` i `teams/src/lib.rs:267`). Poprawka przeglądu
usunęła z SDK `render_panel` / `render_panel_typed` / `render_panel_binary`, a te trzy addony
nadal renderują w hooku startu panel zbudowany jako `serde_json::Value`. `build.rs` traktuje
błąd kompilacji addonu jako ostrzeżenie i go pomija, więc build kończy się sukcesem, a binarka
nie zawiera tych trzech addonów (w porcji 2.6 było ich 16). Wymagana migracja ich paneli na
typowane UI v1 albo usunięcie tego renderowania.

### Specyfikacje

| Spec | Wynik |
|------|-------|
| `addon-ordering` | 4/4 |
| `notes-workspace` | 3/3 |
| `notes-folders-trash` | 4/4 |
| `sdk-showcase-panel` | 5/5 |
| `addon-hard-limit` | 1/1 |
| `process-b3-palette` | 1/1 |
| `addon-action-budget` | run15 1/1 |

Razem 19 z 19 przypadków.

### Budżety run15 (ms)

| Akcja | limit | p95 run14 | p95 run15 | p50 | max | wynik |
|-------|-------|-----------|-----------|-----|-----|-------|
| open_from_list | 20 | 19,0 | 19,8 | 17,9 | 22,0 | TAK |
| switch_tab (ciepłe) | 20 | 18,9 | 19,1 | 18,0 | 21,5 | TAK |
| fts_search | 20 | 11,3 | 12,4 | 10,8 | 17,1 | TAK |
| save_roundtrip | 16 | 11,6 | 11,2 | 8,3 | 15,0 | TAK |
| save_content | 600 | 315,0 | 314,6 | 311,8 | 317,6 | TAK |
| switch_tab (zimne) | 150 | 18,6 | 17,9 | - | - | TAK |
| fts_search 10k | 200 | 11,8 | 11,4 | - | - | TAK |
| quick_filter | 30 | 2,3 | 2,5 | - | - | TAK |

`local_ui` (90 interakcji): Event Timing p95 56 ms = baza 56 ms, 0 ramek addonu, 0 HTTP - TAK.
Prywatność: 0 trafień w konsoli i logu serwera; 40 z 40 zapisów `save_content` zgodnych z bazą.
open_from_list 0,2 ms od limitu - w rozrzucie run11-run14 (18,8-19,6). JSON:
`budzety-cbor2-run15.json`.

### Logi

Wszystkie 7 przebiegów: 0 `panicked`, 0 `addon_wire_rev_refused`, 0 linii ERROR,
0 `database is locked`, 0 `bad_request`, 0 `TypeMismatch`, 0 `draft expiry failed`.
Ostrzeżenia tylko oczekiwane: CSRF z `waitForServer`, brak `nsys`, cięcie `n2-slow` po 2 s
z odrzuceniem workera i jedno `local_action_not_approved:copy` (panel n2 w `addon-hard-limit`).
Po przebiegach brak procesów `tentaflow` i przeglądarki testowej.

## C.1 - budżety (2 000 notatek, użytkownik 10 000 notatek), trzy przebiegi

Wartości p95 w ms z `docs/robocze/notatki-n3/budzety-run{1,2,3}.json`; mediana z trzech przebiegów.

| Akcja | cel p95 | egzekwowane | run1 | run2 | run3 | mediana p95 | mediana p50 |
|-------|---------|-------------|------|------|------|-------------|-------------|
| open_app (zimne) | 800 | nie | 141,4 | 136,1 | 141,4 | 141,4 | 98,4 |
| open_app (ciepłe) | 300 | nie | 49,3 | 50,5 | 50,6 | 50,5 | 40,1 |
| open_from_list | 150 | tak | 31,8 | 30,4 | 29,8 | 30,4 | 28,6 |
| switch_tab (ciepłe) | 50 | tak | 29,8 | 30,5 | 29,8 | 29,8 | 28,5 |
| switch_tab (zimne) | 150 | tak | 30,4 | 30,0 | 29,9 | 30,0 | 29,0 |
| quick_filter | 30 | tak | 2,4 | 2,3 | 2,5 | 2,4 | 1,8 |
| fts_search | 200 | tak | 13,9 | 15,6 | 15,3 | 15,3 | 13,3 |
| save_content | 600 | tak | 325,4 | 334,2 | 325,0 | 325,4 | 323,4 |
| open_app 10k (zimne) | 800 | nie | 335,3 | 335,1 | 326,5 | 335,1 | 322,5 |
| open_app 10k (ciepłe) | 300 | nie | 42,8 | 42,1 | 43,3 | 42,8 | 40,6 |
| fts_search 10k | 200 | tak | 14,7 | 13,3 | 13,9 | 13,9 | 12,3 |

Przebieg run4 (po poprawce B7, binarka 20:14), p95 w ms: open_app zimne 154,9 / ciepłe 47,9;
open_from_list 29,5; switch_tab ciepłe 30,1 / zimne 28,9; quick_filter 2,9; fts_search 15,0;
save_content 326,2; open_app 10k zimne 331,2 / ciepłe 41,0; fts_search 10k 13,3. `local_ui`:
0 ramek addonu, 0 HTTP, Event Timing p95 72 ms przy bazie 56 ms (limit 72) - widok "Pinned"
spadł z 88 do 72 ms, wiersze folderów 72 ms, pozostałe 56 ms. Prywatność: 0 trafień.

Przebieg run5 (binarka 20:33), p95 w ms: open_app zimne 154,2 / ciepłe 47,4; open_from_list 30,4;
switch_tab ciepłe 29,6 / zimne 30,7; quick_filter 3,1; fts_search 15,0; save_content 326,2;
open_app 10k zimne 328,9 / ciepłe 41,9; fts_search 10k 13,2. `local_ui`: 0 ramek addonu, 0 HTTP,
Event Timing p95 72 ms przy bazie 56 ms (limit 72). Prywatność: 0 trafień.

Paleta (`notes-workspace`, 5 próbek): sekcja lokalna 0-0,1 ms od zdarzenia input do pojawienia
się w DOM (wyszukiwanie lokalne renderuje synchronicznie w tym samym zadaniu), sekcja
pełnotekstowa 120,6-125,2 ms (p50 123,9). Mod+S: jeden zapis wysłany na skrócie.

`save_content`: we wszystkich 45 zapisach wiersz w bazie zgadza się z wpisaną treścią.

`local_ui` (90 interakcji na przebieg): 0 ramek akcji addonu, 0 innych ramek, 0 żądań HTTP we
wszystkich przebiegach. Event Timing p95 = 88 ms przy bazie 56 ms (dopuszczalne 56 + 16 = 72)
w każdym przebiegu. Mediany czasu na cel: przełączniki panelu bocznego i kontekstu 56 ms,
widok "All" 56 ms, karta Szukaj 56 ms, wiersze folderów 72 ms, widok "Pinned" 88 ms. Jedynie
widok "Pinned" (10 z 90 interakcji) przekracza bazę o więcej niż 16 ms i to on wyznacza p95.

Seed: 2 000 + 10 000 notatek w ok. 3,4 s; zaległe indeksowanie po starcie ok. 120 s.

## C.2 - opóźnienie zmiany u innego czytelnika (peer_change, tylko pomiar)

Przebieg `run-nw3`, ms od akcji A do widoku u odbiorcy:

| Zdarzenie | próbki (ms) | p50 | p95 |
|-----------|-------------|-----|-----|
| udostępnienie B | 1836, 1845, 1847 | 1845 | 1847 |
| zmiana tytułu widziana u B | 1241, 1965, 1976 | 1965 | 1976 |
| zmiana tytułu w drugiej karcie A | 1242, 1966, 1970 | 1966 | 1970 |
| cofnięcie udostępnienia | 1879 | - | - |
| przeniesienie do kosza | 1810 | - | - |

200 zmian notatek niewidocznych dla B: 0 `PanelReset`, 0 resetów delty, 0 upsertów u B.
Ponowne otwarcie karty B: jedna delta bez resetu (2 upserty, 825 B).
Mod+S: jeden zapis wysłany na skrócie, `defaultPrevented = true`.

## C.10 - regresje (ostatni przebieg każdej specyfikacji)

| Spec | Wynik |
|------|-------|
| `addon-ordering` | 5/5 przebiegów przed zmianą ABI + 1/1 po niej, zawsze 4/4 testy |
| `addon-workspace` | 5/5 |
| `addon-local-ui` | 3/3 (przed zmianą ABI) |
| `addon-collections` | 2/2 (przed zmianą ABI) |
| `addon-hard-limit` | 1/1 (przed zmianą ABI) |
| `sidebar-collapse` | 1/1 (przed zmianą ABI) |
| `notes-wikilinks-fts` | 2/2 |

Po zmianie ABI SQL na CBOR, zgodnie z ograniczeniem pamięci, powtórzono tylko specyfikacje
Notatek z listy koordynatora.

Smoke innych addonów na ABI CBOR (skrypt poza repozytorium, bez specyfikacji w `tests/e2e`):
- `contacts`: instalacja i włączenie bez błędów; narzędzia uruchomione przez Admin Scheduler
  (`AddonManager::call_tool`): `create_company` zapisuje firmę, `search_contacts` ją znajduje,
  pozostałe narzędzia bez wymaganych parametrów zwracają walidację; brak ostrzeżeń SQL/addonu.
- `tentavision`: instalacja i włączenie bez błędów, brak narzędzi do wywołania, brak ostrzeżeń.
- `go2`: instalacja z parametrem `ip=192.0.2.10` i włączenie bez błędów SQL; jedyne ostrzeżenia
  to `signaling failed: http_raw abi error -1` (brak robota pod adresem testowym).

## Błędy produktu

Naprawione i potwierdzone: B4, B5, B6, B7, B8, B9 oraz wybór trafienia FTS w palecie.

B10 naprawiony: podfolder pojawia się w drzewie (zapis podfolderu rozwija rodzica). Przyczyną
po stronie testu był wyścig: `expandFolder` klikał, zanim łatka drzewa dała rodzicowi dzieci.
Pomocniki testu czekają teraz na `aria-expanded` przed rozwinięciem i na zamknięcie okna po
zapisie; przypadek odmowy pustej nazwy sprawdza, że okno zostaje otwarte z błędem.

B11 naprawiony: renderer Select zapisywał do `__ui.dlg_target` surowe zdarzenie `input`
wewnętrznego `<select>` z wartością `"tstr:<id>"`; po poprawce przeniesienie folderu działa.

Poprawka testu (nie produktu): `folderRows` liczy tylko foldery z `deleted_at IS NULL`, a test
usunięcia sprawdza, że folder i podfolder pozostają w koszu (`deleted_at` ustawione), zgodnie
z D7 (usunięcie do kosza z możliwością przywrócenia).

Wszystkie znalezione błędy produktu (B1-B11) są naprawione i potwierdzone testami.

## Pliki

- `tests/e2e/helpers/notes-workspace.js`
- `tests/e2e/helpers/n2-panel.js`
- `tests/e2e/notes-workspace.spec.js`
- `tests/e2e/notes-folders-trash.spec.js`
- `tests/e2e/notes-wikilinks-fts.spec.js`
- `tests/e2e/addon-action-budget.spec.js`
- `tests/e2e/addon-ordering.spec.js`
- `tests/e2e/addon-workspace.spec.js`
- `tests/e2e/playwright.config.js`
- `docs/robocze/notatki-n3/budzety-run1.json` ... `budzety-run5.json`
