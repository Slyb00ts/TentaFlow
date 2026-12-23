# Magazyn danych: rodzaj, opis i szukanie plików

Dokument dla autorów programów, które zapisują pliki przez S3 i chcą je potem
odnaleźć, oraz dla administratora magazynu. Wszystko działa pod adresem
magazynu i z tym samym kluczem S3, którym program zapisuje pliki. Osobnego API
ani osobnego klucza nie ma.

## Co magazyn wie o pliku

| Co | Skąd |
| --- | --- |
| Rodzaj | Rozpoznany z zawartości przy zapisie. Nazwa pliku i `Content-Type` o nim nie decydują. |
| Opis | Nagłówki `x-amz-meta-*` wysłane przez program albo pola wypełnione w konsoli. To te same wartości. |
| SHA-256 zawartości | Policzona przy zapisie, a dla pliku wysłanego częściami chwilę później, w tle. Plikom sprzed aktualizacji liczy ją przycisk w ustawieniach bucketu, a zaszyfrowane kluczem klienta (SSE-C) jej nie mają. Więcej: `S3_ZGODNOSC_PRZESYLU.md`. |
| Rozmiar, data zapisu, ETag, wersja, etykiety | Jak w każdym S3. |

### Rodzaje

| Wartość | Plik |
| --- | --- |
| `fastq`, `bam`, `cram`, `vcf`, `bcf` | Dane genetyczne, także spakowane `gzip` i `bgzip` (pole `packing`). |
| `dicom` | Badanie obrazowe. |
| `png`, `jpeg`, `gif`, `tiff`, `webp`, `bmp`, `jp2`, `heic` | Obraz. |
| `unrecognised` | Żaden z powyższych. Pole `doubt` mówi dlaczego. |

Zapis nigdy nie jest odrzucany z powodu rodzaju. Powody w `doubt.why`:

| `why` | Co się stało |
| --- | --- |
| `empty` | Plik jest pusty. |
| `unknown` | To żaden ze znanych rodzajów, a nazwa żadnego nie obiecuje. |
| `not_what_named` | Nazwa obiecuje rodzaj `named`, zawartość nie jest żadnym ze znanych. |
| `another_kind` | Nazwa obiecuje `named`, w środku jest `looks`. |
| `truncated` | Plik zaczyna się jak `looks`, ale jest ucięty. |
| `damaged` | Plik zaczyna się jak `looks`, a dalej jest uszkodzony. |
| `customer_key` | Plik zapisano wcześniej z kluczem klienta (SSE-C), więc magazyn nie może go przeczytać. |

Magazyn ogląda pierwsze i ostatnie 64 KiB w czasie zapisu, także przy wysyłce
częściami. Nie wczytuje pliku do pamięci i nie czyta go drugi raz. Dwóch rzeczy
tak nie widać: uszkodzenia w środku dużego pliku i ucięcia dużego pliku
spakowanego zwykłym `gzip`, bo ten format nie ma znacznika końca (`bgzip`, BAM
i CRAM go mają). Oba wykrywa suma kontrolna, którą program wysyła razem
z plikiem.

Pliki sprzed aktualizacji dostają rodzaj w tle. Do tego czasu `kind` ma wartość
`null`.

### Opis

Pola opisu ustala się dla bucketu w konsoli: **Magazyn danych**, bucket,
**Ustawienia**, „Pola opisu”. Nowy bucket ma cztery:

| Nagłówek | Pole |
| --- | --- |
| `x-amz-meta-analysis-type` | typ analizy |
| `x-amz-meta-material-source` | źródło materiału |
| `x-amz-meta-platform` | platforma |
| `x-amz-meta-operator` | operator |

Można je usunąć i dodać własne: tekst, listę, liczbę albo datę. Nazwa dla
programów składa się z małych liter, cyfr, `-` i `_`.

