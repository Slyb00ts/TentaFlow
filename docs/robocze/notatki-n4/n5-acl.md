# N5. Uprawnienia i przyrostowe odczyty addonu Notatki

20 grudnia 2026 r. na Apple M1, macOS 27.2.1, SQLite 3.51.3, profil Rust `test` z włączonymi asercjami. Test przechodzi przez migracje addonu 001–018 i zapytania używane w produkcji. Plik tymczasowej bazy SQLite znika po zamknięciu połączenia. Rozmiar stron po załadowaniu wyniósł 1 442 275 328 B. Ustawienia połączenia to `cache_size=-65536` i `synchronous=NORMAL`. Załadowanie 200 tys. dokumentów zajęło 90,01 s, cały test 120,41 s.

## Sprawdzenie po migracji 024 z 21 grudnia 2026

Próba objęła 200 000 dokumentów. U każdego z 200 czytelników wynik zawierał
dokładnie 5800 oczekiwanych identyfikatorów. Odczyt zmiany po przeniesieniu
notatki trwał 1,12 ms w p95 z 400 prób. Próba trwała 162 s, równolegle z testami
Core. Wcześniejsze pomiary poniżej zachowują własne warunki wykonania.

Przy zmianie tytułu, treści lub ręcznych tagów rośnie `note_view.feed_seq`.
Indeks Markdown pobiera wiersze z tego zakresu. Lista, uprawnienia i wyszukiwarka
wiedzy nadal korzystają z obu pozycji, `notes.feed_seq` i `note_view.feed_seq`.
Dla przypięcia dokumentu z tagiem i odnośnikiem odczyt treści przez kolejkę
indeksu spadł z 200 015 do 0 bajtów, a liczba instrukcji przepisujących indeks
dokumentu z sześciu do zera. Sam zapis pinezki i przesunięcie kursora pozostają.

Aktualizacja starszej bazy przenosi oczekujące zmiany na pozycje, które miały
już w kolekcji. Próba zapisu wyniku ze starszej wersji wycofuje całą transakcję,
łącznie z pozycją kolejki. Przy kolejnym odczycie usługa pobiera aktualne dane.

## Odtworzenie

[Scenariusze w Rust](../../../tentaflow-core/addons/notes/src/access/scenarios.rs) korzystają z [korpusu N5](../notatki-n5/wyniki-korpusu.md) o ziarnie 501. Generator sprawdza jego skrót i maski czytelników. Potrzebne jest miejsce na korpus po rozpakowaniu oraz na plik SQLite. Z katalogu głównego repozytorium należy wykonać poniższe polecenia.

```sh
out=$(mktemp -d)
python3 scripts/notes-n5-corpus.py generate "$out/corpus.jsonl.gz"
gzip -dc "$out/corpus.jsonl.gz" > "$out/corpus.jsonl"
./scripts/build.sh test -p tentaflow-addon-notes --lib -- access::scenarios::differential_acl
NOTES_N5_CORPUS="$out/corpus.jsonl" ./scripts/build.sh test -p tentaflow-addon-notes --lib -- access::scenarios::organization_200_by_1000 --ignored --nocapture
```

## Zgodność odczytów

Krótki test różnicowy działa w zwykłym zestawie testów. Dla 10 autorów, 10 czytelników i 10 przypadków sprawdza odczyt i zapis. Niezależnie wyznacza oczekiwany dostęp na podstawie numerów osób i dokumentów. Porównuje go z odpowiedziami dla edytora i załączników (`access_stmt`), filtrami SQL odczytu i zapisu oraz listami odbiorców początkowej i kolejnych wysyłek (`reader_stmt`, `plan_fan_out`). Obejmuje nakładające się prawa bezpośrednie i dziedziczone, grupy, projekty, całą organizację, cofnięcie dostępu, wyjęcie z folderu, kosz i trwałe usunięcie.

Duży test używa profilu `mixed`. Każdy autor ma 800 prywatnych notatek, 100 dostępnych również dla następnej osoby, 40 grupowych, 40 z prawem zapisu dziedziczonym z nadrzędnego folderu projektu oraz 20 czytelnych dla organizacji. Projekty mają tych samych członków co odpowiadające im dziesięcioosobowe grupy. W bazie jest 40 000 aktywnych nadań, w tym 8000 dziedziczonych. Listy wszystkich 200 osób dały dokładnie po 5800 pozycji, łącznie 1 160 000. Zbiory identyfikatorów porównane z maskami obejmują 40 mln możliwych par użytkownik–dokument. Dodatkowo test sprawdził uprawnienia do zapisu, 38 400 odpowiedzi o dostępie oraz uzyskanie i utratę dostępu współpracownika po przeniesieniu pojedynczej notatki.

## Wyniki w milisekundach

Dla każdej operacji zebrano po jednej próbie na osobę. Odczyt zmiany po przeniesieniu zebrano w obie strony. Percentyle odpowiadają wartościom o randze zaokrąglonej w górę. Pomiary obejmują wykonanie zapytań i odczyt wyniku przez Rust. Wiersze dotyczące listy obejmują także dekodowanie jej rekordów. Czasy zapisu przeniesienia dotyczą aktualizacji SQL z wyzwalaczami. Poza zakresem są zarządzanie otwartymi sesjami, transport CBOR, renderowanie, wyszukiwanie w Core i obliczenia modeli. Podpisy grantów w tej bazie są danymi testowymi. Ich weryfikacja odbywa się w Core.

