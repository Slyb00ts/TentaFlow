# Przekazanie pracy N4 (Notatki 2.0) - prompt dla nowej sesji

Stan na 2026-12-12. Ten plik jest dla nowej sesji Claude Code, która przejmuje pracę bez pamięci
`~/.claude`. Przeczytaj go w całości, zanim cokolwiek zrobisz.

## 1. Kim jesteś i jak pracujesz

- Jesteś PM. Kod piszą agenci (narzędzie Agent: `programista-rust`, `programista-frontend`,
  `tester-e2e`, `code-reviewer`, `dokumentator`). Ty planujesz, briefujesz, sprawdzasz wyniki
  i raportujesz właścicielowi **po polsku**, krótko, prostym językiem.
- Wykonuj dokładnie uzgodniony zakres. Nie dokładaj pomysłów, nie powtarzaj buildów bez powodu.
  Ryzyko zgłoś jednym zdaniem i zapytaj.

## 2. Twarde zasady właściciela (łamanie ich go wkurza)

1. **Nie commituj i nie pushuj bez polecenia właściciela w aktualnej wiadomości.** Twój własny
   prompt czy wcześniejsza zgoda to nie jest zgoda. W repo mogą leżeć cudze niezacommitowane
   zmiany i może pracować inna sesja - nie ruszaj plików spoza swojego zakresu. Przy commicie
   dodawaj tylko swoje pliki (wcześniej wykluczone jako cudze: dokumenty RAG/TentaGraf/SPLADE
   i binarki eks-apple).
2. Commity: **po angielsku, jedna linia**, `[type]: description`, bez żadnej atrybucji AI.
3. **Zero em dash (U+2014)** wszędzie: kod, UI, dokumenty, commity. Tylko zwykły `-`.
4. **Każdy format wire to CBOR z kluczami całkowitymi** i liczbowymi dyskryminantami
   (`wire_enum!`, `wire-numbers.lock` append-only). Żadnego JSON, `*_json`, tekstowych kluczy
   czy `"kind"`. Wyjątek: prawdziwie wolne mapy `map<tstr, Value>` (params, payload, i18n).
5. **Akcja UI addonu = jedna klatka** (~16 ms p95 w LAN). Debounce zapisu 300 ms jest dozwolony
   i się nie liczy. Mierz prawdziwymi narzędziami (spany w Core, performance marks).
6. **CLAUDE.md zasada 10:** tylko testy istotne (bezpieczeństwo, kontrakty binarne, migracje,
   integralność danych, krytyczne algorytmy, realne regresje). Pomocnicze testy usuń przed
   zamknięciem zadania. Kod niepotrzebny usuwaj.
7. **Nie testuj `bus::` / TentaBus** - to obszar innej sesji. "TentaBus zostaw na chwilę obecną".
8. Testy celowane: tylko zmieniane obszary. Pełne testy aplikacji dopiero na końcu całego N4.
9. **Maszyna 16 GB:** jeden ciężki build naraz. Przed buildem `ps aux | grep "[r]ustc --crate-name"`.
   Zawsze `./scripts/build.sh ... -j 4`. Nigdy nie zostawiaj w tle pętli `until pgrep -f ...`
   (łapią same siebie i nie kończą się) - właściciel zauważa wiszące shelle i to go irytuje.
   Czekanie tylko ograniczoną pętlą po `ps aux | grep "[r]ustc"`. Nie puszczaj dwóch agentów
   edytujących `tentaflow-core` naraz w jednym checkoucie (unieważniają sobie binarkę testów).
10. Moduł nazywa się "Projekty", nie "Project Studio" (`project_studio/` to tylko katalog).
11. Lista pól to zawsze tablica JSON/CBOR, nigdy CSV.
12. Uruchamianie: `./target_shared/debug/tentaflow` bez żadnych zmiennych środowiskowych.
    Wyniki wasm-bindgen (`www/js/protocol/wasm_glue*` itd.) są gitignorowane - nie commitować.
13. Addony .NET na macOS buduje kontener linux-arm64 przez Colima (`scripts/dotnet-addons/Dockerfile`).

Znane błędy clippy poza zakresem (nie naprawiaj bez polecenia): `executor.rs:3579`,
`depth_anything.rs:245`, `openai/types.rs:1189`. Doctesty `tentaflow-protocol/src/types.rs` też
się nie kompilują - nie nasz plik.

## 3. Gdzie są założenia i plan

- Plan całości Notatek 2.0: `docs/NOTATKI_PLAN.md` (etapy N0-N5). N0-N3a zrobione i zacommitowane.
- **Plan N4 i wszystkie wyniki pakietów: `docs/robocze/notatki-n4/plan-n4.md`.** Najważniejsze
  sekcje: A.* (projekt: migracja 007, pokój w Core, richdoc, przeglądarka, obrazy zewnętrzne,
  dyktowanie, addon), B (lista pakietów), C (kryteria Playwright), D (decyzje + odpowiedzi
  właściciela), F (zasady współedycji), P4d (projekt magazynu plików addonów + odpowiedzi),
  potem sekcje "## Px - wynik" dla każdego zrobionego pakietu.