- Plik z wartością spoza listy albo z nagłówkiem, którego nie ma wśród pól, też
  zostaje przyjęty. Pola pilnują tylko tego, co ludzie wpisują w konsoli.
- Opis zmienia się w konsoli na stronie pliku („Opis”, przycisk „Zmień”).
  Zawartość, wersja i data zapisu pliku zostają bez zmian, a „Historia zmian”
  mówi kto, kiedy i co zmienił. Zmiany poprzednich wersji widzi tylko ktoś, kto
  może te wersje otworzyć (`s3:GetObjectVersion`). Program zmienia opis jak w każdym S3: kopiuje
  plik na jego własne miejsce (`x-amz-metadata-directive: REPLACE`).
- Opis widzi każdy, kto może otworzyć plik. Nie wpisuj w nim danych pacjentów.

## Szukanie: `GET /_search`

Podpisane żądanie `GET` pod adresem magazynu, z podpisem AWS SigV4 (region
`us-east-1`, usługa `s3`), takim jak przy każdym żądaniu S3. Odpowiada
w JSON.

Zapis pliku z opisem, a potem szukanie:

```bash
S3=https://magazyn.example:9000
PODPIS=(--aws-sigv4 aws:amz:us-east-1:s3 --user "$KLUCZ:$SEKRET")

curl "${PODPIS[@]}" -T probka-17.vcf.gz \
  -H 'x-amz-meta-analysis-type: WGS' \
  -H 'x-amz-meta-platform: NovaSeq X' \
  "$S3/badania/2026/probka-17.vcf.gz"

curl "${PODPIS[@]}" \
  "$S3/_search?kind=vcf&meta.analysis-type=wgs&from=2026-01-01&min-size=1000"
```

```json
{
  "files": [
    {
      "bucket": "badania",
      "key": "2026/probka-17.vcf.gz",
      "versionId": "000000000000001c8aa2c7122f8e7d5c",
      "isLatest": true,
      "size": 18734112,
      "lastModified": "2026-12-23T09:14:02.511Z",
      "etag": "5d41402abc4b2a76b9719d911017c592",
      "contentType": null,
      "kind": "vcf",
      "packing": "bgzip",
      "sha256": "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
      "metadata": { "analysis-type": "WGS", "platform": "NovaSeq X" }
    }
  ],
  "next": null,
  "indexing": false,
  "unavailable": []
}
```

Plik otwiera się potem zwykłym `GET /badania/2026/probka-17.vcf.gz`, a gdy
odpowiedź podała `versionId`, z `?versionId=...`.

### Warunki

Plik musi spełnić wszystkie podane. Bez żadnego warunku odpowiedź to najnowsze
pliki.

| Parametr | Znaczenie |
| --- | --- |
| `name` | Fragment nazwy razem z folderami, bez rozróżniania wielkości liter. |
| `bucket` | Tylko ten bucket. |
| `kind` | Rodzaj z tabeli wyżej, także `unrecognised`. |
| `from`, `to` | Zapisane od i do. Dzień (`2026-12-23`, liczony w UTC, `to` z całym tym dniem) albo chwila (`2026-12-23T08:00:00Z`, `to` bez niej samej). |
| `min-size`, `max-size` | Rozmiar w bajtach od i do, włącznie. |
| `meta.<pole>` | Wartość z opisu, bez rozróżniania wielkości liter. Zakończona `*` oznacza początek wartości: `meta.platform=NovaSeq*`. |
| `tag.<etykieta>` | Wartość etykiety, tak samo. |
| `sha256` | Suma SHA-256 zawartości, 64 cyfry szesnastkowe. |
| `versions` | `true`: także poprzednie wersje. Bez tego tylko bieżące. |
| `limit` | Ile plików naraz: od 1 do 1000, domyślnie 100. |
| `after` | Dalszy ciąg: wartość `next` z poprzedniej odpowiedzi, z tymi samymi warunkami. |

