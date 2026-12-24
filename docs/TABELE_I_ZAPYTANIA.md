# Tabele i zapytania: uruchomienie, prawa, kopie spisu, bezpieczeństwo

Dokument dla administratora serwera. „Tabele i zapytania” trzyma tabele jako pliki
w Magazynie danych i odpowiada na zapytania SQL. Te same tabele czytają i zapisują
dwa programy, Trino i Spark, bez kopiowania danych.

## Co jest potrzebne

- Linux z Dockerem 28 albo nowszym i wtyczką Compose. Konto, na którym działa
  TentaFlow, musi mieć prawo do Dockera.
- Działający Magazyn danych na tym samym serwerze.
- Około 16 GB pamięci dla programów i 8 GB miejsca na ich obrazy.
- Dostęp do internetu przy pierwszym włączeniu, żeby pobrać obrazy.

Aplikacja działa na jednym serwerze. Konsola innego węzła przekazuje jej żądania.

## Programy

| Program | Do czego służy | Wersja |
| --- | --- | --- |
| Trino | odpowiada na zapytania | 484 |
| Spark | wykonuje gotowe zadania na tabelach | 4.1.4, z plikami Iceberg 1.12.0 |
| Lakekeeper | spis tabel | 0.15.3 |
| PostgreSQL | baza spisu | 17 |

Wszystkie są na licencjach otwartych: PostgreSQL na własnej, pozostałe na Apache 2.0.
Wersje są przypięte sumą kontrolną obrazu i zmieniają się tylko z wersją TentaFlow.

## Włączenie i wyłączenie

Włączenie zakłada w magazynie bucket `tabele-i-zapytania`, trzy klucze do niego (po
jednym dla Trino, Lakekeepera i Sparka) i hasła programów. Nikt ich nie wpisuje
i nigdzie ich nie widać: są zaszyfrowane w bazie TentaFlow na tym serwerze.

Program sam pilnuje kontenerów. Gdy któryś padnie albo ktoś go zatrzyma, TentaFlow
uruchamia go ponownie, a aplikacja mówi, że chwilowo nie działa i dlaczego. To samo
dotyczy ponownego uruchomienia serwera i wyłączonego Magazynu danych.

Wyłączenie robi kopię spisu tabel i usuwa kontenery. Tabele i spis zostają. Odinstalowanie
usuwa także spis z serwera, ale zostawia bucket z plikami i kopiami spisu. Po ponownej
instalacji aplikacja znajduje ten bucket i proponuje przywrócenie spisu.

## Zbiory i prawa

Tabele są podzielone na zbiory, a prawa nadaje się do całego zbioru. Są trzy poziomy:
odczyt, zmiana danych i zarządzanie zbiorem. Każdy następny zawiera poprzedni.

Prawo można nadać osobie albo grupie. Wyjątkiem jest zbiór z danymi osobowymi: ma do
niego dostęp tylko osoba wpisana po nazwisku. Administrator aplikacji może nadać do
niego prawa, ale sam z tego powodu go nie czyta. Schemat, który nie ma zbioru (na
przykład wrócił z kopii spisu), traktujemy tak, jakby miał dane osobowe.

## Zapytania i ich granice

Zapytanie działa, dopóki osoba ma prawa, z którymi je zaczęła. Program sprawdza to
dwa razy na sekundę i przerywa zapytanie, gdy:

- odebrano prawo do zbioru albo do aplikacji,
- konto zostało wyłączone albo osoba się wylogowała,
- strona z wynikiem jest zamknięta od 15 sekund.

Granice ustawia administrator aplikacji:

| Granica | Na początku | Można ustawić |
| --- | --- | --- |
| Najdłuższy czas zapytania | 30 minut | 1 do 1440 minut |
| Wiersze w pobranym pliku CSV | 1 000 000 | 1000 do 10 000 000 |
| Pamięć na wszystkie zapytania razem | 8 GB | 4 do 1024 GB |
| Przechowywanie dziennika zapytań | 365 dni | 30 do 3650 dni |

Zmiana pamięci uruchamia Trino od nowa i przerywa trwające zapytania. Jedna osoba może
mieć naraz pięć zapytań.

