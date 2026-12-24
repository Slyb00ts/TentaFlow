# Przepływ jako usługa REST

Opublikowany przepływ może mieć własny adres. System zewnętrzny wysyła dane w JSON
i w odpowiedzi dostaje wynik przepływu.

## Włączenie

1. W edytorze przepływu otwórz „Ustawienia”, włącz udostępnienie w API i podaj nazwę.
   Nazwa jest częścią adresu.
2. Włącz „Udostępnij jako usługę REST”. Okno pokazuje adres usługi i adres jej opisu.
3. Niekonieczne: w „Więcej ustawień” wpisz, jakich danych wymaga usługa (JSON Schema).
4. Na ekranie „Dostęp i klucze API” nadaj kluczowi prawo do tego przepływu.

Wycofanie nazwy z API wyłącza też usługę.

## Wywołanie

```
curl -X POST https://<serwer>/v1/flows/<nazwa> \
  -H "Authorization: Bearer <klucz>" \
  -H "Content-Type: application/json" \
  -d '{"pesel": "00000000000", "badanie": "morfologia"}'
```

- Przepływ dostaje dane jako `payload`, więc blok czyta je np. jako `payload.badanie`.
  Blok z modelem widzi ten sam JSON jako pytanie.
- Odczyt pola, którego nie przysłano, kończy przepływ błędem. Dla pola nieobowiązkowego
  użyj `has`, np. w warunku: `has(payload.pilne) && payload.pilne == 'tak'`.
- Wynik w JSON wraca bez zmian, tekst jako `{"text": "..."}`, plik jako jego bajty.
  Gdy przepływ nie ma wyniku, odpowiedź to `204` bez treści.
- Usługa działa tak samo jak wywołanie przepływu po nazwie modelu w
  `/v1/chat/completions`: te same prawa, limity i zapisy w „Zdarzeniach”.

| Odpowiedź | Znaczenie |
|---|---|
| `400 invalid_json` | treść nie jest JSON-em |
| `400 invalid_input` | dane nie pasują do opisu; odpowiedź podaje pole i regułę, bez wartości |
| `401` | brak klucza albo zły klucz |
| `404 not_found` | nie ma takiej usługi albo klucz nie ma do niej prawa; odpowiedź jest ta sama |
| `411` | brak nagłówka `Content-Length`; curl i większość bibliotek dodają go same |
| `413` | treść większa niż 64 MB |
| `429`, `503` | za dużo zapytań; ponów po czasie z nagłówka `Retry-After` |
| `500 internal_error` | przepływ się nie powiódł; powód widać w „Zdarzeniach” |

Przy `400` i `404` przepływ się nie uruchamia.

## Zlecenie w tle

Gdy przepływ pracuje dłużej, niż system chce czekać na odpowiedź, np. model czyta
duży plik, te same dane wysyła się pod adres z `/jobs` na końcu:

```
curl -i -X POST https://<serwer>/v1/flows/<nazwa>/jobs \
  -H "Authorization: Bearer <klucz>" \
  -H "Content-Type: application/json" \
  -d '{"bucket": "badania", "plik": "2026/12/rtg-0001.dcm"}'
```

Odpowiedź `202` przychodzi od razu i podaje numer zadania:

```json
{
  "id": "5f0c…",
  "state": "waiting",
  "created_at": "2026-12-24T02:15:07.120Z",
  "started_at": null,
  "ended_at": null,
  "error": null,
  "status_url": "/v1/flows/<nazwa>/jobs/5f0c…",
  "result_url": "/v1/flows/<nazwa>/jobs/5f0c…/result"
}
```

| Wywołanie | Co robi |
|---|---|
| `GET <status_url>` | podaje stan: `waiting`, `running`, `done`, `failed` albo `cancelled` |
| `GET <result_url>` | oddaje wynik, w tej samej postaci co usługa |
| `DELETE <status_url>` | zatrzymuje zadanie, a zakończone usuwa razem z wynikiem |

- Zadanie widzi tylko klucz, którym je wysłano. Inny klucz dostaje `404`.
- Wynik przed końcem zadania to `409 not_ready`. Nagłówek `Retry-After` mówi, za ile
  sekund zapytać ponownie. `409` dostaje się też po wynik zadania, które się nie
  powiodło; odpowiedź podaje powód.
- Naraz pracują 4 zadania, następne czekają w kolejności. Gdy czeka ich 500 albo ich
  dane zajmują razem 256 MB, serwer odpowiada `503 too_many_jobs`. Dlatego dużego
  pliku nie wysyła się w treści, tylko podaje jego miejsce, a przepływ albo model
  sam go pobiera.
