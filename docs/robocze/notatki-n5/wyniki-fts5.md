# N5. Referencja tekstowa SQLite FTS5 z filtrem czytelników

19 grudnia 2026. **Przy dostępie do około 1% trafień odrzucenie niedostępnych rekordów dopiero z globalnej pierwszej dziesiątki zachowało 1% oczekiwanych wyników.** Zastosowanie warunku widoczności przed limitem dało pełną zgodność z dokładnym rankingiem dla każdego użytkownika i każdego badanego wariantu.

To niezależny eksperyment SQL. W sprawdzonym kodzie [KnowledgeScope](../../../tentaflow-core/src/services/knowledge/scope.rs) obsługuje projekt. Nie znaleziono samodzielnego narzędzia mierzącego klasy ACL źródła addonu w Core lub TentaGrafie. [Istniejąca ścieżka wektorowa](../../../tentaflow-core/src/services/vector/doc_vectors.rs) przyjmuje filtr, ale sam filtr nie odwzorowuje ścieżki uprawnień N5. Nie uruchamiano Core, wyszukiwania wektorowego, grafu ani modeli. Wyniki nie oceniają budżetu p95 wyszukiwania hybrydowego.

## Pomiar

Jeden przebieg, Apple M1, macOS 27.2.1, Python 3.9.6, SQLite 3.54.0. [Pełny wynik](fts5.json) zawiera p50, p95, p99 oraz skrót [korpusu](wyniki-korpusu.md). Wczytanie, przygotowanie klas, indeksowanie i optymalizacja FTS5 trwały 6,595 s po weryfikacji pliku. Pomiar zapytania obejmuje wykonanie SQL i odebranie identyfikatorów w Pythonie, bez kontroli referencyjnej. Jedno połączenie, zapytania wykonywane po kolei po zbudowaniu list referencyjnych, bez czyszczenia pamięci podręcznej.

| Dostęp | Widoczne spośród 5 mln trafień tematów | p95 unikalnego słowa | p95 tematu | Recall@10 po odrzuceniu niedostępnych z globalnego top 10 |
|---|---:|---:|---:|---:|
| Prywatny | 25 133 (0,50%) | 0,091 ms | 7,65 ms | 0,5% |
| Mieszany | 145 081 (2,90%) | 0,084 ms | 9,26 ms | 0,5% |
| Wąski | 50 185 (1,00%) | 0,087 ms | 8,35 ms | 1,0% |
| Pełny | 5 000 000 (100%) | 0,124 ms | 79,48 ms | 100% |

- Każdy wariant obejmował 2000 wyszukań unikalnego słowa z własnej 30-wyrazowej notatki oraz 200 zapytań tematycznych, po jednym dla każdego czytelnika. Osiem tematów rozdzielono równomiernie. Te same dokumenty uczestniczyły w wielu odczytach.
- SQL przypisuje dokument do klasy wyznaczonej na podstawie grantów. Dla każdej osoby wybiera dozwolone klasy przed ograniczeniem wyników do 10. Wzorzec przechodzi pełny ranking tematu i odczytuje zweryfikowaną maskę czytelników z korpusu. Wszystkie 800 pierwszych dziesiątek były identyczne ze wzorcem, a wszystkie 8000 unikalnych słów wskazało właściwy dokument.
- Osobno wykonano 79 600 odczytów w wariancie mieszanym. Dla każdej z 39 800 uporządkowanych par osób zapytanie o prywatny znacznik drugiej osoby zwróciło pusty wynik, a o organizacyjny zwróciło dokładnie właściwy dokument.

Jeden indeks obejmował tytuły i treści wszystkich 200 tys. dokumentów. Użyto tokenizera `unicode61 remove_diacritics 2` jak w Notatkach. Statystyki BM25 są globalne, remisy rozstrzyga numer dokumentu. Powtarzalny tekst oraz kolejność według właściciela wzmacniają wpływ remisów, szczególnie w wariancie mieszanym. Wyniku dla późnego filtrowania nie należy przenosić liczbowo na inne korpusy. Eksperyment sprawdza widoczność identyfikatorów, a nie izolację statystyk rankingu ani wydajność osobnych magazynów.

## Powtórzenie

[Skrypt](../../../scripts/notes-n5-fts.py) tworzy własną tymczasową bazę, którą usuwa po zakończeniu. Wymaga Pythona z SQLite FTS5. W katalogu głównym repozytorium wykonać

```sh
out=$(mktemp -d)
python3 scripts/notes-n5-corpus.py generate "$out/corpus.gz"
python3 scripts/notes-n5-fts.py "$out/corpus.gz"
```
