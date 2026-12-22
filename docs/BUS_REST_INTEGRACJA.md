# TentaBus REST: integracja klientów zewnętrznych

Dokument dla autorów aplikacji, które publikują i czytają rekordy busa przez
REST (`/v1/bus`). Pełny kontrakt (każdy kod błędu, każdy parametr) jest
w `/openapi.json` i na stronie `/docs`. Tu jest to, co trzeba wiedzieć, żeby
napisać poprawnego klienta. Gotowe klienty w C, C++, Javie i C# leżą
w `clients/bus/` (każdy z przykładem i testami jednostkowymi).

## Klucz API: wydanie, uid, grupy

### Wydanie klucza (administrator)

1. Otwórz TentaBus, wybierz instancję (przełącznik „Instancja”), potem aplikację
   (organizację, np. „Produkcja”) w sekcji „Moje aplikacje”, zakładkę **Topiki**
   i topik, do którego system ma mieć dostęp.
2. W topiku otwórz sekcję **Dostęp**, część „Systemy zewnętrzne (klucze API)”.
   Klucze wydaje administrator serwera.
3. Kliknij **Wydaj klucz**, wpisz nazwę systemu (widoczna na liście kluczy
   i w dzienniku audytu) i zaznacz prawa:
   - „Wysyła wiadomości” (zapis do topiku),
   - „Czyta wiadomości” (odczyt i zatwierdzanie offsetów),
   - „Czyta wzory” i „Dodaje wzory” (rejestr schematów; dotyczą całej
     instancji, nie tylko tego topiku, i są osobnymi prawami odczytu
     i zapisu).
4. Okno „Klucz dla systemu” pokazuje klucz **tylko raz** (skopiuj go od razu),
   adres dla systemu oraz, w sekcji „Dla programisty”, nazwę grupy
   `k:<uid>` (przycisk „Kopiuj nazwę odbiorcy”). Uid to `key_id` klucza.
5. Uid klucza widać później na ekranie „Dostęp i klucze API” (lista kluczy).
   Na liście kluczy topiku i w sekcji „Odbiorcy” klucz występuje pod nazwą
   systemu. Prawa klucza można zmienić (przycisk **Zmień**) albo klucz
   unieważnić (przycisk **Unieważnij**, działa od razu).

Rejestr schematów: prawa „Czyta wzory” i „Dodaje wzory” nadaje to samo okno
(zakres `bus_schema_registry`, osobno odczyt i zapis, dla pary instancja i
organizacja). Odczyt schematu przez REST wymaga prawa odczytu, rejestracja
i zmiana zgodności prawa zapisu.

### Nazwy grup konsumentów

Klucz ogólny czyta i zatwierdza wyłącznie w grupach `k:<uid>` albo
`k:<uid>.<nazwa>`. Człon `<nazwa>` to małe litery, cyfry, kropka i myślnik
(`[a-z0-9][a-z0-9.-]{1,126}`: 2-127 znaków, zaczyna się od litery lub cyfry).
Kilka niezależnych programów czytających ten sam topik powinno używać
osobnych nazw (`k:<uid>.billing`, `k:<uid>.audit`), bo każda grupa ma własny
offset. Cudza grupa to 403, niepoprawna nazwa to 400. Grupa użytkownika ma
nazwę w tym samym wzorcu bez prefiksu `k:`. Klucza grupowego (group) REST
nie przyjmuje.

## Publikacja

`POST /v1/bus/instances/{instance_id}/topics/{topic}/records?org_id=...`.
Treść to NDJSON (jeden rekord na linię), do 1000 rekordów na wywołanie.
Jedyne wymagane pole linii to `payload_b64` (Base64 standardowe); `key`
i wartości `headers` też są w Base64:

```json
{"key":"b3JkZXItNw==","headers":{"source":"d2Vi"},"payload_b64":"eyJpZCI6N30="}
```
Żądanie z treścią musi deklarować `Content-Length`. Kodowanie chunked jest
odrzucane (411 `length_required`), a treść ponad limit to 413
(`request_too_large` albo `payload_too_large`). Klienci z `clients/bus` zawsze
wysyłają `Content-Length`.

