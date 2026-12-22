# N5. Korpus 200 × 1000 i referencja widoczności

19 grudnia 2026, Python 3.9.6, ziarno 501. Wykonano etap przygotowania danych z [planu pomiaru](plan-pomiaru.md). Wyniki dotyczą generatora i niezależnej referencji. Nie uruchamiano Core, modeli ani baz aplikacji. Test porównujący odpowiedzi Core z referencją wymaga jeszcze źródła wiedzy addonu.

## Odtworzenie

Z korzenia repozytorium, z samą biblioteką standardową Pythona, uruchomić [generator](../../../scripts/notes-n5-corpus.py) w nowym katalogu. Zapis odmawia nadpisania pliku. Polecenie `generate` już wykonuje kontrolę, a `verify` pozwala powtórzyć ją osobno.

```sh
out=$(mktemp -d)
python3 scripts/notes-n5-corpus.py generate "$out/notes.jsonl.gz"
python3 scripts/notes-n5-corpus.py verify "$out/notes.jsonl.gz"
```

Dwa niezależne przebiegi dały identyczne bajtowo pliki gzip o rozmiarze 11 749 369 B. SHA-256 nieskompresowanego JSONL wynosi `1585f241cb0d5270af3383d7547512db50f0f91b23a329624a29c692593bd81f`. Kontrola wymaga tego skrótu, dzięki czemu zmiana generatora lub kolejności rekordów nie przejdzie niezauważona.

## Wynik

Wygenerowano 200 000 dokumentów. Każdy autor ma 600 tekstów po 30 słów, 350 po 250 i 50 po 2000. Dla każdej notatki porównano zbiory czytelników wynikające z udostępnień z oczekiwanym rozkładem ustalonym według numerów dokumentów i właścicieli. Porównania masek obejmują 160 mln decyzji o widoczności w czterech wariantach.

| Wariant | Osobiste w całej organizacji | Wspólne w całej organizacji | Widoczne osobiste + wspólne na osobę |
|---|---:|---:|---:|
| private | 200 000 | 0 | 1000 + 0 |
| mixed | 160 000 | 40 000 | 800 + 5000 |
| narrow | 0 | 200 000 | 0 + 2000 |
| full | 0 | 200 000 | 0 + 200 000 |

W wariancie mieszanym dla 39 800 uporządkowanych par różnych osób potwierdzono brak dostępu do pierwszego dokumentu drugiej osoby i dostęp do ostatniego. Referencja uwzględnia nakładanie się udostępnień, utratę członkostwa w grupie, cofnięcie ostatniego grantu, nieznaną grupę, nieważny grant i kosz. W próbie negatywnej zmieniono jednocześnie grant i maskę pierwszej prywatnej notatki na dostęp całej organizacji. Weryfikacja zatrzymała się na rekordzie `000000` w wariancie `mixed` przed kontrolą skrótu pliku.

## Jak odczytać dane

Każdy wiersz JSONL niesie jeden dokument z kluczem `(source, doc_id)`. Po literze `n` w identyfikatorze są trzy cyfry właściciela i trzy cyfry pozycji od 000 do 999. Pole `marker` to unikalne słowo z treści, `entity` i `fact` opisują syntetyczną encję i zdanie. Powtarzalność akapitów sprzyja trafieniom w pamięć podręczną. Udział takich trafień należy raportować przy pomiarze modeli.

Do jednego przebiegu wybrać jeden wariant z `grants`. Numery użytkowników liczą się od zera, a numer grupy to iloraz całkowity numeru użytkownika przez 10. Wartości `valid` i `revoked` modelują stan decyzji w referencji. Produkcyjne granty musi wystawić Core. Pole `readers` pozostaje po stronie porównującej wyniki. Czytelnik o numerze `u` powinien mieć dostęp, gdy `int(row["readers"][case], 16) & (1 << u)` jest różne od zera. Nie należy indeksować pól kontrolnych ani używać ich do nadawania dostępu.