- Gdy model jest zajęty, zadanie próbuje ponownie przez godzinę.
- Wynik czeka 7 dni od końca zadania, potem serwer go usuwa.
- Zadanie jest na węźle, który je przyjął, więc o stan i wynik pyta się ten sam
  adres serwera.
- Zadania przerwanego przez zatrzymanie serwera program sam nie zaczyna od nowa, bo
  przepływ mógł już coś zapisać albo wysłać. Ma ono stan `failed` z kodem
  `interrupted` i trzeba je wysłać ponownie.

## Opis OpenAPI

`GET /v1/flows/<nazwa>/openapi.json` z tym samym kluczem zwraca opis OpenAPI 3.1 tej
jednej usługi razem z opisem danych. Ogólny opis całego API (`/docs`) nie wymienia
nazw usług, bo jest publiczny.

## Opis danych

Działa ta sama część JSON Schema co w rejestrze schematów TentaBus, m.in. `type`,
`properties`, `required`, `enum`, `pattern`, `minimum`, `items` i odwołania `$ref`
wewnątrz opisu. Reguła, której serwer nie sprawdza, np. `if`, jest odrzucana przy
zapisie, a nie pomijana po cichu.

Opis sprawdza tylko wywołania pod adresem usługi. Wywołanie tego samego przepływu przez
`/v1/chat/completions` ma swój format i opisu nie używa.

## Usługa SOAP

Ten sam przepływ może być też usługą SOAP 1.1 i 1.2 dla systemów, które nie mówią
JSON-em. W deklaracji usługi (`rest_service` w opisie przepływu) potrzebne są:

- `"soap": true`,
- `input_schema`: co usługa przyjmuje,
- `output_schema`: co usługa zwraca.

Oba opisy muszą być obiektami z polami. Z nich powstaje WSDL. Ekran ustawień
przepływu jeszcze tych pól nie pokazuje.

| Adres | Co robi |
|---|---|
| `GET /v1/flows/<nazwa>/soap?wsdl` | WSDL: jedna czynność `Run`, porty `FlowSoap11` i `FlowSoap12` pod tym samym adresem |
| `POST /v1/flows/<nazwa>/soap` | pytanie SOAP; odpowiedź `RunResponse` z polami wyniku |

- Klucz API idzie w nagłówku `Authorization: Bearer <klucz>`, także przy pobieraniu
  WSDL. Prawa, limity, zapisy w „Zdarzeniach” i sprawdzanie danych są te same co przy
  REST. Pytanie może też przyjść bez klucza, z nazwą i hasłem w samej wiadomości
  (niżej).
- Adres w WSDL bierze się z adresu, przez który ludzie logują się do programu
  (ustawienie `oauth_redirect_base_url`). Bez niego z adresu, pod który przyszło
  pytanie o WSDL.
- Rodzaje pól: tekst `xs:string`, data `xs:date`, data z godziną `xs:dateTime`,
  godzina `xs:time`, adres `xs:anyURI`, liczba całkowita `xs:long`, liczba
  `xs:decimal`, tak lub nie `xs:boolean`, `contentEncoding: base64` jako
  `xs:base64Binary`, `enum` jako lista wartości, tablica jako powtarzane pole, obiekt
  jako pole z polami w środku, `["string", "null"]` jako `nillable`. Opis pola
  (`description`) trafia do WSDL.
- Zapis przepływu odmawia usługi SOAP, której opisu nie da się zapisać w XML: nazwa
  pola ze spacją albo zaczynająca się od cyfry, `$ref`, `oneOf`, `anyOf`, `allOf`,
  pole bez rodzaju, tablica tablic, więcej niż 400 pól albo 32 poziomy. Komunikat
  podaje pole.
- WS-Addressing: odpowiedź podaje `RelatesTo` z numerem pytania. Odpowiedź idzie tylko
  tym samym połączeniem; pytanie z `ReplyTo` na inny adres dostaje błąd
  `wsa:OnlyAnonymousAddressSupported`, a z inną czynnością `wsa:ActionNotSupported`.
- Wiadomość bez DTD i encji, najwyżej 16 MB, 1 mln węzłów i 100 poziomów. Nagłówek z
  `mustUnderstand`, którego usługa nie zna, daje błąd `MustUnderstand`. Załączniki
  (MTOM) nie są czytane.