Zapis przerwany w połowie, także przez pełny dysk albo zatrzymany magazyn, nie zmienia
tabeli. Zostają po nim niedokończone części plików, które magazyn sam usuwa po dwóch
dniach.

## Dziennik zapytań

Każde zapytanie ma wpis: kto, kiedy, do których tabel sięgnęło, czy je zmieniało, ile
wierszy zwróciło, jak długo trwało i jak się skończyło. Wpis powstaje, zanim zapytanie
ruszy. Treści zapytania ani danych w nim nie ma, bo w zapytaniu może być czyjś numer
PESEL. Ten sam numer (`trace`) stoi w dzienniku dostępu magazynu przy każdym pliku,
który zapytanie przeczytało.

## Kopie spisu tabel

Pliki w buckecie są tabelami tylko dzięki spisowi: to on mówi, który plik jest
aktualnym stanem której tabeli. Dlatego TentaFlow raz na dobę zapisuje kopię spisu do
tego samego bucketu, do folderu `kopie-spisu`. Zostaje 14 ostatnich. Kopię można też
zrobić od razu.

Przywrócenie zatrzymuje zapytania na kilkanaście sekund. Najpierw powstaje kopia tego,
co jest teraz, potem kopia jest wczytywana obok, a dopiero cała i sprawdzona zajmuje
miejsce obecnego spisu.

**Kopia jest starsza niż dane.** Gdy po jej zrobieniu ktoś dopisał wiersze, przywrócony
spis pokazuje tabelę sprzed tej zmiany. Program sam porównuje spis z plikami i wypisuje
tabele, które:

- mają w magazynie nowszy stan,
- wskazują na plik, którego już nie ma, więc się nie otwierają,
- są w magazynie, a nie ma ich w spisie.

Przy każdej można wczytać ostatni stan. Jeśli po przywróceniu ktoś zdążył już zapisać
coś do starszego stanu tabeli, wczytanie ostatniego stanu pominie te zapisy. Program
podaje oba czasy, żeby było to widać przed decyzją.

## Tabele bez TentaFlow

Tabele są w otwartym formacie Apache Iceberg i czyta je każdy program, który go zna.
Przy każdej kopii spisu powstaje na górze bucketu zwykły plik `spis-tabel.json`. Jest
w nim zbiór i obecna nazwa każdej tabeli, jej folder, plik z ostatnim stanem i chwila
jego zapisu. Tabele usunięte, które można jeszcze przywrócić, są w osobnej części
z datą usunięcia. Haseł, kluczy ani adresów serwera w nim nie ma.

Plik z ostatnim stanem dołącza się w innym programie poleceniem `register_table` albo
otwiera wprost. Adresy w środku plików zawierają nazwę bucketu, więc po przeniesieniu
bucket musi się nazywać tak samo.

## Nowsza wersja programów

Nowe wersje przychodzą z nową wersją TentaFlow. Przy starcie program robi kopię spisu,
uruchamia nowe obrazy i sprawdza je zapytaniem. Gdy nie działają, wracają poprzednie
razem ze spisem sprzed zmiany, a aplikacja o tym mówi. Pliki tabel się nie zmieniają.
Poprzednich obrazów nie należy usuwać z serwera, dopóki nowe nie zadziałają.

## Bezpieczeństwo

- **Żaden program nie słucha na serwerze**, także na `127.0.0.1`. Kontenery są w osobnej
  sieci bez wyjścia na świat i bez adresu serwera. TentaFlow łączy się z nimi przez
  gniazdo plikowe w `/dev/shm`, w katalogu dostępnym tylko dla jego konta.
- **O prawach decyduje TentaFlow.** Trino pyta przed każdą czynnością, a brak odpowiedzi
  oznacza odmowę. W programach nie ma kont ani haseł domyślnych. Bez działającego
  TentaFlow odmawiają wszystkiego.
- **Bucket tabel jest zamknięty dla ludzi**, także dla administratora magazynu. Kto
  czytałby pliki wprost, ominąłby prawa do tabel. W Magazynie danych nie da się nadać
  do niego dostępu, zmienić jego ustawień ani usunąć kluczy programów.
- Klucz programu sięga tylko folderu z tabelami. Kopie spisu są poza jego zasięgiem.
