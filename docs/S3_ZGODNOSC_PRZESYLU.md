# Magazyn danych: zgodność pliku ze źródłem

Dokument dla autorów programów, które wysyłają pliki przez S3, oraz dla
administratora magazynu. Mówi, kiedy magazyn sprawdza plik, co odpowiada, gdy
plik zmienił się po drodze albo już tu jest, i gdzie widać wyniki.

## Sprawdzenie przy zapisie

Program podaje sumę kontrolną pliku, magazyn liczy ją z tego, co odebrał,
i porównuje. Niezgodny plik nie zostaje zapisany, a poprzednia wersja pod tą
nazwą zostaje bez zmian. Działa to w każdym buckecie, ze zwykłymi nagłówkami S3:

| Nagłówek | Kiedy |
| --- | --- |
| `x-amz-checksum-sha256`, `-sha1`, `-crc32`, `-crc32c`, `-crc64nvme` | Z plikiem, z częścią pliku albo z zamknięciem wysyłki częściami. |
| `Content-MD5` | Z plikiem albo z częścią pliku. |

Tak samo wykrywany jest plik ucięty: gdy przyszło mniej bajtów, niż zapowiada
`Content-Length`, albo gdy suma jest z całego pliku, a dotarł jego początek.

W Magazynie danych plik wysłany w konsoli („Wyślij pliki”) zawsze ma sumę SHA-256.
Przeglądarka liczy ją tylko na stronie otwartej przez `https`.

## Bucket, w którym suma jest obowiązkowa

Włącza się to w konsoli: **Magazyn danych**, bucket, **Ustawienia**,
„Sprawdzanie plików”. Nowe i dotychczasowe buckety mają to wyłączone. Od
włączenia:

- plik bez sumy jest odrzucany (`InvalidRequest`),
- wynik każdego sprawdzenia, także dobry, trafia na listę w zakładce
  **Przesył**,
- liczą się dwa dodatkowe nagłówki, które może wysłać każdy program S3, z plikiem
  dowolnej wielkości:

| Nagłówek | Znaczenie |
| --- | --- |
| `x-amz-meta-source-sha256` | SHA-256 całego pliku u nadawcy, 64 cyfry szesnastkowe. Wystarczy za sumę, także gdy plik idzie w częściach bez sum. |
| `x-amz-meta-source-id` | Identyfikator pliku w systemie źródłowym, do 1024 bajtów. Widać go na liście i w raporcie. |

Plik w częściach ma sumę, gdy ma ją każda część, gdy podano ją przy zamknięciu
wysyłki dla całego pliku albo w `x-amz-meta-source-sha256` przy jej rozpoczęciu.
W innych bucketach te dwa nagłówki są zwykłym opisem pliku i niczego nie zmieniają.

Przykład:

```bash
sum=$(sha256sum seria-0419.dcm | cut -d' ' -f1)
aws s3 cp seria-0419.dcm s3://tomografia/2026/seria-0419.dcm \
  --metadata "source-id=PACS-0419,source-sha256=$sum"
```

## Ten sam plik drugi raz

Magazyn nie zakłada drugiej kopii w dwóch przypadkach, zawsze w obrębie jednego
bucketu i tylko wobec plików, które są w nim teraz (nie poprzednich wersji):

1. Suma jest obowiązkowa, program podał `x-amz-meta-source-id`, a plik z tym
   identyfikatorem i tą samą zawartością już tu jest. Ten sam identyfikator z inną
   zawartością to nowa wersja, a nie powtórka.
2. W „Sprawdzaniu plików” włączono „Nie przyjmuj pliku, który już tu jest”. Wtedy
   liczy się sama zawartość. Puste pliki są z tego wyłączone.

Odpowiedź to `409` z kodem `ObjectAlreadyStored`. Program, który tylko powtórzył
żądanie po zerwanym połączeniu, poznaje po niej, że plik jest na miejscu:

| Nagłówek odpowiedzi | Zawartość |
| --- | --- |
| `x-tentaflow-stored-key` | Nazwa pliku, który już tu jest, zakodowana jak w adresie URL. |
| `x-tentaflow-stored-version-id` | Jego wersja. |
| `x-tentaflow-stored-etag` | Jego ETag. |

Nagłówki dostaje tylko ktoś, kto może ten plik otworzyć. Kopiowanie pliku na jego
własne miejsce nigdy nie jest powtórką. Zmiana nazwy przez skopiowanie i usunięcie
starego jest nią, dopóki stary plik istnieje: w takim buckecie najpierw usuń stary
plik albo wyślij go bez `x-amz-meta-source-id`.

## Odpowiedzi

| Kod | HTTP | Co się stało |
| --- | --- | --- |
| `BadDigest` | 400 | Suma nie zgadza się z danymi. Treść mówi, którą podano i którą policzono. |
| `IncompleteBody` | 400 | Przyszło mniej bajtów, niż zapowiedziano. |
| `InvalidRequest` | 400 | Bucket wymaga sumy, a plik jej nie ma. |
| `InvalidDigest` | 400 | `x-amz-meta-source-sha256` nie jest sumą SHA-256. |
| `ObjectAlreadyStored` | 409 | Ten plik już tu jest. |

Zamknięcie wysyłki dużego pliku, którego sumę trzeba policzyć od nowa, trwa tyle,
ile przeczytanie go z dysku. Po 10 sekundach magazyn zaczyna odpowiedź `200`
i przysyła wynik na jej końcu, jak robi to S3. Odmowa jest wtedy w treści
(`<Error>`), więc program musi ją przeczytać. Biblioteki AWS robią to same.

## Kto się dowiaduje

- Nadawca: z odpowiedzi.
- Administrator magazynu i właściciel bucketu, jeśli mają otwartą konsolę:
  z powiadomienia na ekranie, najwyżej raz na 10 minut dla bucketu.
- Później: lista bucketów pokazuje przez 7 dni stan „odrzucone pliki”, a zakładka
  **Przesył** mówi, który to plik, kto go wysłał i kiedy.
- Dziennik audytu platformy ma wpis `s3.transfer.refused`.

Lista w zakładce **Przesył** jest przechowywana 5 lat i znika razem z bucketem.
„Pobierz raport” zapisuje ją jako plik CSV, z sumą od nadawcy, sumą policzoną na
serwerze i identyfikatorem ze źródła. Raport obejmuje to, co akurat pokazuje lista.

Żądanie, którego podpis nie zgadza się z treścią
(`XAmzContentSHA256Mismatch`), też jest odrzucane, ale nie trafia na listę: nie
wiadomo wtedy, kto je naprawdę wysłał.

## SHA-256 plików, które już są w magazynie

Plik wysłany w całości ma SHA-256 od razu. Plik wysłany w częściach dostaje ją
w tle, chwilę po zapisie. Plików zapisanych przed aktualizacją magazyn sam nie
czyta. Gdy takie są, w **Ustawieniach**, w „Zaawansowanych”, widać, ile danych
trzeba przeczytać, i przycisk „Policz”. Praca ustępuje zwykłemu ruchowi, można ją
przerwać i wznowić, a restart jej nie gubi.

Plików zaszyfrowanych kluczem klienta (SSE-C) to nie obejmuje: magazyn nie ma
klucza, więc nie może ich przeczytać. Magazyn nie przelicza też co jakiś czas sum
plików, które już sprawdził.