- Błąd (Fault) mówi zdaniem po angielsku, czy winne jest pytanie (`Client` w SOAP 1.1,
  `Sender` w 1.2), czy usługa (`Server`, `Receiver`). Gdy przepływ się nie powiódł,
  w `detail` jest tylko numer zdarzenia (`Failure/event`), pod którym reszta jest w
  dzienniku serwera. Wynik, który nie pasuje do `output_schema`, nie wychodzi; pytający
  dostaje błąd usługi z numerem zdarzenia. Przepływ, który oddaje plik, nie nadaje się
  na usługę SOAP.
- Kody HTTP: odpowiedź `200`; błąd SOAP 1.1 zawsze `500`; błąd SOAP 1.2 z kodem
  `Sender` `400`, pozostałe `500`. Nieznana usługa i brak prawa dają ten sam `404`
  co przy REST.

### Logowanie w wiadomości (WS-Security)

Systemy, które nie umieją dodać nagłówka HTTP, logują się w samej wiadomości:
nagłówek `wsse:Security` z `wsse:UsernameToken` (WS-Security 1.1, profil
UsernameToken 1.0). Nazwę i hasło dostaje klucz API; pytanie wchodzi wtedy jako ten
klucz, z jego prawami, limitem i zapisami w „Zdarzeniach”.

- Login nadaje administrator poleceniem na serwerze, z tym samym `--home` (i `--db`,
  jeśli serwer go ma), co serwer. Hasło idzie na standardowe wejście, więc nie ma go w
  historii poleceń ani na liście procesów:

  ```sh
  printf '%s\n' "$HASLO" | tentaflow --home /opt/tentaflow soap-login set --key <uid klucza> --user izba
  tentaflow --home /opt/tentaflow soap-login show --key <uid klucza>
  tentaflow --home /opt/tentaflow soap-login remove --key <uid klucza>
  ```

  Klucz ma jeden login, nazwa należy do jednego klucza. Nazwa: 3 do 128 znaków
  (litery, cyfry, `.`, `_`, `-`, `@`); hasło: 12 do 256 znaków. Klucz mostu nie
  dostaje loginu. Ekran kluczy API loginu jeszcze nie pokazuje.
- Hasło jest w bazie zaszyfrowane tym samym szyfrem co inne tajne ustawienia i
  związane z nazwą i kluczem: przeniesione do innego klucza się nie otworzy.
  Skasowanie klucza kasuje jego login, także na węzłach, do których dojdzie
  skasowanie klucza. Login działa na węźle, na którym go nadano; z kluczem do innych
  węzłów nie wędruje. Eksport danych zawiera nazwę i klucz, bez hasła.
- Hasło jawne (`PasswordText`) albo skrót (`PasswordDigest`: Base64 z SHA-1 z
  `Nonce`, `Created` i hasła). Oba tylko przez połączenie szyfrowane (https). Skrót
  musi mieć `Nonce` (8 do 128 bajtów) i `wsu:Created` nie dalej niż 5 minut od zegara
  serwera. `Nonce` skrótu, który wpuścił pytanie, jest pamiętany do końca tego okna,
  więc ta sama wiadomość drugi raz nie wejdzie; stare wpisy znikają przy następnym
  zapisie. `wsu:Timestamp` w nagłówku jest sprawdzany tak samo.
- Pytanie bez klucza i bez loginu, ze złym hasłem albo nieznaną nazwą dostaje ten
  sam błąd i nie dowiaduje się, czy usługa istnieje. Dopiero po zalogowaniu działają
  prawa: brak prawa do usługi daje ten sam `404` co nieznana usługa.
- Pytanie z kluczem w nagłówku i loginem w wiadomości dostaje błąd: tylko jedno z
  nich.
- Kody błędów WS-Security (w SOAP 1.1 w `faultcode`, w 1.2 w `Subcode`):
  `wsse:InvalidSecurity` (brak loginu, login i klucz naraz, połączenie bez
  szyfrowania), `wsse:UnsupportedSecurityToken` (podpis, szyfrowanie, inny token,
  nieznany rodzaj hasła), `wsse:InvalidSecurityToken` (loginu nie da się odczytać),
  `wsse:MessageExpired` (czas poza oknem), `wsse:FailedAuthentication` (zła nazwa
  albo hasło, wyłączony albo skasowany klucz, powtórzony `Nonce`). Adres, z którego
  klucz nie może pytać, i przekroczony limit dają te same odpowiedzi `403` i `429`
  co przy kluczu w nagłówku.
- WSDL pobiera się z kluczem w nagłówku. Systemowi, który ma tylko login, daje się
  plik WSDL pobrany wcześniej.
