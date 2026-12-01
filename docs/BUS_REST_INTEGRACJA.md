# TentaBus REST: integracja klientów zewnętrznych

Dokument dla autorów aplikacji, które publikują i czytają rekordy busa przez
REST (`/v1/bus`). Pełny kontrakt (każdy kod błędu, każdy parametr) jest
w `/openapi.json` i na stronie `/docs`. Tu jest to, co trzeba wiedzieć, żeby
napisać poprawnego klienta. Gotowe klienty w C, C++, Javie i C# leżą
w `clients/bus/` (każdy z przykładem i testami jednostkowymi).

## Uwierzytelnianie i uid klucza

Klucz API przekazuje się w nagłówku `Authorization: Bearer <klucz>`. Klucz
ogólny może czytać i zatwierdzać wyłącznie w grupach konsumentów `k:<uid>`
lub `k:<uid>.<nazwa>`. Uid to pole `key_id` zwracane przy tworzeniu klucza.
Widać go też na liście kluczy i w oknie wydania klucza w TentaBus. Cudza grupa
to 403.

## Publikacja

`POST /v1/bus/instances/{instance_id}/topics/{topic}/records?org_id=...`.
Treść to NDJSON (jeden rekord na linię), do 1000 rekordów na wywołanie.
Żądanie z treścią musi deklarować `Content-Length`. Kodowanie chunked jest
odrzucane (411 `length_required`), a treść ponad limit to 413
(`request_too_large` albo `payload_too_large`). Klienci z `clients/bus` zawsze
wysyłają `Content-Length`.

## Odczyt: dwa tryby dostarczania

`GET .../topics/{topic}/records?org_id=...&group=...&commit=auto|manual`.
Odczyt jest bezstanowy: zawsze zaczyna od zatwierdzonego offsetu grupy,
a nowa grupa zaczyna od najwcześniejszego rekordu. Parametry: `max_records`
(domyślnie 100, do 1000) i `wait_ms` (domyślnie i maksymalnie 5000).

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

Gdy partycje tematu prowadzą różne węzły, zatwierdzenie jest wykonywane po
kolei, lider po liderze. **503 lub 504 może oznaczać, że część partycji została
już zatwierdzona** (wcześniejsze wywołania zostają). Powtórzenie całego tego
samego wywołania jest bezpieczne, bo zatwierdzenie jest idempotentne.

Audyt: klucz ogólny zapisuje `bus.rest.commit`, a użytkownik
`bus.consume.commit`. W obu liczba rekordów (partycji) to partycje przetworzone
przez zakończone kroki (także te, których offset już stał na miejscu),
a nie wszystkie przesłane. Wpis użytkownika zawiera `complete=false`, gdy
późniejszy krok zakończył się błędem.

### Reset offsetu a zatwierdzenia z REST

Przed ręcznym resetem offsetu grupy wstrzymaj grupę. Zatwierdzenie z jeszcze
działającego konsumenta REST może nadpisać reset (reset nie unieważnia
zatwierdzeń wysłanych później). Wstrzymana grupa odrzuca zatwierdzenia
(409 `bus_group_paused`), więc reset się utrzyma. Wznów grupę po resecie.

## Aktualizacja klastra (wersje mieszane)

Tryb `manual` (odczyt i zatwierdzenie) wymaga, żeby lider partycji znał nową
ramkę przekazywania. W trakcie aktualizacji klastra, gdy liderem jest węzeł
w starszej wersji, odczyt z `commit=manual` i zatwierdzenie mogą odpowiadać
503 `bus_not_leader` (z `Retry-After`), dopóki wszystkie węzły nie zostaną
zaktualizowane. Klient powtarza wywołanie. Nic nie zostało odczytane ani
zatwierdzone. Tryb `auto` działa jak dotąd. Informacja o możliwościach węzła
jest odświeżana po każdym ponownym połączeniu z nim.

## Limity w skrócie

| Element | Limit |
| --- | --- |
| Rekordów w publikacji | 1000 |
| `max_records` odczytu | 1–1000 (domyślnie 100) |
| `wait_ms` | do 5000 ms |
| Wpisów w zatwierdzeniu | 1–1024, partycja co najwyżej raz |
| Treść zatwierdzenia | 256 KiB |
| Treść rejestracji schematu | 320 KiB |
| Treść żądania | wymagany `Content-Length` (411 bez niego) |

## Typowa pętla klienta (manual)

1. `GET .../records?commit=manual` (limit czasu > `wait_ms` + 5 s).
2. Przetwórz rekordy idempotentnie.
3. `POST .../commit` z `max(offset)+1` na partycję (klienty: pomocnik
   `offsetsToCommit` albo jego odpowiednik).
4. Na 503/504 powtórz zatwierdzenie z tymi samymi offsetami. Na 409 czekaj na
   wznowienie grupy.
