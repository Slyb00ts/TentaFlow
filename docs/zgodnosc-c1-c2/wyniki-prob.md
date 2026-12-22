# Wyniki prób

**Stan na 22 grudnia 2026 r.** Na jednym odizolowanym węźle testowym pokazano działanie obu rejestrów, Katalogu, ewidencji zadań AI i ochrony tekstu. To demonstracja na fikcyjnych danych, a nie odbiór. Nie potwierdza progu 99,5% ani kompletności ewidencji C.2.1 w środowisku użytkownika.

| Warunek | Wartość |
| --- | --- |
| Komputer | macOS, Apple M1 |
| Kompilacja | Profil `dev` |
| Wersje | Główna baza 248, protokół 36 |
| Dane | Fikcyjne osoby i dokumenty |

Zmiany dodane po tych próbach wymagają własnego sprawdzenia.

## Potwierdzone w przeglądarce

| Obszar | Co się udało |
| --- | --- |
| Rejestry | Edycja wpisów w Czynnościach i Naruszeniach z historią zmian. Powiązania z zasobami widoczne w obie strony. |
| Prawa | Nadanie i odebranie. Osobne prawa dają osobne odmowy. |
| Dwie osoby przy jednym wpisie | Wykrycie konfliktu zapisu z dwóch kont i połączenie obu propozycji |
| Pliki projektu | Różne pliki w jednym projekcie |
| Magazyn danych | Trzy wersje jednego pliku w lokalnym magazynie S3. Pierwsza z danymi osobowymi, druga bez nich, trzecia taka jak pierwsza. Starszą treść odczytano bez przywracania wersji. |
| Utrata dostępu | Po odebraniu prawa treść znika z ekranu. Wylogowanie usuwa otwarty podgląd także w drugiej karcie. |
| Pliki w czacie | Dwa dokumenty, 196 B i 189 B. Kolejne pytanie użyło tego samego źródła, a ewidencja wskazała tę samą wersję. |
| Ukrywanie danych | Rzeczywisty lokalny model Bielik 1.5B dostał znaczniki zamiast nazwiska i adresu |
| Eksport CSV | W osobnej, wcześniejszej próbie pełny plik zgadzał się z bazą w chwili porównania. Miał 253 zadania, 513 wywołań i 239 powiązań. |

## Pozostałe próby

| Obszar | Co sprawdzono | Czego to nie obejmuje |
| --- | --- | --- |
| Przywracanie danych w odpowiedzi | Osobno na Bieliku. Krótka odpowiedź oraz znacznik urwany limitem 13 tokenów. | Innych modeli i długich odpowiedzi |
| Spotkania | Kod skompilowano, bota osobno. Przeszły testy `meeting::hearing`, `flow_turn` i 12 testów pakietu `teams-bot`. | Bot nie dołączył do Teams i nie słuchał prawdziwych osób. Dawnych profili głosu nie usunięto. |
| TentaBus | Niewłaściwy JSON odrzucono, a poprawna wiadomość dostała numer pozycji (offset). Sprawdzono też HL7 FHIR w XML. | Ruchu produkcyjnego |
| Trening w ML Studio | Wbudowany silnik uruchomiono na kopii z 40 wierszami i 4 modelami | AutoGluon, modeli językowych i mowy |

W części prób RAG i API zamiast modelu działał kontrolowany odbiornik. Pokazał, jaki tekst i jakie wejścia przekazał TentaFlow. Detektor i Magazyn danych były prawdziwe. Taka próba nie mówi, jak zadziałają usługi produkcyjne.

## Odczyt skanu na Macu

Jedna lokalna próba „PaddleOCR (MLX)” z załadowanym modelem, na Macu z M1 i 16 GB pamięci obciążonym innymi zadaniami. Użyto fikcyjnych stron.

| Co sprawdzono | Wynik |
| --- | --- |
| Skan A4 w PDF, dwie strony | Odczytany bez błędu |
| Obraz PNG 544×704 | Pierwszy odczyt przerwany, bo GPU przekroczyło limit czasu. Drugi, uruchomiony ręcznie, udany po 31 s. |
| Źródło | Obie strony skanu mają osobne powiązania z dokładnie tą samą wersją w Katalogu |
| Ukrywanie danych | Wektoryzacja i streszczenie dostały ten sam tekst, 716 znaków, bez dwóch fikcyjnych imion i nazwisk oraz obu adresów e-mail |
| Zgodność tekstu | Po wyrównaniu odstępów zostały trzy błędy: „wytacznie” zamiast „wyłącznie”, „odbior” zamiast „odbiór” i „sktadania” zamiast „składania” |

Porównano tekst po ukryciu danych, więc próba nie ocenia odczytu ukrytych fragmentów. Odczyt nie był zgodny co do litery, a jedna próba nie dowodzi niezawodności. Po próbie zmieniono podział obliczeń modelu i komunikaty błędów, więc trzeba ją powtórzyć.

## Zajęte miejsce

Jednorazowy odczyt przez `dbstat`, przy stronie 4096 B i bazie w wersji 248.

| Co było w bazie | Liczba |
| --- | --- |
| Zadania AI | 269, w tym API 80, projekty 69, panel 48, czat 36, TentaBus 25, system 11 |
| Wywołania i ich powiązania z danymi | 548 i 295 |
| Zasoby, wersje i oceny | 42, 69 i 122 |
| Tabele `data_*` i `ml_*` z indeksami | 1 359 872 B, w tym 1 075 156 B samej treści |

Daje to około 4,94 KiB na zadanie. **To proporcja z jednej chwili, a nie przyrost, więc nie służy do prognozy.** Obejmuje też Katalog z ocenami, który nie rośnie równo z liczbą zadań.

Zdarzenia zmierzono w innej bazie. Tabela `run_events` z indeksami zajmowała 1 744 896 B przy 2499 zdarzeniach i 160 przebiegach.

Pomiar pomija oba rejestry z historią zmian, pliki, modele, dziennik WAL, Sync Ledger i pozostałe bazy. Własny przyrost zmierzysz według [instrukcji](wdrozenie.md#miejsce-na-dysku).

## Czego nie potwierdzono

- Co najmniej 99,5% w pełni chronionych wiadomości przy niezmienionej reszcie tekstu. Służy do tego [pomiar na własnym zbiorze](wdrozenie.md#pomiar-na-własnym-zbiorze).
- Pełnego C.2.1 w środowisku użytkownika, czyli wpisu dla każdego zadania ze wszystkich włączonych usług, także na GPU. Sposób podaje [mapa ścieżek ML](pokrycie-ml.md#3-jak-rozliczyć-wynik).
- Pracy bota na spotkaniu i ustalania mówiącego.
- Treningu AutoGluon, dostrajania modeli językowych i treningu mowy.
- Niezawodności i dokładności odczytu przez „PaddleOCR (MLX)”. Jest tylko [jedna lokalna próba](#odczyt-skanu-na-macu).
- Pracy kilku węzłów, usług produkcyjnych i migracji baz klienta.

Odbiór wymaga powtórzenia [kontroli](wdrozenie.md#kontrole-odbiorowe) na docelowej instalacji, z jej modelami, usługami i wersją programu.
