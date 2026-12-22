# N5. Recall@10 po filtrowaniu ACL

[Pomiar](../../../tentaflow-core/src/services/vector/namespace/tests/recall.rs) realizuje wektorową część punktu 4 [planu](plan-pomiaru.md). Wykorzystuje 200 000 dokumentów z [korpusu N5](wyniki-korpusu.md). Sprawdza lokalny zvec przez `doc_vectors::search_namespace`. Krótka regresja `prefiltered_vectors_match_the_authorized_full_scan` nadal obejmuje dodatkowe zawężenie do listy dokumentów i stronicowanie tego filtra.

## Uruchomienie

Z korzenia repozytorium, w Bash lub Zsh, uruchomić każdy profil osobno. Przy gotowym nieskompresowanym korpusie ustawić `out` na katalog logów, a `NOTES_N5_CORPUS` na ścieżkę do korpusu i wykonać pętlę. Test wymaga sumy SHA-256 z generatora dla ziarna 501. Każdy układ używa nowego katalogu tymczasowego z własnym rejestrem i indeksami.

```sh
set -eo pipefail
out=$(mktemp -d)
python3 scripts/notes-n5-corpus.py generate "$out/corpus.jsonl.gz"
gzip -dc "$out/corpus.jsonl.gz" > "$out/corpus.jsonl"
export NOTES_N5_CORPUS="$out/corpus.jsonl"
for profile in mixed private narrow full
do
  NOTES_N5_PROFILE="$profile" ./scripts/build.sh test --locked -p tentaflow-core --lib -j 4 -- \
    services::vector::namespace::tests::recall::n5_acl_recall \
    --ignored --exact --nocapture --test-threads=1 2>&1 | tee "$out/$profile.log"
done
```

Zachować wiersze z prefiksem `N5_VECTOR`, wynik testu, rewizję z lokalnymi zmianami i opis maszyny. Zaliczenie przebiegu oznacza sprawdzenie uprawnień każdego zwróconego fragmentu przed obcięciem listy. Błąd dostępu, duplikat, niespójny identyfikator lub treść, wynik w pustym zakresie albo rozbieżność z macierzą przerywają przebieg. Dla recall nie ma zadanego progu.

## Dane i próby

Na każdą notatkę przypada jeden syntetyczny fragment z rzadkim znacznikiem. Osiem kolejnych liczb `i32` little-endian ze skrótu SHA-256 znacznika tworzy wektor normalizowany do długości 1 i zapisany jako `f32`. Oba układy dostają te same wektory, identyfikatory fragmentów `ref_id_for(doc_id, 0)`, zapytania i dokładne wyniki referencyjne. Test przekazuje po maksymalnie 4096 wierszy. Adapter sprawdza całą partię przed pierwszym zapisem, dzieli ją na wywołania natywnego `upsert` po najwyżej 1024 dokumenty i wykonuje jeden `flush` na końcu. Metryka to odległość kosinusowa, indeks ma ustawienia HNSW z bieżącego adaptera zvec.

Każdy z 200 czytelników otrzymuje 10 prób `marker`. Z każdej kolejnej setki własnych dokumentów wybierana jest pierwsza krótka notatka. Zapytaniem jest wektor jej znacznika. Kolejne 10 prób `near_hidden` bazuje na pierwszych niedostępnych tekstach następnego właściciela, cyklicznie. Pierwszą współrzędną zwiększa się o 0,001 i ponownie normalizuje wektor. W profilu `full` każdy widzi wszystko, stąd brak prób `near_hidden`.

| Profil | Widoczne na czytelnika | Klasy w korpusie | Zapytania na układ | Porównanie |
| --- | ---: | ---: | ---: | --- |
| private | 1 000 | 200 | 4 000 | Jeden magazyn i 200 osobistych |
| mixed | 5 800 | 800 | 4 000 | Jeden magazyn oraz podział na wspólny i 200 osobistych |
| narrow | 2 000 | 200 | 4 000 | Wyłącznie wspólny |
| full | 200 000 | 200 | 2 000 | Wyłącznie wspólny |

Klasa odpowiada uporządkowanemu zbiorowi właściciela i aktywnych odbiorców z `grants`. Filtr `acl_class IN (...)` obejmuje klasy pasujące do użytkownika, jego grupy lub organizacji. Macierz `readers` z generatora jest niezależnym źródłem widoczności. Każdy profil porównuje z nią 40 mln decyzji o dostępie. Pełny przegląd liczy w `f64` odległość do każdego dostępnego fragmentu z macierzy. Kolejność korpusu rozstrzyga remisy zgodnie z kluczem źródła, dokumentu i numeru fragmentu. Pusty zakres to jawna pusta lista dokumentów przy prawidłowym filtrze klas.