| Operacja | Próby | p50 | p95 | p99 |
|---|---:|---:|---:|---:|
| Pełna lista 5800 notatek | 200 | 136,5358 | 141,4011 | 157,7835 |
| Odczyt jednej notatki z uprawnieniami | 200 | 0,2812 | 0,3298 | 0,3609 |
| Sprawdzenie 192 par użytkownik–notatka | 200 | 3,0804 | 3,1826 | 3,4180 |
| Zapis treści i aktualizacja FTS | 200 | 0,6394 | 1,1195 | 2,0060 |
| Odczyt jednej zmiany po edycji | 200 | 0,7311 | 0,7789 | 0,8535 |
| Wybór zmiany do indeksowania | 200 | 0,2696 | 0,2962 | 0,3341 |
| Aktualizacja lokalnego indeksu pochodnego | 200 | 0,4732 | 1,4153 | 1,5275 |
| Odczyt jednej zmiany do wysyłki | 200 | 0,4065 | 0,4310 | 0,4716 |
| Przeniesienie do folderu projektu | 200 | 0,4682 | 0,5194 | 0,5803 |
| Powrót do prywatnych | 200 | 0,4488 | 0,4875 | 0,5480 |
| Odczyt zmian odbiorcy po przeniesieniu | 400 | 0,5901 | 0,6350 | 0,6972 |
| Manifest 16 prywatnych dokumentów | 200 | 2,0518 | 2,1275 | 2,2140 |
| Manifest 16 wspólnych dokumentów | 200 | 0,1538 | 0,1745 | 0,1795 |
| Treść i metadane 16 prywatnych dokumentów | 200 | 0,7739 | 0,9103 | 0,9568 |
| Treść i metadane 16 wspólnych dokumentów | 200 | 0,8250 | 0,9382 | 1,0935 |
| Weryfikacja rewizji 16 prywatnych dokumentów | 200 | 0,6231 | 0,6368 | 0,6640 |
| Weryfikacja rewizji 16 wspólnych dokumentów | 200 | 0,3318 | 0,3476 | 0,3638 |

W powyższym przebiegu zapytanie SQL pobierało treść całej strony 16 dokumentów naraz. Wersja testu przeznaczona do kolejnych przebiegów odtwarza wielkości porcji używane przez [Core podczas pełnego skanowania](../../../tentaflow-core/src/services/knowledge/addon_source.rs). W jednym wywołaniu pobiera 8 prywatnych lub 4 wspólne dokumenty wraz z dowodami udostępnienia. Zapytania o manifest i numery rewizji nadal obejmują 16 dokumentów. Dwie wartości w tabeli dotyczące treści opisują wcześniejszą próbę SQL na 16 dokumentach.

## Co ogranicza zakres pracy

Osobne gałęzie zapytania wybierają zmienione identyfikatory według indeksu sekwencji notatki i jej widoku. Następnie uprawnienia i zakres udostępnienia liczone są tylko dla tych identyfikatorów. Zgodne typy kolumn w obu częściach widoku `effective_note_shares` pozwalają SQLite użyć indeksów dla praw bezpośrednich i dziedziczonych. Po każdej edycji test wymaga dokładnie jednego rekordu do odczytu i dalszego indeksowania. Po wyjęciu notatki z folderu sprawdza także osobny wpis o utracie dostępu.

Manifest przekazuje identyfikator dokumentu i numer rewizji. Addon dobiera rozmiar strony na podstawie sumy długości tytułu i treści w bajtach. Strona mieści do 8 MiB albo jeden większy dokument. Zmiany treści i uprawnień przesuwają licznik listy. Zmiany metadanych używanych wyłącznie w indeksie mają osobny licznik lokalny. Aktualizacja licznika folderu pozostawia rewizje sąsiednich dokumentów bez zmian. Pełny odczyt pozostaje najdroższą operacją w tym przebiegu, dlatego warto mierzyć go osobno przy pierwszym otwarciu panelu.

## Weryfikacja uprawnień w Core przez WASM

[Próba z podpisanymi grantami](../../../tentaflow-core/src/addon/knowledge/scale.rs) uruchamia
skompilowany addon Notatki na korpusie `mixed` opisanym wyżej. Wymaga osobnego procesu z własną
tożsamością węzła. Po przygotowaniu pliku JSONL można ją uruchomić poniższym poleceniem.

```sh
NOTES_N5_CORPUS="$out/corpus.jsonl" ./scripts/build.sh test --locked -p tentaflow-core --lib -j 4 -- \
  --exact addon::knowledge::scale::signed_organization_search_and_revocation \
  --ignored --nocapture --test-threads=1
```

W przebiegu z 20 grudnia na bazie `e7177ef8e` z lokalnymi zmianami Notatek utworzenie 200 000
dokumentów i 40 000 podpisanych udziałów trwało 67,49 s. Pierwsze zbudowanie wspólnego indeksu
zajęło 27,05 s, a dwa kolejne skany tego samego zakresu po 1,18 s. Każdy z trzech czytelników
(0, 57 i 199) miał 800 dokumentów w indeksie prywatnym. Zestaw 5800 widocznych identyfikatorów
był za każdym razem zgodny z maską generatora. Przygotowanie takiego zestawu trwało od 293,66 do 294,52 ms.

Po zbudowaniu indeksów 264 zapytania o znaczniki zwróciły dokładnie oczekiwane identyfikatory
lub pustą listę. Mediana wyniosła 9,64 ms, p95 13,69 ms, a p99 27,40 ms. Pomiar obejmuje
wyszukanie tekstu i kontrolę praw w Core. Czas rysowania w przeglądarce i praca modeli są mierzone
osobno. Po cofnięciu udziału kolejne zapytanie pominęło wskazany dokument, zachowując dostęp
do sąsiedniego dokumentu tego samego autora.
