# Katalog danych: pliki S3 i zakres możliwy dla TentaNas

Część S3 jest wdrożona w kodzie. Część o TentaNas to analiza, w TentaNas nic nie zmieniono.

## Pliki S3 w Katalogu

Węzeł, który przechowuje bucket, sam wpisuje jego pliki do Katalogu danych organizacji i oddaje je lokalnemu detektorowi. Nie trzeba niczego uruchamiać ani oznaczać. Nazwa bucketu, projektu ani pliku nie wpływa na ocenę.

| Pojęcie w Katalogu | Co nim jest w S3 |
| --- | --- |
| Zasób | Obiekt od pierwszego zapisu do usunięcia. Plik utworzony później pod tą samą nazwą jest nowym zasobem. |
| Wersja | Jeden trwały zapis. Ma losowy identyfikator, więc ponowne wysłanie tej samej treści jest nową wersją, a odtworzenie wolumenu z migawki nie nada starego identyfikatora innemu zapisowi. |
| Skrót | SHA-256 treści. Gdy treści nie da się odczytać, skrót opisu zapisu, wyraźnie oznaczony w manifeście (`"digest": {"record": powód}`) i na karcie zasobu. |
| Nazwa na liście | Ostatni człon klucza. Identyfikatory są tylko w szczegółach technicznych. |

**Kiedy powstaje wpis.** Co 15 sekund węzeł sprawdza znacznik zmian każdego bucketu. Nowe zapisy trafiają do Katalogu od razu. Po zmianie bucketu, nie częściej niż co 2 minuty, następuje też pełne porównanie stronami, które znajduje usunięte pliki. Bucket bez zmian jest porównywany raz na godzinę. Jeden bucket dostaje najwyżej 5 sekund na turę, a po długim porównaniu odpoczywa 20 razy dłużej, niż ono trwało. Pierwsze porównanie po starcie obejmuje pliki, które już były w bucketach.

**Czego nie da się przeczytać.**

| Sytuacja | Wpis w Katalogu |
| --- | --- |
| Klucz ma tylko klient (SSE-C) | Stały wpis z opisu zapisu i ocena „nie odczytano” z tym powodem. Do Katalogu nie trafia nawet suma kontrolna treści. |
| Plik większy niż 50 MiB | Jak wyżej, z powodem przekroczenia limitu. Plik nie jest otwierany. |
| Chwilowa awaria odczytu | Pierwsza nieudana próba niczego nie zmienia, zostaje poprzednia wersja. Dopiero gdy kolejne pełne porównanie też nie odczyta pliku, powstaje jeden wpis z opisu zapisu. Następne próby nie dodają ani zasobów, ani wersji. Gdy odczyt się uda, dochodzi jedna wersja z prawdziwym skrótem. |

**Co jest pomijane.** Buckety innej organizacji niż instancja, buckety przechowywane na innym węźle (wpisuje je tamten węzeł), archiwum dziennika dostępu TentaFlow, instancje zatrzymane, puste obiekty `folder/`, którymi programy oznaczają foldery, i klucze zawierające znak NUL. Podczas wstrzymania zapisów do migawki bucket czeka na swoją kolej.

**Prawa.** Detektor czyta pliki w procesie TentaFlow i niczego nie wysyła poza węzeł. Tuż przed wydaniem treści węzeł jeszcze raz sprawdza, czy instancja działa, a bucket ma tego samego właściciela, organizację i węzeł. Po zmianie nie czyta ani bajtu, a zatrzymanie instancji przerywa odczyt na najbliższym bloku. Zapis w Katalogu nie daje dostępu do pliku. „Otwórz plik” i „Otwórz tę wersję” widać tylko przy wersjach, które Magazyn danych pozwala otworzyć tej osobie, a po kliknięciu sprawdza on prawa jeszcze raz. Bieżący plik wymaga `s3:GetObject`, poprzednia wersja `s3:GetObjectVersion`. W drugą stronę strona pliku pokazuje ocenę i odnośnik tylko osobie z prawem `compliance.catalog.read`, która może odczytać tę wersję w S3. Logi zawierają identyfikatory bucketu i zapisu, bez kluczy i treści.

### Przejścia między stroną pliku a Katalogiem

**Ze strony pliku do Katalogu.** Karta „Ocena danych” jest na stronie bieżącej wersji i każdej poprzedniej, którą dana osoba może otworzyć. Serwer podaje identyfikator zapisu, a Katalog szuka wersji z tym samym identyfikatorem. Klucz, nazwa i skrót treści nie wystarczają do dopasowania. Otwarcie poprzedniej wersji nie powoduje odczytania jej treści do oceny.