### Częściowo zapisana publikacja (`bus_partially_published`)

Rekordy jednego wywołania trafiają do różnych partycji tematu: rekord z kluczem
do partycji wyliczonej z klucza, rekord bez klucza po kolei do kolejnych. Na
temacie z walidacją `dlq` rekord odrzucony przez schemat nie trafia do żadnej
partycji tematu, tylko jego kopia do `__dlq.<temat>`. Zapis idzie partycja po
partycji i może się nie udać w połowie, np. gdy lider oddaje prowadzenie
partycji, gdy kolejka zapisu jest pełna albo gdy partycje prowadzą różne węzły.
Część partycji ma już wtedy swoje rekordy, a reszta nie.

Odpowiedź to **500 bez `Retry-After`** z kodem `bus_partially_published`,
jakakolwiek była przyczyna, gdy przed błędem choć jedna partycja została
zapisana albo mogła zostać zapisana, albo choć jeden rekord trafił do DLQ albo
mógł trafić, albo klucz idempotencji tematu pominął choć jeden rekord jako
powtórzenie. Dotyczy to także wywołania, z którego w temacie nie zapisano nic,
a do DLQ trafiła kopia odrzuconego rekordu. Klienty ponawiające 429 i 503 nie
powtórzą więc całego wywołania same:

```json
{"error":{"type":"bus_partially_published","code":"bus_partially_published",
  "message":"publish partially applied before failing (bus_not_leader); resend only the records whose state is not_stored",
  "cause":"bus_not_leader","cause_status":503,
  "acked":[{"partition":0,"base_offset":0,"accepted":1}],
  "uncertain":[],
  "record_partitions":[0,null,1],
  "record_states":["stored","dlq","not_stored"]}}
```

- `cause` i `cause_status` to kod i status, jakie dostałby sam krok, który się
  nie udał: np. `bus_not_leader` 503, `rate_limit_error` 429,
  `bus_ack_timeout` 504, `internal_error` 500. Status odpowiedzi zostaje 500,
  a `cause_status` mówi, czy rekordy `not_stored` warto wysłać ponownie (429
  i 503 tak, po odczekaniu).
- `record_states` podaje los każdego rekordu wywołania, w kolejności linii
  NDJSON:
  - `stored`: rekord jest w temacie, zapisany i potwierdzony tak, jak wymaga
    temat (`acks`). Odbiorcy go przeczytają. Nie wysyła się go ponownie.
  - `not_stored`: żaden węzeł go nie zapisał, ani w temacie, ani w DLQ. Należy
    tu też rekord odrzucony przez schemat, którego kopii nie udało się zapisać
    w DLQ (w udanej publikacji liczy go `schema_dropped`).
  - `uncertain`: wynik nieznany. Rekord może być w temacie albo w DLQ, a może
    nie być nigdzie. Lider mógł go zapisać, ale repliki nie potwierdziły zapisu
    w czasie, lider stracił prowadzenie w trakcie czekania, nie przyszła
    odpowiedź od lidera albo nie wiadomo, czy zapisała się jego kopia w DLQ.
  - `dlq`: rekord odrzucony przez schemat, jego kopia jest w `__dlq.<temat>`.
    Ponowne wysłanie zapisze tam drugą kopię.
  - `duplicate`: klucz idempotencji tematu pominął rekord jako powtórzenie.
    Ten klucz jest już zapisany w oknie deduplikacji albo niesie go
    wcześniejszy rekord tego samego wywołania, który ma własny stan. To
    wywołanie go nie zapisało i nie wysyła się go ponownie.
- `acked` wymienia partycje tematu z rekordami `stored`: numer partycji, offset
  pierwszego rekordu (`base_offset`) i liczbę rekordów (`accepted`).
- `uncertain` wymienia partycje tematu o nieznanym wyniku. Rekordy tych
  partycji mają stan `uncertain`.
- Obie listy dotyczą wyłącznie partycji samego tematu, nigdy partycji tematu
  DLQ.