Nieznany albo powtórzony parametr to błąd 400, żeby literówka w warunku nie
poszerzyła wyniku. W adresie znaki spoza ASCII i `*` koduje się procentowo.

### Odpowiedź

- `files` są ułożone od najnowszych. `metadata` zawiera wszystkie nagłówki
  `x-amz-meta-*` pliku, bez przedrostka. `sha256` jest tylko wtedy, gdy
  magazyn zna sumę. Bieżący plik zapisany bez wersjonowania ma `versionId`
  równe `null`.
- `next`: gdy nie jest `null`, plików może być więcej. Magazyn przeszukuje
  najwyżej 1,5 sekundy na jedno żądanie, więc strona może być krótsza niż
  `limit`, a nawet pusta. Koniec oznacza dopiero `next` równe `null`.
- `indexing`: `true`, gdy magazyn przegląda jeszcze pliki, na przykład po
  aktualizacji albo po przerwie w pracy bazy ze spisem, albo gdy pytasz
  o rodzaj, a rodzaju części starszych plików jeszcze nie ustalił. Części
  plików może w wyniku brakować. Nowy albo zmieniony plik da się znaleźć
  zwykle po sekundzie lub dwóch.
- `unavailable`: węzły magazynu, które nie odpowiedziały. Ich plików
  w wyniku nie ma.

### Prawa

Wynik zawiera tylko pliki, które właściciel klucza może zobaczyć na liście
i otworzyć. Magazyn sprawdza to dla każdego znalezionego pliku tą samą kontrolą
co przy pobieraniu, razem z regułami bucketu, folderów i etykiet. Poprzednie
wersje wymagają `s3:GetObjectVersion`, a szukanie po etykietach
`s3:GetObjectTagging`. O tym, ile plików pominięto, odpowiedź nie mówi.
Żądanie bez podpisu dostaje 403, także gdy bucket jest publiczny.

### Błędy

Jak w S3, w XML:

| Status | Kod | Co zrobić |
| --- | --- | --- |
| 400 | `InvalidArgument` | Popraw parametr, który wymienia komunikat. |
| 403 | `AccessDenied`, `InvalidAccessKeyId`, `SignatureDoesNotMatch` | Sprawdź klucz, sekret i zegar komputera. |
| 503 | `SlowDown`, `ServiceUnavailable` | Powtórz żądanie po chwili. |

## Dla administratora: spis plików

Szukanie korzysta ze spisu, który każdy węzeł prowadzi dla swoich bucketów.
Prawda o pliku, także jego opis i historia zmian, jest w bazie bucketu na
wolumenie. Spis powstaje z niej i można go w każdej chwili odtworzyć, więc
kopii zapasowej nie potrzebuje.

- Spis jest osobnym plikiem SQLite na węźle albo bazą PostgreSQL, do wyboru
  w **Magazyn danych**, **Węzły**, ustawienia węzła, „Spis plików do
  wyszukiwania”. Główna baza TentaFlow go nie zawiera. Połączenie z PostgreSQL
  dodaje się w TentaBus, w zakładce „Mostki”, jako „Dziennik komunikatów”,
  i włącza ten mostek. Gdy konto bazy nie może zakładać tabel, okno pokazuje
  skrypt dla jej administratora.
- Po przejściu na PostgreSQL plik spisu znika z węzła. Po powrocie do pliku
  i po odinstalowaniu magazynu tabele `s3_file*` zostają w tamtej bazie, razem
  z opisami plików. Usuwa je jej administrator.
- W PostgreSQL rozszerzenie `pg_trgm` przyspiesza szukanie po fragmencie nazwy.
  Bez niego szukanie też działa.
- Po zmianie miejsca, utracie spisu albo odtworzeniu wolumenu ze starej kopii
  magazyn sam zauważa różnicę i czyta bucket od nowa, stronami. Zakładka
  „Węzły” mówi wtedy, że spis powstaje. Zapis i odczyt plików działają w tym
  czasie normalnie.