| Poprzednia wersja | Co widać |
| --- | --- |
| Oceniona, gdy była bieżąca | Jej własna ocena i „Pokaż w Katalogu danych”, które otwiera tę wersję. |
| Wpisana do Katalogu, ale nadpisana przed oceną | „Brak oceny” z wyjaśnieniem i odnośnik do tej wersji. |
| Nadpisana, zanim węzeł ją zobaczył, albo starsza niż Katalog | „Brak oceny” z wyjaśnieniem, bez odnośnika. Ta wersja nie dostanie już oceny. |
| Z pliku usuniętego, pod którego nazwą jest nowy | Ocena z historii usuniętego zasobu. Ocena nowego pliku nie jest z nią łączona. |
| Katalog nie odpowiedział albo brakuje zmian z innych węzłów | „Ocena niedostępna”. |

**Z Katalogu do pliku.** Każda wersja na karcie zasobu otwiera dokładnie ten zapis, którego dotyczy jej ocena. „Otwórz plik” w nagłówku prowadzi do wersji, którą Katalog uważa za bieżącą, a „Otwórz tę wersję” w sekcji „Wersje i historia ocen” do każdej innej. Adres strony pliku zawiera identyfikator zapisu. Węzeł szuka go w podanym buckecie i pod podanym kluczem przy każdym odczycie strony, także przy odświeżaniu i przed pobraniem.

**Kiedy widać przyciski.** Karta zasobu pyta Magazyn danych jednym żądaniem (`ObjectOpenableRequest`) o wszystkie widoczne wersje, do 100 naraz. Odpowiada węzeł, który trzyma bucket. Używa tej samej kontroli co przy otwieraniu pliku, osobno dla każdej wersji, razem z regułami bucketu i warunkami na etykietach. Dopóki nie ma odpowiedzi, przycisków nie ma. Nie ma ich też wtedy, gdy osoba nie ma prawa, wersji już nie ma, instancja jest wyłączona albo węzeł nie odpowiada. Odpowiedź nie mówi, który z tych powodów zaszedł, i nie podaje miejsca pliku osobie, która niczego w nim nie otworzy. Po „Pokaż więcej” i po zmianie praw karta pyta ponownie.

| Co się stało z plikiem | Co widać po przejściu |
| --- | --- |
| Nic | Bieżący plik. |
| Nadpisany, bucket przechowuje wersje | Ta sama treść, opisana jako poprzednia wersja. |
| Usunięty, bucket przechowuje wersje | Każda zachowana wersja otwiera się z karty usuniętego zasobu. W nagłówku karty nie ma przycisku. |
| Usunięty i utworzony od nowa pod tą samą nazwą | Wersje starego zasobu prowadzą do starych zapisów. Nowy plik ma osobną kartę. |
| Zapis zniknął po pokazaniu przycisku albo przy otwartej stronie pliku | „Tej wersji pliku już nie ma”. Żaden inny plik się nie otwiera. |

Usunięty plik bez oceny ma na karcie „Brak oceny”, bo nikt go już nie odczyta.

### Pierwsze uruchomienie po aktualizacji

- Baza każdego bucketu przechodzi do schematu **v9** (`versions.object_id`). To dodanie jednej pustej kolumny, więc czas nie zależy od liczby plików. Wierszy się nie przepisuje: obiekt zapisany przed v9 bierze tożsamość ze swojego bieżącego zapisu i zachowuje ją przy następnych nadpisaniach.
- Migrację wykonuje proces, który otwiera wolumen. Uruchomienie instancji otwiera po kolei wszystkie jej buckety, więc wszystkie przechodzą na v9 przy pierwszym starcie. Instancja, która jest wyłączona, przejdzie dopiero po włączeniu, a bucket spoza rejestru przy jego przejęciu.
- **Starsza wersja TentaFlow odmówi otwarcia bazy v9.** Przed aktualizacją zrób migawkę wolumenu, jeśli powrót do starszej wersji ma być możliwy.
- Potem działa pierwsze porównanie. Każdy plik do 50 MiB jest raz odczytany w całości, a każdy wpis to osobny trwały zapis w bazie platformy i operacja synchronizacji. Przy milionach plików potrwa to długo i będzie widoczne w obciążeniu dysku.

### Ograniczenia

