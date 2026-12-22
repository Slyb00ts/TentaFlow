# Pomiary: komunikat edytora Notatek przed przejściem na CBOR z kluczami całkowitymi

## 1.0 Pomiar bazowy (2026-12-11)

### Metoda

- Komunikat zbudowany kodem addonu `notes` (`ui_workspace.rs`: `editor_fragment` oraz nakładka stanu
  jak w `send_editor` i `send_editor_slot`), zakodowany jako `UiPayload::SlotContent` przez
  `minicbor::to_vec`. Pomocniczy test natywny po pomiarze usunięty (reguła 10).
- Notatka: właściciel, zapisywalna, nie w koszu, nieprzypięta, zakres prywatny, bez udostępnień, bez
  dyktowania, STT niedostępne (przycisk mikrofonu w stanie wyłączonym). Tytuł 23 B, treść 136 B (UTF-8).
- Podział bajtów: własny parser CBOR przechodzi drzewo; pola komponentów klasyfikuje według
  `ComponentMeta` (`Enum<X>` to enum, `tstr` to identyfikator), w mapach z kluczami tekstowymi wartość pod
  `kind` to dyskryminator, `value` obok `kind: "token"` to enum, obok `kind: "key"` to segment ścieżki,
  `name` obok `kind: "named"` to `IconName`. Klucze `HandlerMap` (`EventKind`) liczone jako wartości enumów.
- Rozmiar `UiPayload` bez koperty `UiChannelEnvelope` (koperta dokłada stałe pola numeryczne i nie zmienia
  się w tym planie).

### Rozmiar

| Stan | Bajty |
|------|-------|
| Przed podziałem edytor/konflikt (z planu) | około 7 350 |
| Dziś, zmierzone | **6 327** (referencja z zadania około 6 345; różnica to długość tekstu notatki) |

### Podział bajtów (6 327 B)

| Składnik | Bajty | Elementy | Udział |
|----------|-------|----------|--------|
| Klucze tekstowe protokołu (`kind` 750 B, `value` 492 B, `on_failure` 88 B, `action_id` 80 B, `path` 70 B, `key` 60 B, `params` 56 B, ...) | 1 770 | 314 | 28,0% |
| Klucze tekstowe map wolnych (`params` akcji: `note_id`, `field`, `draft`, `folder`, `pinned`), zostają tekstem | 100 | 14 | 1,6% |
| Tekst dyskryminatorów unii (`key` 304 B, `i18n` 75 B, `bound` 72 B, `backend` 64 B, `named` 54 B, `toast` 48 B, `local` 42 B, ...) | 780 | 150 | 12,3% |
| Tekst wartości enumów (tokeny, warianty, `IconName`, klucze `EventKind`) | 717 | 120 | 11,3% |
| Identyfikatory, klucze i18n, segmenty ścieżek stanu (id komponentów i test_id, `action_id`, `note_id` 6 x 33 B, segmenty `dictation` 18 x, `ed` 18 x) | 1 841 | 155 | 29,1% |
| Treść (tytuł, treść notatki, puste stringi stanu, teksty literalne potwierdzenia) | 281 | 8 | 4,4% |
| Struktura (nagłówki map i tablic, klucze uint, liczby, bool, null) | 838 | 767 | 13,2% |
| **Razem** | **6 327** | | 100% |

Wnioski względem szacunku z planu (sekcja 4):

- Enumy i dyskryminatory razem to 1 497 B, nie około 2 600 B. Identyfikatory, i18n i ścieżki to 1 841 B, nie
  około 500 B. Największe pozycje tej grupy: segmenty ścieżek stanu (`PathSegment::Key`, każdy z własnym
  `{"kind":"key","value":...}`) oraz powtórzony 6 razy identyfikator notatki w parametrach akcji.
- Same wartości enumów w tym komunikacie mieszczą się w 1 B po zmianie, poza 7 nazwami ikon o numerze 24 lub
  wyższym (`mic`, `pin`, `share`, `trash`, `pause`), które zajmą 2 B.

### Prognoza po porcjach (obliczona z podziału, nie zmierzona)

| Stan | Bajty | Zysk |
|------|-------|------|
| Po 1.1 (enumy jako uint: 113 x 1 B + 7 x 2 B = 127 B zamiast 717 B) | około 5 737 | 590 B |
| Po całym kroku 1 (dodatkowo klucze protokołu 1 B: 314 B zamiast 1 770 B; dyskryminatory 1 B: 150 B zamiast 780 B) | około 3 651 | 2 676 B (42%) |

Prognoza końcowa leży nieco powyżej zakresu 2 900-3 600 B z kryteriów akceptacji. Dalsze zmniejszenie
wymaga zmian po stronie addonu (krótsze ścieżki stanu, mniej powtórzeń `note_id`), co jest poza tym planem.

### Czas dekodu wasm z rzutowaniem na JS