- `record_partitions` podaje partycję tematu, do której trafił każdy rekord,
  w tej samej kolejności. `null` oznacza rekord, który nie trafił do żadnej
  partycji tematu, o którym nie wiadomo, czy trafił, albo pominięty jako
  powtórzenie: jego stan to `dlq`, `not_stored`, `uncertain` albo
  `duplicate`.

W klastrze w trakcie aktualizacji węzeł w starszej wersji, który prowadzi część
partycji, nie mówi, które rekordy skierował do DLQ, a partycję podaje jako
zapisaną jeszcze przed potwierdzeniem replik. Rekordy wysłane do takiego węzła
dostają wtedy stan `uncertain`: na temacie z walidacją `dlq` przy każdym
błędzie, a na każdym temacie, gdy obok błędu podał zapisane partycje. Stan
`uncertain` dostają też rekordy takiego węzła, gdy udany zapis skierował część
z nich do DLQ, a błąd przyszedł od innego lidera. Taki węzeł nie mówi też,
które rekordy pominął jako powtórzenia. Po jego udanym zapisie rekordy
partycji, której nie podał jako zapisanej, dostają stan `duplicate`. Po jego
błędzie, gdy nie podał żadnej zapisanej partycji, pominięty przez niego rekord
może dostać stan `not_stored`.

Jak nie zapisać rekordów dwa razy:

1. Wyślij ponownie tylko rekordy o stanie `not_stored`, gdy `cause_status` to
   429 albo 503. Tych rekordów żaden węzeł nie zapisał. Klienty z
   `clients/bus` mają do tego pomocnik, a ich przykłady robią właśnie to. Nowe
   wywołanie przydziela partycje od nowa: rekord z kluczem trafi do tej samej
   partycji, rekord bez klucza może trafić do innej.
2. Rekordów `dlq` nie wysyła się ponownie. Do tematu i tak nie trafią, a DLQ
   dostałaby drugą kopię. Poprawiony rekord można wysłać jako nowy albo ponowić
   go z ekranu DLQ.
3. Rekordów `duplicate` nie wysyła się ponownie. Magazyn deduplikacji należy
   do lidera partycji, więc rekord bez klucza partycjonowania wysłany jeszcze
   raz może trafić do partycji innego lidera, który tego klucza nie zna, i
   zostać zapisany drugi raz. Gdy ten klucz niesie wcześniejszy rekord tego
   samego wywołania, o ponowieniu decyduje stan tamtego rekordu.
4. Rekordy `uncertain` zostają do decyzji wywołującego. Ponowne wysłanie może
   zapisać je drugi raz i **klucz idempotencji tematu ich nie chroni**: wpis
   deduplikacji powstaje dopiero po potwierdzeniu przez repliki, więc może go
   jeszcze nie być. Brak ponowienia może oznaczać ich utratę. Do wyboru jest
   np. ponowne wysłanie z odrzucaniem duplikatów u odbiorcy (po identyfikatorze
   w treści) albo zgłoszenie ich do sprawdzenia.
5. Powtórzenie całego wywołania (np. przez starszy klient) zapisze ponownie
   rekordy `stored` i drugą kopię rekordów `dlq`. Temat z `idempotency_key`
   odrzuci powtórzone rekordy `stored` w swoim oknie deduplikacji
   (`dedup_window_ms`), ale rekordy `uncertain` może zapisać drugi raz, a kopii
   w DLQ nie deduplikuje.

504 `bus_ack_timeout` albo `bus_forward_outcome_unknown` bez
`bus_partially_published` oznacza, że wynik całego wywołania nie jest znany.
Powtórzenie może zapisać rekordy drugi raz, także na temacie z kluczem
idempotencji, z tego samego powodu co dla `uncertain`.

## Odczyt: dwa tryby dostarczania

