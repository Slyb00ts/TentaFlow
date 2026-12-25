# Wywoływanie modeli z programu

Każdy model na platformie ma adres HTTPS. Program wysyła żądanie z kluczem API i dostaje
odpowiedź w JSON. Klucz zakłada administrator w „Dostęp i klucze API” i zaznacza, czego wolno
nim używać.

| Model | Adres | Jak go udostępnić |
|---|---|---|
| językowy, także z obrazem | `/v1/chat/completions` | uruchom model i zapisz jego wersję |
| każdy inny: klasyfikacja, regresja, własny kontener, usługa innego systemu | `/v1/flows/<nazwa>` | przepływ z tym modelem, „Udostępnianie” → „Udostępnij jako usługę REST” |

Adres modelu językowego jest zgodny z OpenAI, więc działają z nim gotowe biblioteki. Adres
przepływu ma swój opis OpenAPI pod `/v1/flows/<nazwa>/openapi.json`, a dla długich obliczeń
także zlecenia w tle pod `/v1/flows/<nazwa>/jobs`. Więcej jest w
[PRZEPLYW_JAKO_USLUGA_REST.md](PRZEPLYW_JAKO_USLUGA_REST.md).

Wersję modelu zapisuje administrator raz: „Ochrona danych” → „Ustawienia” → „Przypisz wersję”.
Może to być commit z Hugging Face albo skrót SHA-256 pliku modelu. Bez niej serwer odmawia z kodem
`data_protection.model_version_required`, bo w ewidencji nie byłoby wiadomo, co odpowiedziało.
Modele wbudowane w program podają wersję same.

W przykładach są trzy zmienne środowiska: `API` to `https://serwer/v1`, `ADRES` to
`https://serwer/v1/flows/ocena-biopsji`, a `KLUCZ` to klucz API. Nie wpisuj klucza w kodzie.

## Model językowy

curl:

```bash
curl -s $API/chat/completions -H "Authorization: Bearer $KLUCZ" \
  --json '{"model": "asystent-rejestracji", "temperature": 0, "max_tokens": 40, "messages": [{"role": "user", "content": "Jakie miasto jest stolicą Polski?"}]}'
```

Python, biblioteka `openai`:

```python
import os, openai

llm = openai.OpenAI(base_url=os.environ["API"], api_key=os.environ["KLUCZ"])
odpowiedz = llm.chat.completions.create(
    model="asystent-rejestracji", temperature=0, max_tokens=40,
    messages=[{"role": "user", "content": "Jakie miasto jest stolicą Polski?"}])
print("Python:", odpowiedz.choices[0].message.content)
```

Node.js, biblioteka `openai`:

```js
import OpenAI from 'openai';

const llm = new OpenAI({ baseURL: process.env.API, apiKey: process.env.KLUCZ });
const odpowiedz = await llm.chat.completions.create({
  model: 'asystent-rejestracji', temperature: 0, max_tokens: 40,
  messages: [{ role: 'user', content: 'Jakie miasto jest stolicą Polski?' }],
});
console.log('Node.js:', odpowiedz.choices[0].message.content);
```

## Każdy inny model

Przepływ „Ocena biopsji” dostaje trzy pomiary i oddaje ocenę modelu. Żadna z wersji nie
potrzebuje dodatkowych bibliotek.

curl:

```bash
curl -s $ADRES -H "Authorization: Bearer $KLUCZ" \
  --json '{"promien_jader": 15.6, "tekstura": 21.4, "nierownosc_brzegu": 0.062}'
```

Python:

```python
import json, os, urllib.request

pomiary = {"promien_jader": 15.6, "tekstura": 21.4, "nierownosc_brzegu": 0.062}
zadanie = urllib.request.Request(os.environ["ADRES"], json.dumps(pomiary).encode(),
    {"Authorization": "Bearer " + os.environ["KLUCZ"], "Content-Type": "application/json"})
print("Python:", json.load(urllib.request.urlopen(zadanie)))
```

JavaScript, w Node.js:

```js
const pomiary = { promien_jader: 15.6, tekstura: 21.4, nierownosc_brzegu: 0.062 };
fetch(process.env.ADRES, {
  method: 'POST',
  headers: { Authorization: `Bearer ${process.env.KLUCZ}`, 'Content-Type': 'application/json' },
  body: JSON.stringify(pomiary),
}).then((odpowiedz) => odpowiedz.json()).then((ocena) => console.log('JavaScript:', ocena));
```

W przeglądarce działa to samo wywołanie `fetch`. Adres strony musi być na liście „Dostęp
i klucze API” → „Strony internetowe”, a klucz widzi każdy, kto otworzy stronę, dlatego daj mu
prawo tylko do tego jednego przepływu.

Java 11 lub nowsza, `java Ocena.java`:

```java
import java.net.URI;
import java.net.http.*;

class Ocena {
  public static void main(String[] args) throws Exception {
    var pomiary = "{\"promien_jader\": 15.6, \"tekstura\": 21.4, \"nierownosc_brzegu\": 0.062}";
    var zadanie = HttpRequest.newBuilder(URI.create(System.getenv("ADRES")))
        .header("Authorization", "Bearer " + System.getenv("KLUCZ"))
        .header("Content-Type", "application/json")
        .POST(HttpRequest.BodyPublishers.ofString(pomiary)).build();
    var odpowiedz = HttpClient.newHttpClient().send(zadanie, HttpResponse.BodyHandlers.ofString());
    System.out.println("Java: " + odpowiedz.body());
  }
}
```

Scala 2.13, `scala Ocena.scala`:

```scala
import java.net.URI
import java.net.http._

object Ocena extends App {
  val pomiary = """{"promien_jader": 15.6, "tekstura": 21.4, "nierownosc_brzegu": 0.062}"""
  val zadanie = HttpRequest.newBuilder(URI.create(sys.env("ADRES")))
    .header("Authorization", "Bearer " + sys.env("KLUCZ"))
    .header("Content-Type", "application/json")
    .POST(HttpRequest.BodyPublishers.ofString(pomiary)).build()
  val odpowiedz = HttpClient.newHttpClient().send(zadanie, HttpResponse.BodyHandlers.ofString())
  println("Scala: " + odpowiedz.body())
}
```

## Certyfikat serwera

Jeśli serwer ma certyfikat, któremu system nie ufa, np. własny certyfikat szpitala, wskaż go
programowi zamiast wyłączać sprawdzanie:

| Program | Ustawienie |
|---|---|
| curl | `CURL_CA_BUNDLE=szpital.pem` |
| Python | `SSL_CERT_FILE=szpital.pem` |
| Node.js | `NODE_EXTRA_CA_CERTS=szpital.pem` |
| Java, Scala | `-Djavax.net.ssl.trustStore=szpital.jks`, plik z `keytool -importcert -file szpital.pem -keystore szpital.jks -storetype JKS` |

## Gdy model nie odpowiada

| Kod | Co znaczy |
|---|---|
| 401 | brak klucza albo klucz jest cofnięty |
| 403 | z tego adresu IP nie wolno używać API |
| 404 | nie ma takiego modelu albo klucz nie ma do niego prawa |
| 429 | za dużo żądań w krótkim czasie |
