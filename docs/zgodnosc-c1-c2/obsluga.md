# Ochrona danych w TentaFlow, przewodnik użytkownika

Przewodnik opisuje ekrany istniejące w kodzie. Prace są lokalne i trwają od rewizji `4fc30a658`. Co sprawdzono na węźle testowym, podają [wyniki prób](wyniki-prob.md). Instalację i ustawienia węzłów opisuje [wdrozenie.md](wdrozenie.md).

## Trzy miejsca w menu „Zarządzanie”

| Pozycja | Na jakie pytanie odpowiada |
| --- | --- |
| **Ochrona danych** | Kto użył modelu, na jakich danych i po co. Tu są też oba rejestry i ustawienia ochrony. |
| **Katalog danych** | Jakie pliki i zbiory mamy, w jakich wersjach i czy zawierają dane osobowe. |
| **Zdarzenia** | Co działo się krok po kroku po zadaniu pytania. |

Widzisz tylko te pozycje i zakładki, do których masz prawo. Komunikat „Brak dostępu” oznacza, że trzeba poprosić administratora organizacji.

## Zwykła praca

1. Dodaj plik do projektu, wyślij wiadomość w czacie albo wgraj plik do Magazynu danych tak jak dotychczas.
2. Na liście plików projektu zajrzyj do kolumny „Ocena danych”. „Czeka na ocenę” znaczy, że plik jest w kolejce.
3. Przycisk „Pokaż w Katalogu danych” otwiera kartę dokładnie tej wersji. Pojawia się, gdy masz prawo do Katalogu.
4. Jeśli czat lub trening się zatrzyma, przeczytaj komunikat zaczynający się od „Ochrona danych zatrzymała operację”. [Tabela na końcu](#gdy-coś-się-zatrzyma) podpowiada następny krok.

Program sam nie szuka danych osobowych w rozmowach i nie wstrzymuje odpowiedzi. Kto chce je ukrywać, wstawia do przepływu blok „Filtr PII” albo „Ochrona danych”. Tekst jest sprawdzany przed każdym wywołaniem modelu tylko wtedy, gdy osoba zarządzająca ochroną wybrała to w ustawieniach: zawsze w trybie „Tylko lokalny tekst”, a w trybie „Lokalnie i chroniony tekst poza węzłem” wtedy, gdy tekst opuszcza węzeł. Ten rozdział do końca opisuje tekst, który jest sprawdzany.

### Co dostaje model

| Element | Co czyta |
| --- | --- |
| **Lokalny detektor** | Pełny tekst wiadomości, dokumentu i odpowiedzi. Działa na węźle i wskazuje dane osobowe. |
| **Model tekstowy**, lokalny lub zdalny | Tekst ze znacznikami w miejscu wykrytych danych. To, co detektor przeoczył, zostaje w tekście. |
| **Model obrazu lub mowy** | Cały obraz, nagranie albo stronę dokumentu bez ukrywania. Detektor ich nie odczytuje, dlatego trafiają wyłącznie do modeli na tym węźle. |
| **Głos czytający tekst** | Tekst, w którym wykryte dane są ukryte na stałe. W ich miejscu słychać „ukryto”. |

W zwykłej odpowiedzi czatu znaczniki wracają do prawdziwych danych, także znacznik ujęty w odwrotne apostrofy, jeśli jest jedyny w swoim wierszu. W kodzie, linkach, wywołaniach narzędzi i odpowiedziach o wymuszonym formacie, na przykład JSON, zostaje `[ukryto]`. Danych z poleceń agenta, stron internetowych i dodatków nie da się przywrócić, bo są ukrywane na stałe. Sprawdzana odpowiedź pojawia się akapitami: każdy widać, gdy model go skończy. Odpowiedź, której nic nie sprawdza, pojawia się słowo po słowie.

### Dane z wiedzy, którą możesz czytać

Nazwiska, adresy i numery z treści projektów i innych źródeł wiedzy, do których masz prawo, widzisz w odpowiedzi w oryginale. Model dostaje w ich miejscu znaczniki.

- O osobę możesz zapytać po nazwisku. Szuka go w treści źródeł sam TentaFlow na tym węźle, a model układający zapytanie widzi znacznik. Źródło dodatku na innym węźle jest przeszukiwane bez nazwiska.
- Nazwisko w nazwie pliku lub źródła model dostaje ukryte na stałe, więc w tekście odpowiedzi stoi tam `[ukryto]`.
- Prawo do źródeł jest sprawdzane jeszcze raz przed pokazaniem odpowiedzi. Gdy je w tym czasie stracisz, odpowiedź zostanie zatrzymana, a to, co już było widać, zniknie z rozmowy. Wcześniejsze odpowiedzi z tych źródeł znikną z rozmowy po jej ponownym otwarciu.
- Zlecenie dla sub-agenta i jego wynik podlegają tym samym źródłom, z których korzystał agent. Prawo do nich jest sprawdzane za każdym razem, gdy wynik trafia do odpowiedzi, oraz na liście i w szczegółach w „Agenci”, zakładka „Przebiegi”. Bez niego widzisz status i powód zamiast treści, a wyszukiwarka takiej treści nie znajdzie. Gdy dostęp wróci, otwórz „Przebiegi” ponownie. Inne osoby, także administrator, nie zobaczą zlecenia ani wyniku. Własne polecenia widzisz zawsze.

Transkrypcja nagrania przechodzi kontrolę dopiero wtedy, gdy jej tekst trafia dalej do modelu tekstowego.

## Katalog danych

Pliki trafiają do Katalogu same, a ocenia je detektor działający na węźle. Dotyczy to plików, załączników i stron internetowych w projektach, zbiorów ML Studio i plików z Magazynu danych. Nazwa folderu ani pliku nie wpływa na wynik. Katalog pokazuje nazwy i oceny, bez treści.

Ocena należy do jednej wersji pliku. Zmieniona treść to nowa wersja, która czeka na własną ocenę. Czytane są PDF, Word, Excel, PowerPoint, obrazy i zwykły tekst, do 50 MiB na plik.

### Poprzednie wersje pliku w Magazynie danych

Strona pliku ma dwie osobne karty. „Ochrona przed usunięciem” mówi, czy plik można usunąć. „Ocena danych” mówi, czy wykryto w nim dane osobowe.

Po wybraniu wersji z listy „Poprzednie wersje” karta „Ocena danych” dotyczy dokładnie tej wersji, a „Pokaż w Katalogu danych” otwiera ją w Katalogu. „Brak oceny” oznacza, że wersji nie oceniono, gdy była bieżąca. TentaFlow nie odczytuje starszych wersji, żeby to uzupełnić.

Z karty w Katalogu wracasz do tej samej treści. „Otwórz plik” prowadzi do bieżącej wersji, a „Otwórz tę wersję” w sekcji „Wersje i historia ocen” do każdej wcześniejszej. Działa to także po podmianie albo usunięciu pliku, jeśli bucket przechowuje wersje. Przycisk widać tylko przy wersji, którą możesz otworzyć. Jeśli zniknie ona chwilę później, zobaczysz „Tej wersji pliku już nie ma”. Inny plik o tej samej nazwie się nie otworzy.

Aby porównać treść krótkiego pliku tekstowego, kliknij na jego stronie „Pokaż tekst”. Działa to też na stronie poprzedniej wersji. Tekst jest wczytywany dopiero po kliknięciu i widać go dokładnie tak, jak został zapisany, bez formatowania i klikalnych linków. Chowa go „Ukryj tekst”, przejście do innej wersji, podmiana pliku i utrata prawa do niego. Pokazać można tekst UTF-8 do 256 KiB, pozostałe pliki trzeba pobrać. Dziennik działań odnotowuje pokazanie tekstu tak samo jak pobranie.

### Przykład z jednym folderem

W projekcie „Umowy” leżą trzy pliki.

| Plik | Możliwy wynik | Co zrobić |
| --- | --- | --- |
| Cennik bez nazwisk | **Nie wykryto** | Nic. Odczytano cały tekst. |
| Umowa z imieniem, adresem i PESEL | **Wykryto dane osobowe** | Pamiętać o celu, gdy plik trafia do modelu. |
| Skan starego aneksu | **Odczyt częściowy** albo **Wykryto dane osobowe**, w obu przypadkach z powodem „Sprawdź poprawność odczytu z obrazu” | Otworzyć skan, porównać i zapisać decyzję. |

Każdy plik ma własną ocenę, więc folder może zawierać wszystkie trzy wyniki naraz. Detektor się myli. Może przeoczyć nazwisko i może oznaczyć zwykłe słowo. „Nie wykryto” opisuje wynik automatu i nie zastępuje sprawdzenia ważnego dokumentu.

### Skany i „Do sprawdzenia”

TentaFlow próbuje odczytać tekst ze zdjęć i stron PDF bez warstwy tekstowej. Odczyt z obrazu bywa niedokładny, dlatego taki plik zawsze czeka na sprawdzenie przez osobę. Przełącznik „Do sprawdzenia” zbiera również pliki nieodczytane, za duże, w nieobsługiwanym formacie i z niejednoznacznym wynikiem. Nagrania i filmy nie są odczytywane. Powód stoi przy każdej ocenie.

Dokument z tekstem i obrazami dostaje ocenę w dwóch krokach. Najpierw widać wynik dla tekstu z powodem „Obrazy czekają na odczyt tekstu”, a później wynik dla całości. Duży skan może czekać dłużej, ale nie wstrzymuje zwykłych dokumentów.

W plikach PNG z przezroczystością odczytywany jest też napis w kolorze tła. Pliki ocenione starszym sposobem albo starszym zestawem reguł wracają do kolejki same i mogą dostać inny wynik. Decyzje zapisane przez osobę pozostają. Jeśli plik projektu został „Nie odczytano”, a chcesz spróbować jeszcze raz, wczytaj go ponownie.

Osoba z prawem weryfikacji otwiera kartę i wybiera „Sprawdź ocenę”. Ma dwie możliwości, „Potwierdzam obecność danych osobowych” oraz „Sprawdzono i wykluczono obecność danych osobowych”. Potem wpisuje uzasadnienie i klika „Zapisz decyzję”. Decyzja dotyczy tej jednej wersji. Zmieniony plik dostaje nową wersję i nową ocenę, a poprzednie zostają w sekcji „Wersje i historia ocen”.

Gdy wersja ma kilka ocen, obowiązująca stoi pierwsza i ma znacznik „Bieżąca”. Nie zawsze jest to najnowsza:

| Co jest w historii | Co obowiązuje |
| --- | --- |
| Osoba potwierdziła dane osobowe | „Potwierdzono dane osobowe”. Żaden wynik automatu tego nie zmieni, może to zrobić tylko następna decyzja osoby. |
| Osoba wykluczyła dane osobowe, a detektor wskazał rodzaj danych, którego nie było w ocenach przy jej decyzji | „Wykryto dane osobowe”, aż osoba sprawdzi to ponownie. Taki wynik może też dotrzeć z innego węzła. |
| Osoba wykluczyła dane osobowe, a detektor wskazuje ten sam rodzaj danych | „Wykluczono po sprawdzeniu” |
| Nikt jeszcze nie podjął decyzji | Najnowszy wynik detektora |

Przy wykluczeniu karta wymienia „Kategorie wykluczone po sprawdzeniu”. Decyzję można zmienić, zapisując kolejną z uzasadnieniem. Komunikat „Dane zmieniły się podczas edycji” oznacza, że w tym czasie przybyła nowa ocena. Otwórz wpis ponownie i sprawdź ją przed zapisem.

## Zadania AI

Zakładka „Zadania AI” w Ochronie danych pokazuje każde zarejestrowane użycie modelu w organizacji. Karta zadania podaje konto, czas, użyte modele z wersjami, dane wejściowe z wersjami, kolejne wywołania i historię zmian.

Pod inicjatorem pojawia się „Wykonawca”, gdy model wywołał ktoś inny, na przykład addon lub usługa systemu. Szczegóły wywołania podają „Bezpośredni wykonawca”. Starsze próby mają tam „Nie zapisano przy tej próbie” i nie są uzupełniane. Taki wpis nie jest błędem i nie znaczy, że model wywołał inicjator.

Listy i karty pokazują nazwy kont, plików, modeli i usług. Gdy czegoś już nie ma albo nie masz do tego prawa, zobaczysz na przykład „Konto niedostępne” lub „Zasób niedostępny”. Pełne identyfikatory są tylko w zwiniętej części „Dane techniczne” i w plikach CSV.

Status „Wynik nieznany” oznacza, że praca zaczęła się, a potwierdzenie końca nie dotarło, na przykład po awarii węzła.

### Pliki dołączone w czacie

Przycisk „Załącz plik” przyjmuje najwyżej 5 plików tekstowych, każdy do 256 KB. Gdy plik jest pusty, za duży, nie jest tekstem w UTF-8 albo ma niedozwoloną nazwę, wiadomość nie trafia do modelu, a czat podaje powód.

| Pytanie | Odpowiedź |
| --- | --- |
| Co jest w Katalogu | Osobny wpis dla każdego pliku, z rodzajem i rozmiarem, np. „Plik z czatu · CSV”, oraz z własną oceną. Nazwy nadanej przez użytkownika tam nie ma, bo sama może być daną osobową. |
| Co jest na karcie zadania | Każdy plik, który dostał model. „Początek pliku” znaczy, że reszta nie zmieściła się w oknie modelu. „Treść pliku zmieniona w przepływie” znaczy, że wcześniejszy blok coś w niej ukrył lub poprawił. |
| Co przy kolejnym pytaniu w rozmowie | Pliki z wcześniejszych wiadomości są na karcie tylko wtedy, gdy model dostał je ponownie. |
| Co, gdy ten sam plik wyśle inna osoba | W jednej organizacji to ten sam wpis i ta sama wersja. Kto ją wysłał, pokazuje zadanie. |
| Kto widzi treść | Autor rozmowy. Wpis w Katalogu nie daje dostępu ani do treści, ani do rozmowy. |
| Jak przeczytać wysłany plik | Kliknij jego nazwę przy swoim pytaniu. Zobaczysz tekst w takiej postaci, w jakiej go wysłano, także wtedy, gdy model dostał tylko początek albo wersję zmienioną w przepływie. „Pobierz” zapisuje identyczny plik. Przycisku nie ma przy pliku ze starszej rozmowy, jeśli zachował się z niego tylko tekst. |
| Jak sprawdzić, czy masz ten sam plik | Na karcie w Katalogu kliknij „Porównaj z plikiem” i wybierz plik. Przeglądarka porówna treść na Twoim urządzeniu, bez wysyłania pliku. Zobaczysz „Ta sama treść” albo „Inna treść”. Nazwa pliku nie wpływa na wynik. |
| Gdzie jest ta treść | W rozmowie zapisanej w tej przeglądarce dla Twojego konta i organizacji. Na innym urządzeniu jej nie ma, a usunięcie rozmowy usuwa ją również stąd. |

Detektor sprawdza też nazwę pliku. Gdy znajdzie w niej dane osobowe albo ma wątpliwość, model widzi samo rozszerzenie i znacznik.

### Dane podane bez pliku

| Co trafiło do modelu | Co widać |
| --- | --- |
| Lista tekstów z API, dokumenty do oceny trafności | Wpis „Teksty przekazane do modelu” z wersją i oceną |
| Odpowiedzi narzędzi | Wpis „Wyniki narzędzi przekazane do modelu” z wersją i oceną |
| Obraz lub nagranie | Wpis „Obrazy przekazane do modelu” albo „Nagrania przekazane do modelu” z wersją i oceną „Nie odczytano” |
| Strona PDF z projektu | Wersja pliku i numer strony |
| Pojedyncza wiadomość, także z wklejonym dokumentem | Karta zadania z napisem „Nie wskazano zbiorów danych.” Konto, czas, model, jego wersja i oznaczenie danych osobowych są zapisane. |

Zmiana treści, kolejności lub podziału zestawu tworzy nową wersję. Ponowne wysłanie tych samych danych wskazuje wersję już zapisaną. Katalog przechowuje liczbę elementów, rozmiary i skróty. Treści nie da się z nich odtworzyć, a osoba mająca oryginał może potwierdzić zgodność.

Jeżeli dokument ma mieć własną wersję i ocenę, dodaj go do projektu, a plik tekstowy możesz też dołączyć w czacie przyciskiem „Załącz plik”. Wklejony do wiadomości jest sprawdzany, ale nie dostaje wpisu w Katalogu.

### Spotkania z botem

Kod przeszedł testy automatyczne, ale bot nie był jeszcze na prawdziwym spotkaniu. Szczegóły podaje [przewodnik administratora](wdrozenie.md#próbki-mowy-i-rozpoznawanie-na-spotkaniach).

| Co robi bot | Co widać |
| --- | --- |
| Słucha, czy ktoś mówi | „Wykrywanie mowy na spotkaniu”, jedno zadanie na nieprzerwany odcinek nasłuchu |
| Zamienia wypowiedź na tekst | „Transkrypcja”, osobne zadanie dla każdej wypowiedzi. Fragment odrzucony, na przykład za krótki, ma stan „Anulowano”. |

Nazwę mówiącego bot bierze z Teams, bez porównywania głosów. Gdy mówi kilka osób naraz albo Teams nie wskazuje jednej osoby, w transkrypcji jest „Nieustalony mówca”. Jeśli Teams nie podaje w danym połączeniu numerów źródeł dźwięku, dotyczy to całego spotkania. Model, który pisze notatkę, dostaje taką wypowiedź bez nazwy i z poleceniem, żeby nie zgadywał, kto mówił. Zasady opisuje [przewodnik administratora](wdrozenie.md#kto-mówi-na-spotkaniu).

Inicjatorem jest osoba, która zaprosiła bota, a organizacją ta, w której to zrobiła. Zadanie zawiera rozmiar i skrót dźwięku, bez nagrania i bez tekstu. „Wynik nieznany” oznacza, że bot lub węzeł przestał odpowiadać w trakcie.

### Zadania z harmonogramu

„Uruchom teraz” w „Schedulerze” zapisuje jako inicjatora osobę, która kliknęła. Praca uruchomiona o swojej porze jest zapisana pod harmonogramem i korzysta z konta jego autora.

Gdy to konto jest wyłączone lub straciło członkostwo w organizacji, model odmawia pracy. Zmiana i zapis istniejącego zadania nie zmieniają autora. Inny administrator musi założyć je od nowa przez „Nowe zadanie” i usunąć stare.

### Do uzupełnienia

Zadanie na danych osobowych potrzebuje celu i odwołania do czynności przetwarzania. Gdy czegoś brakuje, trafia do zakładki „Do uzupełnienia” z etykietą „Brak celu”, „Brak czynności” lub „Brak celu i czynności”.

1. Kliknij „Uzupełnij”.
2. Wpisz „Cel wykorzystania danych”, na przykład „Odpowiedź na reklamację klienta”.
3. Wybierz odwołanie.
   - „Czynność w TentaFlow” wskazuje aktywny wpis z tutejszego rejestru.
   - „Zewnętrzny rejestr” przyjmuje numer z rejestru prowadzonego gdzie indziej.
4. Jeśli zmieniasz odpowiedź na pytanie o dane osobowe, podaj uzasadnienie. Zmiana z „Tak” na inną wymaga osobnego prawa Korekta.

Cel może też pochodzić z reguły przygotowanej w ustawieniach. Karta pokazuje wtedy „z domyślnej reguły celu”. Gdy reguły podają różne cele, trzeba wskazać właściwy. Późniejsze wywołania nie zmieniają ręcznie zapisanych wartości.

Zadanie może trafić na listę także po zakończeniu, gdy detektor lub weryfikator dopiero wtedy stwierdzi dane osobowe w użytej wersji pliku. Karta podaje wtedy „Metadane użytej wersji” i datę oceny. Jeśli zdarzy się to podczas edycji zadania, zapis zostanie zatrzymany, a wpisany tekst zostanie w formularzu. Nad nim zobaczysz, co się zmieniło. Sprawdź oznaczenie i zapisz ponownie. Jeśli wcześniej wybrano inne oznaczenie niż nowe, trzeba je zaznaczyć jeszcze raz.

Zadania w toku nie można edytować. Zadanie z innego węzła edytuje się na tamtym węźle.

Osobno sprawdź zadania, w których nie ustalono, czy są dane osobowe. Na tej liście ich nie ma, prowadzi do nich przycisk „Sprawdź też zadania bez oceny danych” nad tabelą. Liczba w nawiasie uwzględnia filtry ustawione na liście. Kliknięcie otwiera „Zadania AI” z tymi samymi filtrami i z wyborem „Nie ustalono”. Gdy takich zadań nie ma, przycisk się nie pojawia. Przycisk bez liczby oznacza, że nie udało się jej pobrać, a zadania nadal można otworzyć.

### Filtry i eksport

| Lista | Nad listą | Po kliknięciu „Filtry” |
| --- | --- | --- |
| **Zadania AI** | „Szukaj po koncie lub modelu”, „Każdy status”, „Z danymi osobowymi i bez” | „Od”, „Do”, „Konto inicjujące”, „Zasób”, „Model”, „Wersja modelu”, „Źródło”, „Wersja danych” |
| **Do uzupełnienia** | „Szukaj po koncie lub modelu”, „Każdy status” | Te same pola co w „Zadaniach AI” |
| **Czynności**, **Naruszenia** | „Szukaj w nazwie i opisie”, „Każdy status”, „Tylko z brakami” | „Osoba odpowiedzialna”, „Zasób” |
| **Katalog danych** | „Szukaj po nazwie”, „Każdy status”, „Każdy rodzaj”, „Do sprawdzenia” | Brak |

Konto, zasób i model wybierasz z podpowiedzi po nazwie, a potem klikasz „Zastosuj”. „Wersja danych” działa po wybraniu zasobu. Część pól zależy od Twoich praw. Użyte filtry widać nad tabelą i każdy można usunąć osobno, a „Wyczyść filtry” usuwa wszystkie.

„Eksportuj CSV” zapisuje wszystkie wiersze pasujące do filtrów, także te z dalszych stron. W pliku zadań każde wywołanie modelu ma własny wiersz.

Eksport wymaga osobnego prawa i jest odnotowywany. Komunikat „Lista niepełna” pojawia się, gdy nie dotarły jeszcze zmiany z innych węzłów. Trzeba wtedy poczekać na synchronizację. Katalog nie ma eksportu.

## Dwa rejestry

| Zakładka | Co zawiera | Przykład |
| --- | --- | --- |
| **Czynności** | Stałe procesy, w których firma używa danych osobowych | „Obsługa reklamacji” z podstawą prawną, odbiorcami i terminem usunięcia |
| **Naruszenia** | Zdarzenia, w których dane wyciekły, zginęły, zostały zmienione lub zobaczyła je niewłaściwa osoba | Umowa wysłana do złego adresata |

Czynność zaczyna jako szkic. Aby stała się aktywna, potrzebuje celu, osoby odpowiedzialnej z aktywnym kontem i co najmniej jednego zasobu z Katalogu. Dopiero aktywną i kompletną można wskazać w zadaniu AI.

Cztery szkice w nowej organizacji przygotował system. To punkt wyjścia do uzupełnienia, a nie gotowy rejestr. Przy wpisie z lukami stoi „Brakuje obowiązkowych danych” z listą pól, a przełącznik „Tylko z brakami” pokazuje wszystkie takie wpisy poza szkicami i zakończonymi. Czynność może stać się niekompletna także później, na przykład gdy osoba odpowiedzialna odejdzie z organizacji. Wcześniejsze odwołania wtedy zostają, ale nowych nie da się dodać.

### Gdy dwie osoby zmieniają ten sam wpis

Osoba, która zapisuje jako druga, zobaczy „Wpis zmienił się podczas Twojej edycji”. Jej tekst zostaje w formularzu. Przy polu zmienionym przez obie osoby wybiera „Zapisana wersja” albo „Twoja wersja”. Aby połączyć obie treści, klika „Popraw w formularzu”. Na koniec zapisuje wpis jeszcze raz.

### Skąd biorą się naruszenia

Naruszenie wpisuje człowiek. Informacja może pochodzić od pracownika, klienta, działu IT lub systemu monitorowania, a wpisuje się ją w polu „Źródło zgłoszenia”. Wykrycie nazwiska w pliku, błąd modelu ani brak celu nie tworzą wpisu.

Aby dodać wpis, kliknij „Dodaj naruszenie”, opisz zdarzenie, wskaż osobę odpowiedzialną, zasób i datę wykrycia. Dalej można uzupełnić wagę, skutki dla osób, działania oraz daty zawiadomienia organu i osób. Program nie wysyła tych zawiadomień.

## Zdarzenia i drzewo rozmowy

Drzewo zaczyna się od rozmowy. Pod nią są kolejne pytania, a pod pytaniem kroki, narzędzia i wywołania modeli. Ponowna próba stoi pod tym samym pytaniem.

```text
Rozmowa
└─ Pytanie 1
   ├─ wyszukanie w dokumentach
   └─ odpowiedź modelu
      ├─ Próba 1
      └─ Próba 2
```

- Kliknięcie nazwy pokazuje szczegóły i rozwija zamkniętą gałąź. Kliknięcie innej nazwy w otwartej gałęzi niczego nie zamyka. Gałąź zwija ponowne kliknięcie tej samej nazwy, strzałka obok niej albo strzałka w lewo na klawiaturze.
- Rozwiń pytanie, aby zobaczyć jego kroki także na „Osi czasu”.
- „Bez przypisania” zbiera wpisy, dla których nie zapisano rodzica.
- „Użyte dane” i „Wersja modelu” są w szczegółach wywołania.
- Dopisek „tylko Twoje przebiegi” oznacza, że nie widzisz pracy innych osób.
- „Pokaż w Zdarzeniach” na karcie zadania prowadzi do odpowiadającego mu przebiegu.

### Polecenia wypisane w odpowiedzi

Model bez natywnej obsługi narzędzi może wypisać polecenie jako zwykły tekst. Czat zwija taki fragment pod nagłówkiem „Zapis narzędzi w treści odpowiedzi”. Sam zapis nie potwierdza, że cokolwiek uruchomiono.

Uruchomione narzędzie ma własny krok w Zdarzeniach. Aby to sprawdzić, kliknij pod odpowiedzią „Pokaż w Zdarzeniach”. Przycisk widzi osoba z prawem do Zdarzeń. Komunikat „Brak właściwej odpowiedzi” oznacza, że model poza poleceniami niczego nie napisał.

### Wyszukiwanie

Pole „Szukaj: przepływ, krok, narzędzie, model” przeszukuje wszystkie strony i zwinięte gałęzie, a nie tylko widoczne wiersze. Działają w nim:

- obecna nazwa przepływu,
- nazwa bloku nadana w przepływie i nazwa agenta, którego blok uruchamia,
- nazwa narzędzia lub modelu oraz inny zapisany tekst zdarzenia,
- numer przebiegu, przydatny przy zgłaszaniu problemu.

W nazwach przepływów i bloków wielkość liter nie ma znaczenia. W pozostałym tekście zdarzeń polskie litery wpisz tak, jak je zapisano. Wyniki obejmują tylko to, co wolno Ci zobaczyć, i uwzględniają włączone filtry. Tytuły rozmów i projektów oraz ogólne nazwy rodzajów bloków nie są przeszukiwane.

Okres wybierasz obok wyszukiwarki, od „15 min” do „wszystko”. Jeśli pytanie zaczęło się wcześniej, wybierz dłuższy. Przycisk „Filtry” pokazuje źródła zdarzeń, konto i korelację, a przy włączonym filtrze zmienia nazwę na „Aktywne filtry”.

Zdarzenia służą do wyjaśniania przebiegu i są domyślnie usuwane po 30 dniach. Karta zadania AI nie jest usuwana razem z nimi. Przy treściach chronionych Zdarzenia mogą pokazać same rozmiary i statystyki.

## Prawa

Prawa nadaje administrator organizacji w „Użytkownicy”, na karcie osoby, w zakładce „Dostęp do danych”. Prawa są osobne, więc można na przykład czytać Katalog bez dostępu do naruszeń.

| Obszar | Możliwe prawa |
| --- | --- |
| Katalog | Odczyt, Weryfikacja |
| Powiązania | Odczyt |
| Czynności i Naruszenia | Odczyt, Zmiana, Eksport |
| Zadania AI | Odczyt, Zmiana, Korekta, Eksport |

Zapis w Katalogu nie daje prawa do pliku. „Otwórz plik” i „Otwórz tę wersję” widzi tylko osoba, która ma w Magazynie danych prawo do danej wersji. Do poprzednich wersji potrzebne jest osobne prawo odczytu wersji. Brak przycisku może też oznaczać, że wersji już nie ma albo węzeł z plikiem nie odpowiada.

Aby cofnąć dostęp, usuń zaznaczenie i kliknij „Zapisz prawa”. Cofnięcie nie usuwa plików CSV, które ktoś wcześniej pobrał. W zakładce „Dostęp do danych” nikt nie zmienia własnych praw, robi to inny administrator organizacji.

Bez osobnych ustawień osoba ma prawa swojej roli i zmieniają się one razem z rolą. Gdy zapiszesz inny zestaw, zakładka pokazuje „Ustawione osobno”. Od tej chwili obowiązuje cały zapisany zestaw praw z tabeli powyżej, także to, co odznaczono, a zmiana roli niczego w nim nie dodaje ani nie odbiera. Oznaczenie zostaje także wtedy, gdy nowa rola daje dokładnie takie same prawa. Prawo do ustawień ochrony i pozostałe uprawnienia w organizacji nadal wynikają z roli. Aby wrócić do praw z roli, kliknij „Przywróć prawa z roli”, a potem „Zapisz prawa”.

Role przydziela administrator platformy w „Organizacje”, przyciskiem „Członkowie i role”. Może tam także dodać do organizacji siebie i zmienić własną rolę, ale nie może siebie usunąć. Usunięcie osoby z organizacji kasuje jej osobny zestaw, a po ponownym dodaniu zaczyna ona od praw wybranej roli. Po zmianie roli sprawdź „Dostęp do danych” tej osoby.

Zmiana praw działa też w otwartym widoku, bez odświeżania strony.

| Zmiana | Co widzi osoba z otwartym ekranem |
| --- | --- |
| Odebrane prawo | Dane i formularz znikają, a trwający eksport zostaje przerwany. Niezapisane zmiany przepadają, o czym mówi komunikat „Ograniczono Twoje uprawnienia”. |
| Dodane prawo | Widok odświeża się sam. Gdy trwa edycja lub eksport, nic nie znika, a pojawia się „Twoje uprawnienia się zmieniły” z przyciskiem „Odśwież”. |
| Koniec dostępu do projektu | Projekt znika razem z otwartym plikiem. |
| Wylogowanie | Otwarte dane i podglądy znikają, także w innych kartach tej samej przeglądarki. |

Do nowych praw dostosowują się od razu także menu, Zdarzenia i oceny pokazywane w Projektach, ML Studio i Magazynie danych.

Zmianę dostępu do bucketu lub folderu, także przez grupę, otwarty Magazyn danych zauważa od razu. Zmiana zrobiona na innym węźle dociera po synchronizacji. Niezależnie od tego widok sprawdza prawa co kilkanaście sekund. Po odebraniu dostępu znikają dane pliku, przyciski, historia i otwarte okna, a pojawia się „Nie masz do tego prawa”. Gdy dostęp wróci, kliknij „Spróbuj ponownie”.

## Pseudonimizacja i anonimizacja

| | Pseudonimizacja | Anonimizacja |
| --- | --- | --- |
| Co robi | Zastępuje dane znacznikami na czas pracy z modelem | Trwale usuwa dane z wyniku |
| Przykład | „Jan Kowalski” wychodzi jako znacznik i wraca w odpowiedzi | Zbiór treningowy bez nazwisk |
| Czy można cofnąć | Tak, w tym samym zadaniu i przez ograniczony czas | Nie |
| Na co uważać | To nadal dane osobowe. Reszta zdania może wskazać osobę. | Zestaw cech może nadal pozwolić rozpoznać osobę. Wynik trzeba przejrzeć. |

Obie metody zależą od tego, co znajdzie detektor. [Badanie detektorów](research-pii.md) opisuje przeoczenia i zmiany w zwykłym tekście.

Blok „Filtr PII” jest najprostszy. Działa tylko w miejscu, w którym stoi we flow, i zamienia dane na stałe: to, co pasuje do wzorców z ekranu „Reguły”, zakładka „Filtr PII”, oraz to, co znajdzie lokalny detektor. Gdy detektor nie jest zainstalowany, działają same wzorce. Postawiony za modelem nie wstrzymuje odpowiedzi: trzyma tylko ostatnie kilka słów, żeby żadna dana nie wyszła w dwóch kawałkach, a resztę puszcza od razu. Nie odmawia i nie pyta człowieka. Gdy dane mają wrócić w odpowiedzi albo ktoś ma ocenić wątpliwe miejsca, użyj bloku „Ochrona danych”, opisanego niżej.

## Flow Builder

Blok ochrony danych jest potrzebny, gdy przepływ ma działać inaczej zależnie od wyniku kontroli. Pole „Działanie” ma trzy możliwości.

- **Wykryj dane osobowe** podaje rodzaje i liczbę znalezionych danych. Sama treść zostaje w bloku.
- **Pseudonimizuj przed LLM** wymaga podania konkretnego modelu, celu i czasu na przywrócenie danych, najwyżej 900 sekund. Połącz „wynik” bezpośrednio z tym samym modelem.
- **Anonimizuj bez przywracania** wymaga profilu udostępniania zatwierdzonego w ustawieniach.

| Wyjście | Kiedy działa | Co przekazuje |
| --- | --- | --- |
| „wynik” | Kontrola się powiodła | Wynik działania bloku |
| „do oceny” | Blok nie umiał bezpiecznie sprawdzić treści | Numer sprawy i powód |
| „blokada” | Brakuje zgody na użycie treści | Numer sprawy i powód |

Podłącz „do oceny” i „blokada” na przykład do powiadomienia osoby odpowiedzialnej. Gdy potrzebne wyjście jest niepodłączone, przepływ zatrzymuje się z błędem i nie przekazuje treści dalej. Jeśli w profilu zmieni się cel, blok zatrzyma dane do czasu kliknięcia „Przyjmij nowy cel”.

### Zgodny model i temat

Blok publikacji do TentaBus musi wskazywać instancję i temat z profilu. Lista tematów oznacza go dopiskiem „Zatwierdzony w profilu ochrony”. Gdy wybrano inny, edytor podaje oba miejsca i przycisk „Użyj zatwierdzonego tematu”. Serwer sprawdza cel jeszcze raz podczas publikacji.

Przy pseudonimizacji podobnie działa „Użyj tego samego modelu”. Jeśli zostawisz inny model, TentaFlow zatrzyma wysyłkę tekstu, który zawiera znaczniki. Tekst bez znaczników przechodzi zwykłą kontrolę.

Edytor pokazuje nazwy agentów, przepływów i instancji. Element usunięty lub niedostępny dla Ciebie ma opis taki jak „Flow niedostępny”.

## TentaBus

Na stronie topiku, w sekcji „Ukrywanie danych”, karta „Anonimizacja przed zapisem” pokazuje stan reguły. Kartę widzi osoba zarządzająca ustawieniami ochrony.

- Włączona reguła usuwa dane osobowe z nowych wiadomości przed zapisem. Starsze wiadomości pozostają bez zmian.
- Przy wyłączonej regule topik wstrzymuje publikację i pokazuje „Publikacja wstrzymana”.
- Obsługiwane są JSON, XML, HL7 v2 i zwykły tekst.
- Dane osobowe w kluczu lub nagłówku powodują odrzucenie wiadomości.

Zasady odczytu w tej samej sekcji zmieniają tylko to, co widzi czytelnik. Oryginał zostaje wtedy w topiku.

### Wiadomości, które dostał model

Gdy przepływ przekazuje modelowi wiadomości z topiku, są one w danych wejściowych na karcie zadania AI i w pliku CSV z zadaniami. Szczegóły zależą od praw:

| Prawa | Co widać |
| --- | --- |
| Zadania AI: Odczyt oraz Katalog: Odczyt | Partycja, numery wiadomości i grupa konsumentów. Karta podaje też nazwę topiku. |
| Tylko Zadania AI: Odczyt | Informacja, że były to wiadomości z TentaBus. Nie ma ich liczby, numerów, partycji, grupy ani skrótu treści, a karta zamiast nazwy topiku pokazuje „Zasób niedostępny”. |

Identyfikatory zasobu, jego wersji i oceny są w obu przypadkach w „Danych technicznych” i w pliku CSV. Pobranie pliku wymaga dodatkowo prawa Zadania AI: Eksport. Żadne z tych praw nie daje dostępu do treści wiadomości.

## Trening bez danych osobowych

W projekcie ML Studio, w zakładce „Dane”, jest karta „Kopia treningowa bez danych osobowych”.

1. Osoba zarządzająca ochroną dodaje w ustawieniach profil dla zbioru i silnika treningu.
2. Kliknij „Przygotuj kopię”, wybierz zbiór i odbiorcę, a potem „Przygotuj podgląd”. Większy zbiór zajmie kilka minut, a ekran pokazuje, ile to już trwa.
3. Przejrzyj cały wynik, również ostatnie strony. Opis zdarzenia lub rzadkie stanowisko też może wskazać osobę.
4. Wpisz uzasadnienie i kliknij „Zatwierdź i utwórz kopię”. Zapis dokończy się także po opuszczeniu ekranu.
5. Do treningu wybierz kopię i poczekaj na komunikat „Kopia jest sprawdzona i gotowa do treningu”.

Oryginał pozostaje bez zmian. Kreator przyjmuje pliki CSV i JSONL do 16 MiB. Po zmianie zbioru lub ustawień ochrony kopię trzeba przygotować od nowa. Dla zbiorów obrazów kreatora jeszcze nie ma, więc trening wymagający kopii zostanie na nich zatrzymany.

### Kiedy kopia jest gotowa do treningu

Po zatwierdzeniu kopia trafia do Katalogu jako osobny zbiór i detektor sprawdza jej treść. Trening ruszy, gdy detektor niczego nie wykryje albo osoba z prawem weryfikacji wykluczy dane osobowe w tej wersji kopii. Ocena zbioru źródłowego nie ma na to wpływu.

| Co mówi komunikat przy treningu | Co zrobić |
| --- | --- |
| Kopia jest jeszcze sprawdzana | Poczekaj. Ekran odświeży się sam i odblokuje przycisk. |
| Sprawdzanie nie dało pewnego wyniku | Osoba z prawem weryfikacji przegląda kopię w Katalogu i zapisuje decyzję. Po chwilowej awarii detektora program spróbuje ponownie sam. |
| Wykryto dane osobowe | Popraw zbiór źródłowy lub profil ochrony i przygotuj nową kopię. Jeśli detektor się pomylił, osoba z prawem weryfikacji może wykluczyć dane osobowe. |
| Potwierdzono dane osobowe | Popraw zbiór źródłowy lub profil ochrony i przygotuj nową kopię. Późniejszy wynik „Nie wykryto” nie odblokuje tej. Jeśli potwierdzenie było pomyłką, osoba z prawem weryfikacji może wykluczyć dane osobowe. |
| Kopię zatwierdzono dla innego silnika | Wybierz silnik podany w komunikacie albo przygotuj ze zbioru źródłowego osobną kopię dla wybranego silnika. |

Dla niezmienionego zbioru i profilu program wskaże istniejącą kopię, dlatego poprawka jest konieczna. Ocena jest sprawdzana przy starcie, przed przekazaniem danych i w trakcie treningu.

Jeśli w czasie treningu ktoś potwierdzi w kopii dane osobowe, detektor wskaże nowe albo profil ochrony kopii zostanie wyłączony, trening zakończy się błędem, a jego model nie trafi do projektu. W danych tabelarycznych model, który właśnie się uczy, skończy naukę, ale następny już nie ruszy. Trening na innym węźle jest sprawdzany tak samo, także przy zamkniętym podglądzie i po ponownym uruchomieniu węzła, z którego go zlecono. Po anulowaniu treningu modelu językowego jego model nie zostanie przyjęty.

### Co zapisuje trening zbioru

Cały trening jest jednym zadaniem AI z osobą zlecającą, wersją danych, stanem i historią. W treningu danych tabelarycznych każdy model jest osobnym wywołaniem z własną wersją.

| Silnik | Co widać na karcie zadania |
| --- | --- |
| Wbudowany | Każdy porównywany model |
| AutoGluon | Każdy model skierowany do uczenia, także nieudany, oraz końcowy zespół modeli. Modelu, którego AutoGluon w ogóle nie wybrał, tu nie ma. |

AutoGluon sam dobiera modele, więc jeden trening może mieć wywołania w różnych stanach.

| Stan modelu | Co się stało |
| --- | --- |
| **Zakończono** | Model się nauczył i AutoGluon go przyjął |
| **Błąd** | Uczenie się nie powiodło, zabrakło biblioteki albo AutoGluon odrzucił wynik |
| **Anulowano** | Model był zgłoszony, ale nie zaczął się uczyć, bo skończył się czas lub trening zatrzymano |
| **Wynik nieznany** | Utracono łączność z usługą w trakcie uczenia. Cały trening też ma wtedy ten stan. |

Nieudany pojedynczy model nie oznacza błędu całego treningu. Starsze treningi AutoGluon nadal mają na karcie jedno wywołanie.

Przed wysłaniem zbioru do AutoGluon TentaFlow sprawdza wersję usługi. Starsza usługa lub wersja inna niż przypisana zatrzymuje trening, zanim dane zostaną wysłane. Zapis poszczególnych modeli potwierdził dotąd [jeden test na macOS](wyniki-prob.md#trening-z-prawdziwymi-usługami), wykonany z pominięciem panelu. Do czasu odbioru na docelowej instalacji w pracy rozliczanej wybierz silnik wbudowany.

## Próbki mowy do treningu

W „Ustawieniach użytkownika” jest karta „Próbki mowy dla ML Studio”. Po włączeniu zapisuje ona nowe wypowiedzi, czyli nagranie i rozpoznany tekst, do wybranego projektu. Zapis jest początkowo wyłączony i dotyczy Twojego konta na jednym węźle.

1. Zanim włączysz „Spotkania, na które zapraszam bota”, poinformuj uczestników i uzyskaj potrzebne zgody. Zapisywane są też wypowiedzi innych osób.
2. Wybierz projekt i kliknij „Zapisz ustawienia”.
3. W projekcie, w zakładce „Nagrania”, odsłuchaj fragment i popraw tekst w polu „Poprawiona transkrypcja”.
4. Kliknij „Zatwierdź do treningu”, „Odrzuć” albo „Usuń”. Trening używa tylko zatwierdzonych fragmentów. Zatwierdzony fragment dłuższy niż 30 sekund nie pozwoli go uruchomić.

Właściciel i edytorzy projektu mogą odsłuchać nagrania. Głos i tekst są zapisywane bez ukrywania danych.

### Ocena nagrania i historia

Każde nagranie jest osobnym zasobem w Katalogu, z rodzajem „Nagranie mowy” oraz nazwą projektu i czasem nagrania. Program nie słucha treści, dlatego nowe nagranie ma stan „Do sprawdzenia” z wyjaśnieniem „Głos może wskazać osobę, więc nagranie musi ocenić człowiek”. Poprawka tekstu tworzy nową wersję, która znów czeka na ocenę. „Zatwierdź do treningu” dotyczy transkrypcji i nie zastępuje decyzji w Katalogu.

Pod fragmentem rozwiń „Historia zmian”. Zobaczysz, kto i kiedy go zatwierdził, odrzucił lub poprawił, wraz z tekstem.

„Usuń” kasuje z węzła nagranie, wynik rozpoznawania i wszystkie wersje tekstu. Filtr „Usunięte” pokazuje potem tylko, kto i kiedy to zrobił. Rozmowa, kopie zapasowe węzła i wcześniej wytrenowane adaptery pozostają bez zmian.

### Trening rozpoznawania mowy

1. W zakładce „Trening” wybierz model bazowy, język i liczbę epok.
2. Kliknij „Rozpocznij trening”. Przed startem program jeszcze raz sprawdza każde nagranie i tekst. Jeśli coś się zmieniło, zatrzymuje trening.
3. Po zakończeniu lista pokaże model, wynik, osobę zlecającą, liczbę fragmentów i epok. „Dane techniczne” podają wersję modelu bazowego, skrót jego wag i użyte biblioteki.

W „Zadaniach AI” znajdziesz „Trening: rozpoznawanie mowy”. Zadanie wymienia każde użyte nagranie z wersją i oceną z chwili zlecenia. Możesz mu nadać cel tak jak innym zadaniom.

Przy ustawieniu „Tylko lokalny tekst” trening mowy jest zawsze zablokowany. Usunięcie nazwisk z transkrypcji nie pomoże, bo w nagraniu nadal słychać ten sam głos. Odmowa zostaje w „Zadaniach AI” ze stanem „Zablokowano”.

## Po aktualizacji TentaFlow

Karta otwarta przed aktualizacją działa na starej wersji ekranu. Gdy połączy się z zaktualizowanym serwerem, pokaże jedno z dwóch okien.

| Okno | Co zrobić |
| --- | --- |
| **Nowa wersja aplikacji** | Kliknij „Odśwież”. Jeśli masz otwarty formularz, kliknij „Później”, zapisz go i odśwież stronę. |
| **Wymagana aktualizacja** | Kliknij „Odśwież”. Bez tego karta nie połączy się z serwerem, a niezapisany formularz przepadnie. Dlatego zapisz pracę przed zapowiedzianą aktualizacją. |

Odśwież każdą otwartą kartę. Zrób to także wtedy, gdy okno się nie pojawiło, a ekran wygląda inaczej niż w tym przewodniku.

## Rytm pracy osoby odpowiedzialnej

1. Codziennie otwórz „Do uzupełnienia” i dopisz cele oraz odwołania.
2. Przejrzyj w Katalogu pliki „Do sprawdzenia”, zaczynając od skanów i nowych dokumentów.
3. Sprawdź zadania ze statusem „Wynik nieznany” lub „Zablokowano”.
4. Po każdym zgłoszeniu oceń, czy to naruszenie, i dopisz je do rejestru.
5. Raz na pewien czas porównaj Czynności z rzeczywistą pracą oraz przejrzyj prawa osób.
6. Eksportuj tylko potrzebny zakres i ustal, gdzie plik będzie przechowywany.

## Gdy coś się zatrzyma

| Co widać | Co zrobić |
| --- | --- |
| „model nie ma przypisanej wersji” | Poproś osobę zarządzającą ochroną o przypisanie jej w „Wersje modeli”. |
| „nie udało się potwierdzić, że model może przetwarzać te dane” | Wybierz model działający na tym węźle albo zapytaj o dozwolone przetwarzanie. |
| „sprawdzanie danych osobowych było niedostępne” | Spróbuj później. Przy powtórzeniu administrator powinien sprawdzić detektor. |
| „tego formatu nie da się sprawdzić” | Przekaż treść jako tekst lub użyj modelu lokalnego. Jeśli komunikat pojawia się przy zapraszaniu bota na spotkanie, organizacja ma tryb „Tylko lokalny tekst”, w którym bot nie działa. |
| „treść jest za duża” | Podziel materiał na mniejsze części. |
| „Treść zmieniła się w trakcie sprawdzania” | Uruchom operację ponownie. |
| „musi ją ocenić człowiek” | Sprawdź dane wejściowe. W przepływie podłącz wyjście „do oceny”. |
| „oznaczenie ukrytych danych w treści jest niepełne” | Zwykle model urwał odpowiedź w połowie. Spróbuj ponownie i poproś o krótszą odpowiedź albo podziel zadanie. Przy powtórzeniu administrator powinien sprawdzić limit długości odpowiedzi. |
| „O powód zapytaj osobę, która nią zarządza” | Podaj administratorowi godzinę i zadanie. Kod powodu jest w dzienniku węzła, czasem innego niż Twój. Ponawianie bez wyjaśnienia zwykle nie pomoże. |
| „treść przygotowano dla innego modelu albo minął czas na jej użycie” | Ustaw ten sam model w bloku ochrony i w bloku odpowiedzi, a potem uruchom przepływ ponownie. |
| „treść zanonimizowano dla innego miejsca docelowego” | Wybierz w bloku publikacji temat z profilu ochrony. |
| „zasady dla tego miejsca docelowego nie są zatwierdzone” | Poproś osobę zarządzającą ochroną o sprawdzenie profilu. |
| „działająca usługa treningowa jest starsza” | Poproś administratora o aktualizację usługi i przypisanie jej wersji. |
| „Nie masz teraz dostępu do źródeł, z których to powstało” | Poproś o przywrócenie dostępu do projektu. Treść jest zachowana i wróci razem z dostępem. |
| „Nie zapisano, z jakich źródeł to powstało” | To zlecenie lub wynik sprzed aktualizacji i nie ma pewności, z czego powstał. Uruchom agenta ponownie. |
| „osoba lub organizacja nie ma dostępu do tych danych” | Poproś administratora o sprawdzenie konta, członkostwa i praw. |
| „Ta kopia treningowa jest nieaktualna” | Przygotuj i zatwierdź nową kopię w zakładce „Dane”. |
| „Ta kopia treningowa jest jeszcze sprawdzana” | Poczekaj, przycisk treningu odblokuje się sam. |
| „Trening na tej kopii jest zablokowany” | Komunikat podaje powód. Kroki są w części [Kiedy kopia jest gotowa do treningu](#kiedy-kopia-jest-gotowa-do-treningu). |
| „Lista niepełna” | Poczekaj na synchronizację i odśwież. Jeśli stan trwa, zgłoś to administratorowi. |

Więcej przyczyn i kroków dla administratora zawiera [wdrozenie.md](wdrozenie.md#typowe-blokady).