`GET .../topics/{topic}/records?org_id=...&group=...&commit=auto|manual`.
Odczyt jest bezstanowy: zawsze zaczyna od zatwierdzonego offsetu grupy,
a nowa grupa zaczyna od najwcześniejszego rekordu. Parametry: `max_records`
(domyślnie 100) i `wait_ms` (domyślnie 5000). Wartości spoza zakresu nie są
błędem, tylko są przycinane: `max_records` poniżej 1 (np. 0) daje 1, powyżej
1000 daje 1000; `wait_ms` powyżej 5000 daje 5000 (0 oznacza brak czekania).

Odczytany rekord ma inny kształt niż wysłany: pole ładunku nazywa się
`payload` (nie `payload_b64`), a `key` i `headers` są w Base64:

```json
{"records":[{"topic":"orders.created","partition":0,"offset":42,
  "timestamp_ms":1796049371000,"key":"b3JkZXItNw==","headers":{"source":"d2Vi"},
  "payload":"eyJpZCI6N30=","schema_id":0}]}
```

### `commit=auto` (domyślne na drucie)

Offsety zwróconych rekordów są zatwierdzane, zanim odpowiedź zostanie wysłana.
To semantyka **co najwyżej raz**: odpowiedź, która nie dotrze do klienta
(zerwane połączenie, przekroczony czas), oznacza, że grupa tych rekordów już
nie zobaczy, na żadnym węźle. W klastrze 504 `bus_forward_outcome_unknown`
oznacza, że rekordy mogły zostać zatwierdzone.

### `commit=manual` (domyślne w klientach z `clients/bus`)

Odczyt niczego nie zatwierdza. Klient przetwarza rekordy i zatwierdza je
osobnym wywołaniem. Dopóki tego nie zrobi, kolejny odczyt zwraca te same
rekordy. To semantyka **co najmniej raz**: duplikaty są możliwe po zgubionej
odpowiedzi, po zgubionym zatwierdzeniu i po zmianie lidera (ostatnie
zatwierdzenia, które nie zdążyły się zreplikować, mogą zniknąć).
Przetwarzanie po stronie klienta powinno być idempotentne albo odrzucać
duplikaty po parze (partycja, offset).

Zasady:

- Zatwierdź to, co przetworzono, przed kolejnym odczytem. Bez potokowania
  w jednej grupie: dwa odczyty pod rząd bez zatwierdzenia zwrócą te same
  rekordy, a dwa procesy czytające jedną grupę równolegle mogą dostać te same
  rekordy.
- Limit czasu odczytu po stronie klienta ustaw na `wait_ms` plus ok. 5 s
  (zapas na przekazanie żądania do lidera w klastrze).
- Pusta tablica `records` po upływie `wait_ms` to normalny wynik.

### Awaria lidera a `acks`

Semantyka co najmniej raz po awarii lidera (przejęcie partycji przez inny
węzeł) wymaga tematu z `acks=quorum` albo `acks=all`. Przy `acks=leader`
rekordy, których nowy lider nie dostał, mogą zostać pominięte po przejęciu.
Dotyczy to także trybu `auto`. To zachowanie niezależne od trybu zatwierdzania.

## Zatwierdzanie offsetów

`POST /v1/bus/instances/{instance_id}/topics/{topic}/commit?org_id=...&group=...`
(skrót bez instancji: `/v1/bus/topics/{topic}/commit`), `Content-Type:
application/json`, wymagany `Content-Length`. Żądanie przyjmuje tylko
parametry `org_id` i `group` (inne to 400).

```json
{"offsets":[{"partition":0,"offset":42},{"partition":1,"offset":7}]}
```

- `offset` to **następny** offset do odczytu, czyli offset ostatnio
  przetworzonego rekordu + 1 (dla każdej partycji maksimum z przetworzonych).
- 1–1024 wpisów, każda partycja co najwyżej raz. Limit treści to 256 KiB
  (256 bajtów na dozwolony wpis), więc pełna lista mieści się także
  z wcinaniem. Powyżej: 413.
- Odpowiedź 200: `{"committed":[{"partition":0,"offset":42},...]}` to offsety
  grupy PO wywołaniu. Zatwierdzenie jest idempotentne: offset niższy lub
  równy zatwierdzonemu niczego nie zmienia i nie jest błędem (odpowiedź
  podaje faktyczny offset), więc ponowienie po błędzie jest bezpieczne.
