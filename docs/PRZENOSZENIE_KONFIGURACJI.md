# Przenoszenie konfiguracji między serwerami

Administrator przenosi konfigurację na inny serwer na dwa sposoby:

- plikiem: „Ustawienia”, zakładka „Środowisko”, „Eksportuj” na jednym serwerze
  i „Importuj z pliku” na drugim;
- bezpośrednio z połączonego serwera: ekran „Mesh”.

W obu przypadkach otwiera się ten sam podgląd i do kliknięcia „Importuj” nic się nie zmienia.
Plik może mieć około 2 MB po spakowaniu, czyli kilkanaście MB tekstu. Większą konfigurację
przenosi się bezpośrednio z połączonego serwera.
To jednorazowe przeniesienie, a nie synchronizacja: późniejsze zmiany nie wędrują za nim.

## Co jest w paczce

| Rodzaj | Po czym import poznaje, że to ta sama rzecz | Poprzednia wersja |
|---|---|---|
| przepływ | identyfikator | zostaje w historii przepływu |
| alias modelu, przypisanie przepływu do modelu | nazwa aliasu, nazwa modelu w przypisaniu | przepada |
| wzór wiadomości | nazwa w tej samej szynie | zostaje jako wcześniejsza wersja wzoru |
| topik | nazwa w tej samej szynie | przepada |
| mostek | nazwa w tej samej szynie | przepada |
| usługa zewnętrzna | identyfikator | przepada |
| prompt z biblioteki | identyfikator | zostaje w historii promptu |
| proces | identyfikator | zostaje, jeśli była opublikowana; nieopublikowany szkic przepada |
| harmonogram | identyfikator | przepada |

Gdy poprzedniej wersji nie da się przywrócić, podgląd mówi o tym przy wierszu. Topiki, wzory
i mostki trafiają do paczki tylko z tych szyn danych, do których eksportujący ma prawo
administratora.

W paczce nie ma haseł, tokenów i kluczy, wiadomości z topików, historii uruchomień, praw osób
ani niczego, co dotyczy tylko jednego serwera, np. jego środowiska. Nie ma w niej też agentów,
modeli, rodzajów dokumentów, źródeł wiedzy i kont usługowych szyny. Jeśli blok przepływu
wskazuje taką rzecz, a na drugim serwerze jej nie ma, jest ona na liście „Do uzupełnienia”
z nazwą bloku.

Hasła, tokeny i klucze trzyma się w usłudze zewnętrznej albo w mostku. Zdarza się jednak, że ktoś
wpisze je wprost w bloku lub w kroku. Paczka ich nie zabiera:

- Nagłówki i parametry zapytania wywołania, argumenty polecenia, ustawienia bloku dodatku oraz wartości
  dla narzędzia lub zadania dodatku: zostaje każda wartość wpisana na stałe, także ta, która nie jest
  hasłem. Jadą liczby do trzech cyfr (dłuższa może być kodem PIN), wyrażenia, które tylko biorą wartość
  z przebiegu (np. `payload.numer`, `'Bearer ' + vars.token`), wskazania na agenta, przepływ lub prompt
  oraz nagłówki opisujące samą wiadomość (np. `Accept`, `Content-Type`). Wyrażenie ze stałym tekstem
  w środku (np. `'Bearer abc' + vars.token`) zostaje.
- W pozostałych miejscach zostaje wartość, którą zdradza nazwa pola (np. `password`, `api_key`, `hasło`)
  albo wygląd (np. adres z loginem i hasłem, znane rodzaje tokenów, klucz prywatny). Hasła wpisanego zwykłym
  zdaniem w prompcie, w stałej ścieżce adresu albo w treści wywołania pod inną nazwą program nie rozpozna.
- W miejscu takiej wartości jest `[redacted]`, a podgląd pokazuje `***`. Blok lub krok jest na liście
  „Do uzupełnienia” z nazwą pola, na które się czeka. Do tego czasu wywołanie się nie uda.
- Jeśli na drugim serwerze w tym samym bloku i polu jest już wpisana wartość, zostaje, chyba że blok
  po imporcie woła inną usługę. Podgląd jej nie pokazuje.
- Prompty z biblioteki i opisy jadą tak, jak je napisano. Wcześniejsze wersje przepływów i procesów
  nie jadą wcale.

## Prompty z biblioteki

- Jedzie najnowsza wersja każdego promptu oraz te starsze, na które wskazują bloki przepływów.
  Pozostała historia zostaje na serwerze źródłowym.
- Na drugim serwerze najnowsza wersja z paczki staje się najnowszą, a dotychczasowe zostają
  w historii. Blok, w którym wybrano stałą wersję, pracuje dalej na tej samej treści. Numery
  wersji mogą być na obu serwerach różne.
- Prompty wbudowane w TentaFlow jadą tylko wtedy, gdy ktoś je zmienił. Niezmienione każdy
  serwer ma swoje. Jeśli blok trzyma wersję wbudowanego promptu, której drugi serwer nie ma,
  jest to na liście „Do uzupełnienia”.

## Procesy

- Jedzie wersja opublikowana, a gdy proces nie był publikowany, jego szkic. Zmiany zaczęte
  po publikacji zostają na serwerze źródłowym.
- Na drugim serwerze proces zapisuje się jako szkic i czeka na publikację. Nowy należy do osoby,
  która importuje. Proces, który już tam jest, zachowuje właściciela, opublikowaną wersję i sprawy
  w toku, a nową wersję publikuje jego właściciel.
- W paczce nie ma spraw, zadań i rekordów formatek. Nie ma też osób, ról, jednostek i dodatków.
  Krok, który wskazuje kogoś lub coś, czego na drugim serwerze nie ma, jest na liście
  „Do uzupełnienia”. Paczka zawiera tylko nazwy tych osób i rzeczy, żeby było wiadomo, o kogo chodzi.
- Wersje procesów liczą się na każdym serwerze od nowa. Krok, który wywołuje inny proces, trzeba
  po jego publikacji sprawdzić, chyba że pod tym samym numerem jest tam ta sama treść.
- Powiązanie formatki dodatku z procesem ustawia administrator na drugim serwerze.

Pobranie z ekranu „Mesh” obejmuje organizację domyślną. Inną organizację przenosi się plikiem.

## Co robi import

- Zapisuje tylko zaznaczone wiersze, tą samą drogą co ekran danej rzeczy, więc z tymi samymi
  prawami, sprawdzeniami i wpisami w dzienniku audytu.
- Rzecz, którą ktoś zmienił na tym serwerze po otwarciu podglądu, zostaje bez zmian i jest na
  liście odmów. Trzeba otworzyć podgląd jeszcze raz.
- Nowy mostek jest wstrzymany, a nowy harmonogram wyłączony. Włącza je administrator, gdy
  uzupełni resztę.
- Przepływ nie dostaje nazwy, pod którą był udostępniony w API, i nie staje się domyślny.
- Przepływ, który czyta szynę danych jako konto usługowe bez prawa do topiku na tym serwerze,
  zapisuje się jako szkic.
- Każda rzecz zapisuje się osobno. Odmowa jednej nie cofa pozostałych, a wynik podaje powód.

Na serwer produkcyjny import trzeba potwierdzić, wpisując nazwę środowiska.