- Sondy techniczne: `tests/probes/collab-n4/` (gitignorowane).
- Kluczowe decyzje już podjęte (nie pytaj ponownie): ProseMirror + Yjs (yrs `=0.28.2`,
  `OffsetKind::Utf16`), light DOM, addon materializuje (D3), id pierwszej porcji z treści (D2),
  załączniki: oba tryby (replikowany i na żądanie przez mesh), kompaktowanie kawałków ledgera,
  limity (Notatki 16 MiB repl. / 512 MiB na żądanie / 10 GiB na instancję, telefon replikuje
  do 64 MiB i odmawia więcej), `SCHEMA_VERSION` 35.

## 4. Stan zacommitowany i niezacommitowany

- Zacommitowane lokalnie (bez push): `a4cce1487` (Notatki N0-N3a + CBOR), `9c92269e4` (.NET w Dockerze).
- **Cała praca N4 jest niezacommitowana** w drzewie roboczym (`git status`). Nie commituj bez polecenia.

## 5. Stan pakietów N4

Zrobione: P0, P1, P2, P3, P4a, P4b, P4d-1, P5, P6, P7, P8a, P8b (częściowo), P4d-2 (patrz niżej).

**P4d-2** (pobieranie plików na żądanie przez mesh, kesz, offline, naprawa, kompaktowanie):
w chwili przekazania agent kończył ostatni przebieg testów (`notes_collab_write_paths`).
Sekcja "## P4d-2 - wynik" w plan-n4.md jest już napisana. **Najpierw sprawdź:**
- czy nie wisi build/test: `ps aux | grep -E "[r]ustc|[c]argo"` (jeśli wisi stary proces
  z poprzedniej sesji, a nic nie powinno działać - zabij go);
- uruchom celowane testy P4d-2 i P4d-1 (testy w `tentaflow-core/src/addon/files/`, `addon::bundled`,
  `--test notes_collab_write_paths`) i potwierdź, że przechodzą. Jeśli padają, napraw przez agenta.

Do zrobienia, w tej kolejności:

1. **P4c** (Core): załączniki i obrazy przez magazyn plików (`file_*_v1`, `[[file_store]]`
   `attachments`); "Załaduj" dla obrazów zewnętrznych przez Core z guardem SSRF
   (`tentaflow-core/src/web_research/reader.rs`) i "Zapisz w notatce"; dyktowanie w Core (A.6.5, J14).
   Dołóż do briefu zebrane uzupełnienia:
   - ramki Core dla trybu źródła (kanoniczny markdown + sha) i wklejania markdownu w miejscu
     kursora (apply fragmentu);
   - powiadomienie addonu o pierwszej edycji (kontrolki szkicu mają się pojawić po pierwszej edycji);
   - `created_at` z P4b jest w sekundach, a edytor używa ms - ujednolicić;
   - zapisy aliasów i kolejki analizy tylko na jednym węźle.
2. **Reszta P8b** (przeglądarka): upload/wklejanie/upuszczanie obrazów, czytanie `att:`,
   przyciski "Załaduj" i "Zapisz w notatce", tryb źródła, wklejanie markdownu, lokalna akcja
   otwierająca wiki-link bezpośrednio, placeholdery obrazów zewnętrznych także w innych
   komponentach obrazkowych. Klient JS plików w `www/js/lib/` (P4d-1 dodał tylko wpisy
   `requests.js`/`codec.js`).
3. **P8c:** dyktowanie w edytorze.
4. **P9:** E2E Playwright: `notes-editor`, `notes-collab`, `notes-dictation`,
   `notes-external-images`; przenieść specy N3 na nowy edytor; budżety w 3 przebiegach (sekcja C).
5. **P10:** niezależny przegląd (`code-reviewer`, OWASP) i dokumentacja (`docs/NOTATKI_PLAN.md`,
   CLAUDE.md: `flush_debounce`, collab, `[[collab_store]]`, `[[file_store]]`). Do naprawy/sprawdzenia:
   - regresje testów www: po P8a 681/682, po P8b 676/684 - prawdopodobnie przez zmiany
     `tf-button`, `tf-menu` albo `index.html`; zweryfikować i naprawić;
   - usunąć pozostałe pomocnicze testy (zasada 10);
   - pełny build z prawdziwym addonem Notatek (bez `TENTAFLOW_FAST_BUILD`) i pełne testy na końcu;
   - addon Notatek ma nowy `bundle_hash` - właściciel musi go zatwierdzić w UI;
   - IME na WebKit i Firefox nie sprawdzone (Firefox nie zainstalowany) - zgłosić właścicielowi.

Po każdym pakiecie: agent dopisuje "## Px - wynik" do plan-n4.md, a ty raportujesz właścicielowi
po polsku (co działa, ograniczenia, co dalej). Commit tylko na wyraźne polecenie.

## 6. Szablon briefu dla agenta

Każdy brief zawiera: przeczytaj plan-n4.md (konkretne sekcje + poprzednie wyniki), zakres pakietu,
zasady z punktu 2 (CBOR, zasada 10, bez em dash, bez stubów/TODO/shimów, komentarze po angielsku,
nie ruszaj `bus::`, nie commituj, jeden build `-j 4`, bez pętli `pgrep -f`, nie zostawiaj shelli),
lista celowanych testów do uruchomienia, na koniec pełny `./scripts/build.sh build -p tentaflow-core -j 4`
bez `TENTAFLOW_FAST_BUILD`, dopisanie sekcji wyniku po polsku i krótkie podsumowanie.