## Odczyt wyniku

- `single` oznacza jeden magazyn. W `split` najpierw przeszukiwany jest magazyn osobisty, potem wspólny. Przy braku prywatnych dokumentów oba układy są identyczne i pomiar wykonuje się raz. Uchwyty magazynów osobistych zwalniane są po każdym czytelniku.
- Z każdego magazynu pobieranych jest do 100 trafień jak w `Search::read`. `checked_hits` obejmuje wszystkie surowe trafienia. Każde musi pasować do referencyjnej maski użytkownika, klasy, identyfikatora, tekstu i numeru fragmentu. `empty_checks` liczy zapytania z pustym zakresem.
- `recall_at_10` mierzy zgodność z dokładną pierwszą dziesiątką. Ten sam kod co w wyszukiwarce łączy wyniki po odległości wektora i kluczu. Dla porównania `interleaved_recall_at_10` wybiera wyniki na przemian z poszczególnych magazynów. Mianownikiem jest suma mniejszych z wartości 10 i liczby dostępnych fragmentów po wszystkich próbach danego rodzaju. W tym korpusie każda próba ma mianownik 10.
- `marker_hit_at_10` i `interleaved_marker_hit_at_10` są udziałami prób ze znacznikiem, w których właściwa notatka trafiła do dziesiątki. Wyniki dotyczą syntetycznej geometrii. Trafność wyszukiwania słownego FTS5 mierzy osobno [skrypt FTS](../../../scripts/notes-n5-fts.py).
- `lookup_us` podaje p50, p95 i p99 sumy czasów wywołań API na zapytanie. Pomija łączenie, audyt, obliczenie wzorca i budowę indeksu. `full_scan_s` obejmuje przygotowanie i weryfikację prób. `build_s` mierzy budowę indeksów, a `elapsed_s` obejmuje cały pomiar danego układu do wypisania wyników.

Pomiar izoluje działanie indeksu, klasyfikacji i łączenia wyników. Odtwarza klasy z pliku i używa statycznej migawki widoczności. Nie obejmuje weryfikacji podpisów, zmian uprawnień w locie, podziału tekstu na fragmenty, modelu embeddingów, grafu ani pełnego wyszukiwania hybrydowego. Czasów `lookup_us` nie należy stosować do oceny limitu 400 ms dla ścieżki hybrydowej.

## Wyniki z 20 grudnia 2026

Apple M1, 16 GB, macOS 27.2.1, profil `test`, zmiany Notatek na bazie
`e7177ef8e`. [Wyniki poszczególnych prób](wektory.json) obejmują 22 000 zapytań.
Z 2 600 000 trafień sprawdzonych przed skróceniem listy każde należało do zakresu
danego czytelnika. Wszystkie 1 400 zapytań z pustym zakresem zwróciło pustą listę.
W każdym wariancie recall@10 względem pełnego przeglądu wyniósł 100%.

| Profil | Układ | p95 dla `marker` (ms) | p95 dla `near_hidden` (ms) |
|---|---|---:|---:|
| private | single | 6,518 | 6,499 |
| private | split | 0,655 | 0,51 |
| mixed | single | 9,343 | 9,265 |
| mixed | split | 2,966 | 2,359 |
| narrow | single | 6,549 | 6,53 |
| full | single | 11,366 | Brak ukrytych dokumentów |

W profilu `mixed` naprzemienne pobieranie trafień z magazynu wspólnego i osobistego
osiągnęło 70,32% dla `marker` i 63,775% dla `near_hidden`. Stąd wybór sortowania
według odległości tam, gdzie można ją porównać między magazynami. Próba dotyczy
syntetycznych wektorów o ośmiu wymiarach. Trafność dla zapytań w języku naturalnym
zależy też od wybranego modelu i treści notatek.

## Kolejność wyników

Po sprawdzeniu praw i wybraniu najlepszego fragmentu każdego dokumentu wyszukiwarka
łączy wyniki z osobistego i wspólnego magazynu w jedną listę. Porównuje odległości
tylko dla tego samego modelu i tej samej metryki. Gdy węzeł zmienił metrykę przed
utworzeniem drugiego magazynu, listy zachowują własną kolejność i przekazują wyniki
na przemian. Tak samo działa łączenie list z plikami projektu i list tekstowych.
Wynik hybrydowy projektu zależy od najlepszego trafienia w danym projekcie,
a ocena BM25 zależy od statystyk danego indeksu.