- Artefakt `tentaflow-core/www/js/protocol/wasm_glue_bg.wasm` z 2026-12-11 09:03 (drzewo robocze),
  `decodeUiPayload(bytes)` na tych samych 6 327 B.
- Node v26.13.1, macOS, Apple Silicon. 2 000 wywołań rozgrzewki, potem 200 próbek po 50 dekodów.
- Trzy niezależne przebiegi:

| Przebieg | p50 [µs] | p95 [µs] | min [µs] |
|----------|----------|----------|----------|
| 1 | 534,6 | 552,6 | 529,2 |
| 2 | 542,8 | 555,7 | 537,7 |
| 3 | 537,1 | 547,5 | 529,4 |

Wartość bazowa: **około 540 µs na dekod** (p95 około 555 µs). Pomiar w Node, nie w przeglądarce; służy do
porównania przed i po porcji 1.6 na tym samym stanowisku.

## 1.6 Pomiar po przejściu na klucze całkowite (2026-12-11)

### Metoda

- Ten sam komunikat edytora i ten sam stan notatki co w 1.0 (tytuł 23 B, treść 136 B, właściciel,
  prywatna, bez udostępnień, STT niedostępne). Zbudowany kodem addonu `notes` przez tymczasowy test natywny,
  zakodowany jako `UiPayload::SlotContent` przez `minicbor::to_vec`. Test i atrapy symboli hosta usunięte po
  pomiarze.
- Dekod: artefakt `wasm_glue_bg.wasm` z pełnego builda `tentaflow-core` po porcji 1.6 (rzutowanie
  sterowane skompilowanymi planami, nazwy zinternowane), `decodeUiPayload(bytes)`, Node v26.13.1, to samo
  stanowisko i ten sam skrypt co w 1.0 (2 000 wywołań rozgrzewki, 200 próbek po 50 dekodów).

### Rozmiar

| Stan | Bajty |
|------|-------|
| 1.0, przed zmianą | 6 327 |
| Po kroku 1, zmierzone | **3 437** (-2 890 B, -45,7%) |

Prognoza z 1.0 wynosiła około 3 651 B; wynik mieści się w zakresie 2 900-3 600 B z kryteriów akceptacji.
Różnica względem prognozy to dyskryminatory i klucze stałych struktur (`PathSegment` jako goły tstr zamiast
`{"kind":"key","value":...}`), które prognoza liczyła jako mapy 1-bajtowe.

### Czas dekodu wasm z rzutowaniem na JS (3 437 B)

| Przebieg | p50 [µs] | p95 [µs] | min [µs] |
|----------|----------|----------|----------|
| 1 | 343,5 | 349,2 | 339,5 |
| 2 | 344,6 | 350,4 | 341,4 |
| 3 | 344,4 | 350,4 | 337,7 |

Wynik: **około 344 µs na dekod** wobec około 540 µs w 1.0 (-36%). Kształt obiektów JS bez zmian: `kind`
i nazwy enumów jako stringi, liczby całkowite jako BigInt jak dotąd.

### Rozmiar artefaktu wasm

`scripts/check-wasm-size.sh`: 1 299 KB surowo (budżet 1 536), 358 KB po gzip (budżet 420). Przed porcją 1.6
(artefakt z 11:33): 1 251 KB / 340 KB.

## 1.10 Wspólny przebieg E2E po przejściu na kompaktowy CBOR (2026-12-11)

Binarka `release-fast` z 13:37, czysty `.runtime/e2e-home`, więc każdy addon z nowym
`tentaflow_wire_rev` instalował się od zera. Jedenaście przebiegów Playwright po kolei
(`--workers=1`): Notatki (workspace, foldery i kosz, wiki-linki i FTS), sdk-showcase (panel,
komponenty), `addon-ordering`, `addon-local-ui`, `addon-collections`, `sdk-split-layout` oraz
dwa razy `addon-action-budget`. Wynik: 32 z 32 przypadków.

Strona CBOR:

- bramka ABI: 0 `addon_wire_rev_refused`; wszystkie addony dołączone do buildu zainstalowały
  się i odpowiadały;
- kanał UI: 0 `bad_request`, 0 `panicked`, 0 linii ERROR w logu serwera (poziom `warn`);
- rzutowanie na kształty JS: specyfikacje sdk-showcase (każdy komponent katalogu i realne
  zdarzenia) oraz Notatek przechodzą bez zmian w selektorach i predykatach;
- budżety Notatek bez regresji wobec run10 (p95 open_from_list 18,8 / 19,0 ms, switch_tab
  ciepłe 19,0 / 19,3 ms, fts_search 11,4 / 11,7 ms, save_roundtrip 11,9 / 11,5 ms przy
  limitach 20 / 20 / 20 / 16 ms; `local_ui` 0 ramek, 0 HTTP).

Szczegóły i tabela obok run10: `docs/robocze/notatki-n3/wyniki-e2e.md`, sekcja
"Porcja 1.10 cbor-int".
