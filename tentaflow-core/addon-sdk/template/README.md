# Własny dodatek krok po kroku

Ten folder to gotowy, działający dodatek z jednym blokiem do przepływów.
Skopiuj go, zmień regułę, zbuduj i zainstaluj przez „Zainstaluj z ZIP”.

## Czego potrzebujesz

1. Rust ze strony https://rustup.rs oraz cel WASM:

   ```bash
   rustup target add wasm32-wasip1
   ```

2. Źródeł TentaFlow **w tej samej wersji co serwer**, na którym zainstalujesz
   dodatek. Dodatek i serwer muszą używać tego samego formatu danych, a format
   dopisuje do pliku SDK z tych źródeł.

## 1. Skopiuj szablon

```bash
cp -R TentaFlow/tentaflow-core/addon-sdk/template moj-dodatek
cd moj-dodatek
```

W pliku `Cargo.toml` wskaż SDK, pełną ścieżką do źródeł z kroku wyżej:

```toml
tentaflow-addon-sdk = { path = "/sciezka/do/TentaFlow/tentaflow-core/addon-sdk/sdk" }
```

## 2. Nadaj nazwy

| Plik | Co zmienić |
|---|---|
| `Cargo.toml` | `name`: nazwa pliku z dodatkiem, np. `moj-dodatek` |
| `manifest.toml` | `id`: małe litery, cyfry i myślniki, niepowtarzalne na serwerze; `name`, `description`, `author` |
| `blocks.json` | `type`: krótka nazwa bloku; `label` i `description`: to, co widać na liście bloków; `category`: grupa na tej liście, jedna z `trigger`, `service`, `transform`, `logic`, `filter`, `output`, a każda inna trafia do „Inne”; `inputs` i `outputs`: porty, `type` każdego to rodzaj danych: `any` (dowolne), `text`, `json`, `audio`, `image`, `video`, `embedding` albo `other` (inny plik). Połączyć można porty tego samego typu, a `any` z każdym. Paczki z innym typem serwer nie przyjmie |
| `DESCRIPTION.md` | opis widoczny w katalogu |

Gdy zmienisz `type` w `blocks.json`, zmień tak samo nazwę w `src/lib.rs`:
serwer woła blok jako `block.<type>`, w szablonie `block.greeting`.

## 3. Napisz regułę

Cała praca bloku to funkcja `greet` w `src/lib.rs`. Dostaje wiadomość jako
JSON i zmienia ją na miejscu. Gdy zwróci `Err("...")`, przepływ zatrzyma się
z tym tekstem. Reszta pliku to umowa z serwerem, nie musisz jej ruszać.

## 4. Zbuduj paczkę

Linux i macOS:

```bash
./build.sh
```

Windows (PowerShell), z `my_addon` zamienionym na `name` z `Cargo.toml`
(myślniki stają się podkreśleniami):

```powershell
cargo build --release --target wasm32-wasip1
Copy-Item target\wasm32-wasip1\release\my_addon.wasm addon.wasm
Compress-Archive -Force manifest.toml, blocks.json, DESCRIPTION.md, addon.wasm my-addon.zip
```

Powstaje plik ZIP z czterema plikami, wszystkie na jego najwyższym poziomie.

## 5. Zainstaluj

Zaloguj się do konsoli jako administrator i otwórz „Addons”.

1. „Zainstaluj z ZIP”, wybierz plik i potwierdź. Paczka trafia do katalogu.
2. „Katalog”, przy swoim dodatku „Zainstaluj”.
3. Na karcie dodatku w „Zainstalowane” włącz go przełącznikiem.
4. Otwórz dodatek i w zakładce „Uprawnienia” zezwól na „Blok w przepływach”:
   kliknij pole przy grupie albo w wierszu „Domyślne”, jeżeli ma działać
   u wszystkich. Bez tego bloku użyje tylko administrator i przepływ
   uruchamiany wiadomością z TentaBus.

Poprawiasz dodatek? Zwiększ `version` w `manifest.toml`, zbuduj i wgraj ZIP,
a potem na karcie dodatku w „Zainstalowane” kliknij „Aktualizuj”.

## 6. Użyj bloku

W „Flow Builder” blok jest na liście po lewej, w grupie „Transformacje”
(tak każe `category` w szablonie). Wstaw go między źródło a wynik i zapisz
przepływ.

## Gdy serwer odmawia

| Komunikat | Co zrobić |
|---|---|
| dodatek nie podaje wersji formatu danych | zbuduj go z SDK z tych źródeł; starsze SDK nie dopisywało wersji |
| dodatek podaje wersję formatu danych dwa razy | usuń z kodu własny wpis `tentaflow.wire_rev` (stałą z `#[link_section]`), który był potrzebny przy starszym SDK; teraz robi to SDK |
| dodatek zbudowano dla innej wersji TentaFlow | pobierz źródła w wersji serwera i zbuduj jeszcze raz |
| paczka zawiera kod działający w przeglądarce | usuń `[client]` z manifestu oraz `#[client]` i `#[server]` z kodu; taki kod mogą mieć tylko dodatki wbudowane w TentaFlow |