- Offset powyżej końca, który konsument może odczytać (high watermark
  partycji), nie jest przyjmowany. Gdy leży jeszcze w logu, ale nie jest
  widoczny dla konsumentów (nie zreplikowany), odpowiedź to 503 z
  `Retry-After` i wywołanie należy powtórzyć. Gdy leży za końcem logu, to 400.
  W obu przypadkach nic nie jest zapisywane dla tej partycji.
- Prawa jak przy odczycie: prawo `read` w ACL tematu, grupa zgodna z kluczem.
  Grupa wstrzymana przez operatora daje 409 `bus_group_paused`.
- 503 (`Retry-After: 1`) i 504 `bus_forward_outcome_unknown` należy powtórzyć
  z tymi samymi offsetami.

### Temat z wieloma liderami: częściowe zatwierdzenie

Temat z partycjami prowadzonymi przez różne węzły to stan przejściowy (po
awarii, do czasu, aż prowadzenie wróci na jeden węzeł), a nie normalna
konfiguracja. W takim stanie zatwierdzenie jest wykonywane po kolei, lider po
liderze. **503 lub 504 może oznaczać, że część partycji została
już zatwierdzona** (wcześniejsze wywołania zostają). Powtórzenie całego tego
samego wywołania jest bezpieczne, bo zatwierdzenie jest idempotentne.

Audyt: klucz ogólny zapisuje `bus.rest.commit`, a użytkownik
`bus.consume.commit`. W obu liczba rekordów (partycji) to partycje przetworzone
przez zakończone kroki (także te, których offset już stał na miejscu),
a nie wszystkie przesłane. Wpis użytkownika zawiera `complete=false`, gdy
późniejszy krok zakończył się błędem.

### Replikacja zatwierdzeń a awaria lidera

Zatwierdzone offsety są replikowane do pozostałych węzłów w oknie ok. 500 ms.
Zatwierdzenia z ostatniego ok. 0,5 s przed awarią lidera mogą zaginąć: nowy
lider zaczyna od wcześniejszego offsetu i te rekordy są czytane ponownie
(dlatego przetwarzanie ma być idempotentne).

### Reset offsetu a zatwierdzenia z REST

Przed ręczną zmianą pozycji grupy wstrzymaj grupę. Zatwierdzenie z jeszcze
działającego konsumenta REST może nadpisać zmianę (przesunięcie nie unieważnia
zatwierdzeń wysłanych później). Wstrzymana grupa odrzuca odczyt i zatwierdzenia
(409 `bus_group_paused`), więc nowa pozycja się utrzyma.

W GUI: topik → sekcja **Odbiorcy** → grupa (klucz widnieje pod nazwą systemu)
→ **Wstrzymaj**, potem **Miejsce czytania** → **Przesuń** przy partycji
(„Od wybranego numeru”, „Od wybranej chwili” albo „Od najnowszej”), na końcu
**Wznów**. Wstrzymanie i przesunięcie działają tylko w GUI węzła, który prowadzi
topik; na pozostałych węzłach przyciski są nieaktywne i podpowiedź wskazuje
właściwy węzeł.

## TLS i certyfikaty