- Katalog wpisuje i ocenia tylko bieżący zapis. Zachowuje wersje, które zobaczył. Zapis nadpisany wcześniej i wersje sprzed pierwszego porównania nie mają wpisów, a ich treść nie jest odczytywana wstecz.
- Bucket bez wersjonowania nie zachowuje nadpisanej treści. Wcześniejsze wersje na karcie zasobu nie mają wtedy przycisku. Pobieranie idzie w takim buckecie po nazwie pliku, dlatego strona sprawdza zapis tuż przed otwarciem odnośnika. Zostaje ułamek sekundy, w którym ktoś może podmienić plik. Odnośnik udostępniony innym zawsze pokazuje to, co leży pod nazwą.
- Plik zaszyfrowany kluczem klienta ma przycisk, gdy osoba ma prawo odczytu, ale strona pliku powie, że do otwarcia potrzebny jest ten klucz.
- W S3 nie ma przeniesienia pliku. Kopia pod nową nazwą i usunięcie starej to nowy zasób oraz oznaczenie starego jako usuniętego.
- Skasowanie bucketu oznacza jego pliki jako usunięte na węźle, który je wpisał. Gdy bucket wcześniej przejął inny węzeł, a pierwszy już nie działa, wpisy pozostaną widoczne.
- Skrót treści pliku szyfrowanego przez serwer (SSE-S3) leży w bazie platformy. Osoba czytająca Katalog może sprawdzić, czy plik ma treść, którą już zna.
- Odczyt na potrzeby oceny jest w ewidencji zadań AI. Nie ma go w dzienniku dostępu S3, bo nie jest żądaniem klienta.
- Żadna ścieżka Flow, treningu ani indeksowania nie czyta dziś obiektów S3 wewnątrz TentaFlow. Program, który pobiera plik przez API S3 i sam wywołuje model, nie wskazuje wersji z Katalogu.

## TentaNas: co można objąć odpowiedzialnie

TentaNas udostępnia dyski. Pliki zapisują klienci SMB i NFS, a TentaFlow nie pośredniczy w tych zapisach. Dlatego nie da się przenieść rozwiązania z S3 wprost.

| Warunek | S3 | TentaNas |
| --- | --- | --- |
| Kto zapisuje | Serwer TentaFlow | Samba, serwer NFS, każdy proces na hoście |
| Stała tożsamość pliku | Identyfikator obiektu | Ścieżka albo i-węzeł. Wiele programów zapisuje przez plik tymczasowy i zmianę nazwy, co zmienia i-węzeł tego samego dokumentu. |
| Niezmienna wersja | Każdy zapis | Tylko migawka ZFS. Bieżący plik może się zmienić w trakcie odczytu. |
| Informacja o zmianie | Licznik w bazie bucketu | Brak wspólnego źródła. Dziennik dostępu jest opcjonalny i służy audytowi. |
| Prawo odczytu | Silnik w procesie TentaFlow | Konto usługi zwykle nie czyta plików użytkowników. Helper ma zamkniętą listę poleceń bez odczytu treści. |
| Organizacja | Zapisana przy buckecie | Udział i macierz Elastic mają organizację, pula jest sprzętem węzła widocznym dla jego administratorów. |

**Można dodać bez odczytu plików.** Udział z ustaloną organizacją jako jeden zasób typu zbiór: tożsamość z GUID zbioru ZFS i identyfikatora udziału, wersja z GUID migawki. Stan „czeka na ocenę” lub decyzja osoby. Wykonalne, ale nie mówi nic o pojedynczych plikach, więc nie może pokazywać „nie wykryto”.

**Można dodać po osobnej decyzji.** Ocena plików z migawki ZFS wybranego udziału:

1. Administrator włącza ją dla konkretnego udziału. Domyślnie jest wyłączona.
2. Odczyt wyłącznie z `.zfs/snapshot/<nazwa>`, z migawki zatrzymanej do końca oceny.
3. Nowe polecenie helpera, które wydaje jeden zwykły plik z wskazanej migawki, z limitem rozmiaru, bez dowiązań symbolicznych i bez wyjścia poza udział. Wymaga przeglądu bezpieczeństwa, bo omija prawa plików.
4. Tożsamość z GUID zbioru, numeru i generacji i-węzła. Dokument zapisany przez zmianę nazwy będzie nowym zasobem i trzeba to powiedzieć w interfejsie.
5. Kolejne migawki porównywane po metadanych, treść czytana tylko dla zmienionych plików.

**Nie należy obejmować.** Bieżących plików bez migawki, udziałów macierzy Elastic (nie mają migawek, a mover przenosi pliki między dyskami), celów iSCSI i NVMe-oF (to urządzenia blokowe), zbiorów z zablokowanym kluczem, koszy `.recycle` i montowań z innych węzłów. Wolumenu S3 leżącego na TentaNas też nie: jego pliki są już w Katalogu jako obiekty, a na dysku mają techniczne nazwy.

Rekomendacja: najpierw zasób typu zbiór dla udziału, a ocena plików z migawek jako osobny pakiet razem z autorem TentaNas.
