# Wyniki prób

**Stan na 23 grudnia 2026 r.** Na jednym odizolowanym węźle testowym pokazano działanie obu rejestrów, Katalogu, ewidencji zadań AI i ochrony tekstu. To demonstracja na fikcyjnych danych, a nie odbiór. Nie potwierdza progu 99,5% ani kompletności ewidencji C.2.1 w środowisku użytkownika.

| Warunek | Wcześniejsze próby | Próby z 22 i 23 grudnia (CET) |
| --- | --- | --- |
| Główna baza | 248 | 249, a po połączeniu zmian 250 |
| Protokół | 36 | 36 |
| Kompilacja | Profil `dev` | Profil `dev`, próby na bazie 250 już po połączeniu zmian |
| Komputer | macOS, Apple M1 | macOS, Apple M1 |
| Dane | Fikcyjne osoby i dokumenty | Fikcyjne osoby i dokumenty |

Po połączeniu zmian, na bazie 250, sprawdzono [mowę, przebudowę grafu wiedzy i znaczniki w odpowiedzi](#próby-na-bazie-250). Na bazie 249 potwierdzono [dwa scenariusze](#próby-na-bazie-249). Pozostałych prób nie powtórzono na bazie 250.

## Próby na bazie 250

Węzeł uruchomił się po migracji 250 i działał także po ponownym uruchomieniu.

### Synteza i rozpoznawanie mowy

Użyto głosów systemowych macOS, polskiego Zosia i angielskiego Samantha, oraz lokalnego modelu Whisper. Wywołania szły przez API.

| Co sprawdzono | Wynik |
| --- | --- |
| Tekst z nazwiskiem i adresem e-mail | W miejscu obu danych głos czyta „ukryto”. Zadanie ma oznaczenie danych osobowych wykrytych przez detektor. |
| Tekst bez danych osobowych | Głos czyta całość, a zadanie ma wynik „brak danych osobowych” |
| Dwa głosy użyte jednocześnie | Każde zadanie wskazuje własny głos i jego wersję |
| Rozpoznanie polskiego i angielskiego nagrania | Tekst zgodny z nagranym. Zadanie wskazuje wersję modelu, a obecność danych osobowych jest nieznana, bo detektor nie słucha nagrań. |

Pierwsza próba wykryła błąd. Program usuwał z tekstu znak `@` przed szukaniem danych osobowych, więc adres e-mail trafiał do głosu, a zadanie pokazywało brak danych. Tabela podaje wynik po poprawce. Nagrania z adresami i numerami wykonane wcześniej sprawdź ręcznie.

### Przebudowa grafu wiedzy bez ponownego OCR

Zamiast modeli tekstowych działał kontrolowany odbiornik.

| Co sprawdzono | Wynik |
| --- | --- |
| Skan PDF, którego graf wcześniej się nie zbudował | Graf gotowy, bez nowego zadania OCR |
| Pięć plików TXT, DOCX i PDF z takim samym błędem | Cztery grafy gotowe, bez nowego zadania OCR. Piąty plik wymaga ponownego indeksowania. |
| Dane osobowe w zapytaniach do modeli | Żadne z 23 zapytań dla pięciu plików nie zawierało adresu e-mail ani numeru z 11 cyfr |

Piąty plik zindeksowano, gdy detektor ukrywał w nim inny fragment niż dziś. Zapisany wektor nie pasował więc do obecnego tekstu. Komunikat wskazuje w takim wypadku tylko zmianę modelu, ale podana w nim czynność, czyli ponowne indeksowanie, jest właściwa.

### Znacznik w odwrotnych apostrofach

Odbiornik odsyłał dokładnie to, co dostał. Znacznik, który był jedyny w swoim wierszu, wrócił jako prawdziwy adres. Gdy w wierszu był jeszcze drugi znacznik, w odpowiedzi zostało `[ukryto]` w obu miejscach. Tak samo było w bloku kodu.

## Próby na bazie 249

### Czat z dwoma plikami

Rzeczywisty model Bielik 4.5B dostał dwa pliki TXT, 196 B i 189 B. Zadano dwa pytania, a drugie powtórzono.

| Co sprawdzono | Wynik |
| --- | --- |
| Wersje plików | Te same we wszystkich trzech wykonaniach |
| Treść wysłana do modelu | Trzy żądania zawierały pseudonimy w miejscu prawdziwego adresu |
| Odpowiedź dla pytającego | Adres przywrócono w drugiej odpowiedzi i w jej powtórzeniu |
| „Porównaj z plikiem” na karcie w Katalogu | Zgodne pismo, 196 B, dało wynik „Ta sama treść”. Po zmianie `.org` na `.net` rozmiar pozostał ten sam, a wynik brzmiał „Inna treść”. Porównanie odbyło się w przeglądarce, bez wysłania pliku. |

Model bez natywnej obsługi narzędzi może wypisać polecenie w treści odpowiedzi. Taki zapis nie potwierdza uruchomienia narzędzia. Rzeczywiste kroki pokazują Zdarzenia.

Próba dotyczyła jednego modelu i dwóch krótkich plików. Nie dowodzi, że detektor znajdzie wszystkie dane w innych tekstach.

### Skan PDF w projekcie

Z pliku odczytano 749 znaków. Przetwarzanie powtórzono przy otwartym podglądzie.

| Co sprawdzono | Wynik |
| --- | --- |
| Otwarty podgląd | Odświeżył się bez klikania |
| Wyszukiwanie i oryginał | Osoba uprawniona zobaczyła prawdziwe dane |
| Pobranie pliku | Plik identyczny z oryginałem |
| Wygaśnięcie dostępu | Projekt zniknął razem z plikiem |

## Potwierdzone w przeglądarce

Wcześniejsze próby na bazie 248.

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
| Trening w ML Studio | W panelu uruchomiono wbudowany silnik na kopii z 40 wierszami i 4 modelami | Treningu mowy. AutoGluon i modele językowe sprawdzono [osobno](#trening-z-prawdziwymi-usługami), bez panelu. |

W części prób RAG i API zamiast modelu działał kontrolowany odbiornik. Pokazał, jaki tekst i jakie wejścia przekazał TentaFlow. Detektor i Magazyn danych były prawdziwe. Taka próba nie mówi, jak zadziałają usługi produkcyjne.

## Trening z prawdziwymi usługami

Dwa testy automatyczne połączyły TentaFlow z usługami treningowymi Python uruchomionymi lokalnie na macOS, bez Dockera. Dane były syntetyczne.

| Co sprawdzono | Wynik |
| --- | --- |
| AutoGluon 1.4.0, 360 wierszy | Test zaliczony w 19,02 s. Potwierdzono 11 z 11 modeli, bez FastAI. |
| Dostrajanie SmolLM2-135M-Instruct, 2 kroki | Test zaliczony w 32,25 s. Powstał rzeczywisty adapter LoRA, 4 938 648 B. |

Sprawdzono też sytuacje, w których trening nie powinien przebiegać zwyczajnie.

| Sytuacja | Zachowanie |
| --- | --- |
| Suma kontrolna zbioru inna niż zapowiedziana | Usługa odrzuca dane |
| Brak zgody TentaFlow na model przez 60 sekund | Model nie zaczyna się uczyć, a trening się kończy |
| Tylko jedna klasa w kolumnie docelowej | Trening kończy się błędem z podanym powodem |
| Zbyt krótkie teksty w zbiorze ewaluacyjnym przy dostrajaniu | Błąd przed rozpoczęciem uczenia |
| Brak opcjonalnej biblioteki FastAI | Usługa pomija ten model i zapisuje to w dzienniku |

Tych dwóch treningów nie powtórzono w panelu. Próby nie obejmują docelowego Linuxa, Dockera, kilku węzłów ani jakości wytrenowanych modeli.

## Odczyt skanu na Macu

Lokalne próby „PaddleOCR (MLX)” na Macu z M1 i 16 GB pamięci. Użyto dwustronicowego skanu i jednego obrazu z fikcyjnymi danymi.

| Co sprawdzono | Wynik |
| --- | --- |
| Skan A4 w PDF, dwie strony | Obie strony odczytane do końca, ale z trzema błędami. Model zapisał „wytacznie” zamiast „wyłącznie”, „odbior” zamiast „odbiór” i „sktadania” zamiast „składania”. |
| Dane osobowe w tym PDF | Oba nazwiska i oba adresy e-mail odczytane poprawnie |
| Obraz PNG 544×704 | Imię „Léo” straciło akcent. Pierwszy odczyt został przerwany, bo GPU przekroczyło limit czasu. Drugi, uruchomiony ręcznie, skończył się po 31 s. |
| Powtórka po poprawce obsługi GPU | Obie strony A4 i PNG odczytane do końca. Strony A4 zajęły 42,9 s i 40,0 s, a PNG 6,2 s. To czas samego silnika, bez reszty indeksowania. |
| Źródło | Obie strony skanu mają osobne powiązania z dokładnie tą samą wersją w Katalogu |
| Tekst po ponownej indeksacji PDF | Osoba uprawniona otworzyła „Tekst z indeksu” i zobaczyła 749 znaków, dokładnie takich, jakie zwrócił model |
| Ukrywanie danych po ponownej indeksacji | Odbiornik streszczenia dostał cztery pseudonimy, a wektoryzacja cztery napisy `[ukryto]`. Nigdzie tam nie było jawnych nazwisk ani adresów e-mail. |
| Pobranie oryginału | PDF zgodny bajt w bajt, 158 639 B |

Strona odczytana do końca może zawierać błędy. Nazwiska, numery i kwoty trzeba porównać z oryginałem. Kilka prób na tych samych stronach nie dowodzi dokładności ani tego, że GPU nie przekroczy ponownie limitu czasu.

Plik zaindeksowany wcześniej sam się nie poprawi. Trzeba użyć „Indeksuj ponownie”.

## Porównanie modeli OCR

Pomiar z 22 i 23 grudnia objął 10 konfiguracji i 21 obrazów z 11 próbnych stron. **Wyniki nie uzasadniają obecnie wymiany modelu.**

| Model | Błędne znaki w całym tekście | Poprawne nazwiska | Poprawne adresy e-mail |
| --- | --- | --- | --- |
| PaddleOCR-VL, obecna wersja | 3,35% | 36 z 73 | 37 z 37 |
| Apple Vision | 10,22% | 53 z 73 | 36 z 37 |
| Tesseract, 6 języków | 8,24% | 49 z 73 | 29 z 37 |
| PaddleOCR-VL 1.6 | 13,68% | 41 z 73 | 35 z 37 |

Obecny PaddleOCR-VL jako jedyny odczytał poprawnie także wszystkie telefony, numery i kwoty. Pozostaje modelem do odczytu stron, a Apple Vision do klasyfikacji plików. Wersja 1.6 nie odczytała jednej strony w żadnej rozdzielczości i wymaga osobnej próby.

**Ograniczenia pomiaru**

- Dane były fikcyjne, a dziesięć stron miało po dwa warianty, więc te same nazwiska liczono więcej niż raz.
- Każdą konfigurację uruchomiono raz. Różnica kilku nazwisk nie wystarcza do wskazania lepszego modelu.
- Zestaw nie zawierał pisma szeryfowego i odręcznego, pieczątek ani zdjęć. Słabą jakość skanu symulowano.
- Obie wersje PaddleOCR-VL miały limit 768 tokenów na stronę. Domyślny limit w aplikacji to 8192.
- Pomiar nie określa, ile danych osobowych TentaFlow znajdzie w rzeczywistych dokumentach.

Następna próba powinna objąć rzeczywiste skany z tekstem wzorcowym sprawdzonym przez człowieka.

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

- Co najmniej 99,5% w pełni chronionych wiadomości przy niezmienionej reszcie tekstu. Służy do tego [pomiar na własnym zbiorze](wdrozenie.md#pomiar-na-własnym-zbiorze). Tryb „Tylko lokalnie” określa miejsce przetwarzania i nie gwarantuje wykrycia wszystkich danych.
- Komunikatów o bieżącym błędzie RAG oraz odebrania dostępu do źródła w trakcie odpowiedzi, na działającym węźle po połączeniu zmian. Samo odebranie dostępu sprawdzają testy automatyczne.
- Widoczności dawnych wyników agentów po migracji 250 w panelu. Reguły sprawdzają testy automatyczne.
- Syntezy mowy przez silniki inne niż głosy systemowe macOS.
- Pełnego C.2.1 w środowisku użytkownika, czyli wpisu dla każdego zadania ze wszystkich włączonych usług, także na GPU. Sposób podaje [mapa ścieżek ML](pokrycie-ml.md#3-jak-rozliczyć-wynik).
- Pracy bota na spotkaniu i ustalania mówiącego.
- Treningu AutoGluon i dostrajania modeli językowych na docelowym Linuxie, w Dockerze i z panelu. Są tylko [lokalne testy na macOS](#trening-z-prawdziwymi-usługami).
- Treningu mowy.
- Niezawodności i dokładności odczytu przez „PaddleOCR (MLX)”. Są tylko [lokalne próby na kilku stronach](#odczyt-skanu-na-macu).
- Pracy kilku węzłów, usług produkcyjnych i migracji baz klienta.

Odbiór wymaga powtórzenia [kontroli](wdrozenie.md#kontrole-odbiorowe) na docelowej instalacji, z jej modelami, usługami i wersją programu.
