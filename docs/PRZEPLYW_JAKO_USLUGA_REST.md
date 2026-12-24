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