Węzły serwują HTTPS, domyślnie z certyfikatem samopodpisanym. Klient musi
ufać temu certyfikatowi, inaczej połączenie kończy się błędem (Java: PKIX,
C#: błąd SSL, curl: błąd weryfikacji):

- **Plik CA (zalecane):** wskaż plik PEM z certyfikatem CA węzła (przy
  certyfikacie samopodpisanym: sam certyfikat). Przykłady z `clients/bus`
  czytają go ze zmiennej `TENTABUS_CA_FILE`, a każda biblioteka ma opcję
  w konstruktorze (C i C++: `CURLOPT_CAINFO`, Java: `SSLContext` z PEM,
  C#: walidacja łańcucha względem podanego CA).
- **Wyłączenie weryfikacji (tylko do rozwoju):** `TENTABUS_INSECURE=1`
  (w bibliotekach opcja `insecure`). Nie używaj tego na produkcji: klient
  przestaje sprawdzać, z kim rozmawia, a klucz API trafia do dowolnego
  serwera podszywającego się pod węzeł.

## Ograniczenie liczby żądań i ponawianie (429, 503)

Brama `/v1` ogranicza liczbę żądań na klucz: 429 `rate_limit_exceeded` z
nagłówkiem `Retry-After` (sekundy). Throttling samego busa to 429
`rate_limit_error`. Klient powinien na 429 i 503 odczekać tyle, ile podaje
`Retry-After` (brak nagłówka: 1 s), i ponowić to samo żądanie, z górnym
limitem prób (przykłady: do 5 prób i najwyżej 30 s jednego oczekiwania).
Zwykłe 429 i 503 publikacji (bez `bus_partially_published`) to odmowa przed
zapisem, także przed zapisem kopii w DLQ, i można je powtórzyć. Po 504 zapis
mógł się udać, a powtórzenie może zapisać rekordy drugi raz, także przy kluczu
idempotencji. 500 `bus_partially_published` nie jest ponawiany w całości:
ponownie wysyła się tylko rekordy o stanie `not_stored`, patrz „Częściowo
zapisana publikacja”.
Publikacji, odczytu i zatwierdzenia odrzuconych z 409 `bus_environment_mismatch`
nie ponawiaj: temat należy do innego środowiska (Dev, Test, Prod) niż węzeł,
do którego trafiło żądanie, i nic nie zostało zapisane, odczytane ani
zatwierdzone. Wyślij żądanie do węzła ze środowiska tematu.
Ponawianie odczytu w trybie `manual` i zatwierdzenia jest zawsze bezpieczne. Biblioteki zwracają `Retry-After` w
błędzie (`retry_after`), a przykłady go stosują.

## Aktualizacja klastra (wersje mieszane)

Tryb `manual` (odczyt i zatwierdzenie) wymaga, żeby lider partycji znał nową
ramkę przekazywania. W trakcie aktualizacji klastra, gdy liderem jest węzeł
w starszej wersji, odczyt z `commit=manual` i zatwierdzenie mogą odpowiadać
503 `bus_not_leader` (z `Retry-After`), dopóki wszystkie węzły nie zostaną
zaktualizowane. Klient powtarza wywołanie. Nic nie zostało odczytane ani
zatwierdzone. Tryb `auto` działa jak dotąd. Informacja o możliwościach węzła
jest odświeżana po każdym ponownym połączeniu z nim.

Publikacja przekazana do lidera w starszej wersji może skończyć się częściej
niż zwykle odpowiedzią 500 `bus_partially_published` z rekordami `uncertain`:
starszy węzeł nie mówi, które rekordy skierował do DLQ, ani które partycje
potwierdziły repliki, gdy zapis się nie udał (patrz „Częściowo zapisana
publikacja”).

## Limity w skrócie

| Element | Limit |
| --- | --- |
| Rekordów w publikacji | 1000 |
| `max_records` odczytu | 1–1000 (domyślnie 100; spoza zakresu przycinane) |
| `wait_ms` | do 5000 ms (więcej jest przycinane do 5000) |
| Wpisów w zatwierdzeniu | 1–1024, partycja co najwyżej raz |
| Treść zatwierdzenia | 256 KiB |
| Treść rejestracji schematu | 320 KiB |
| Treść żądania | wymagany `Content-Length` (411 bez niego) |

## Typowa pętla klienta (manual)

1. `GET .../records?commit=manual` (limit czasu > `wait_ms` + 5 s).
   Na 429 i 503 odczekaj `Retry-After` i ponów.
2. Przetwórz rekordy idempotentnie.
3. `POST .../commit` z `max(offset)+1` na partycję (klienty: pomocnik
   `offsetsToCommit` albo jego odpowiednik).
4. Na 429, 503 i 504 odczekaj (`Retry-After`, domyślnie 1 s) i powtórz
   zatwierdzenie z tymi samymi offsetami. Na 409 `bus_group_paused` czekaj na
   wznowienie grupy.
