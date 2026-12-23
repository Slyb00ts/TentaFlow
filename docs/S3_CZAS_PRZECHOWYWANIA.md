# Magazyn danych: czas przechowywania i archiwum

Dokument dla administratora magazynu, właścicieli bucketów i autorów programów,
które wysyłają pliki przez S3. Mówi, jak długo plik zostaje w buckecie, skąd to
wiadomo i co dzieje się z nim potem.

## Ustawienie bucketu

**Magazyn danych**, bucket, **Ustawienia**, „Czas przechowywania”:

- pliki zostają 30, 60 albo 90 dni albo bez terminu,
- wybrane rodzaje plików (na przykład DICOM albo VCF) mogą mieć inny czas. Rodzaj
  magazyn rozpoznaje po zawartości, nie po nazwie,
- potem plik jest usuwany albo trafia do archiwum.

Czas liczy się od zapisania pliku. Ustawienie obejmuje także pliki, które już są
w buckecie. Okno mówi, ile ich jest i kiedy pierwszy z nich przestanie tu być.
Usuwanie plików, które już tu są, trzeba w oknie potwierdzić.

**Nic nie dzieje się wcześniej niż dobę po zapisaniu ustawienia**, także gdy pliki są
dużo starsze. Każda następna zmiana ustawienia liczy tę dobę od nowa.

Tak samo jest, gdy serwer z bucketem był wyłączony dłużej niż dobę albo jego zegar
przeskoczył o więcej niż dobę do przodu lub o więcej niż godzinę do tyłu. Przez
następną dobę magazyn tylko liczy pliki, których czas minął, a wiersz „Archiwum”
albo „Usuwanie plików” w ustawieniach mówi, od kiedy ruszy dalej. W tym czasie warto
sprawdzić datę na serwerze: po dobie magazyn uznaje ją za prawdziwą.

Buckety sprzed aktualizacji i nowe nie mają ustawionego czasu: pliki zostają bez
terminu.

## Własny czas pliku

Plik może mieć czas inny niż jego bucket. Nadaje mu go program przy wysyłaniu albo
osoba na stronie pliku, w karcie „Przechowywanie”:

| Nagłówek | Wartości |
| --- | --- |
| `x-amz-meta-keep-days` | `30`, `60`, `90` albo `forever` (bez terminu) |

```bash
aws s3 cp seria-0419.dcm s3://tomografia/2026/seria-0419.dcm --metadata keep-days=60
```

Obowiązuje pierwszy, który jest podany: własny czas pliku, czas jego rodzaju, czas
bucketu. Plik bez własnego czasu nie jest więc plikiem bez reguły. Plik, którego
zawartości magazyn jeszcze nie sprawdził albo nie może przeczytać (SSE-C), może być
każdego rodzaju, więc zostaje tak długo, jak najdłuższy z ustawionych czasów. Zmiana
czasu jednego pliku też działa dopiero po dobie, a przywrócony plik zostaje co
najmniej dobę, nawet gdy jego czas dawno minął. Inna wartość tego
nagłówka jest odrzucana (`InvalidArgument`), żeby nadawca dowiedział się o pomyłce
od razu. W buckecie, w którym nie ustawiono czasu przechowywania, nagłówek jest
zwykłym opisem pliku i niczego nie zmienia.

## Usuwanie

Magazyn sprawdza pliki co godzinę, o pełnej godzinie, i usuwa je porcjami, najwyżej
po 100. Każda porcja to jedna operacja razem z wpisem w dzienniku audytu: awaria
w jej trakcie nie zostawia pliku bez wpisu ani wpisu bez pliku, a pliki następnych
porcji czekają na kolejne przejście.

Tuż przed usunięciem magazyn jeszcze raz sprawdza, czy ustawienie się nie zmieniło,
czy plik jest nadal bieżący, czy jego czas nadal minął i czy nie ma zakazu usuwania.
Gdy coś się nie zgadza, plik zostaje.

Usunięty plik znika na stałe, także z bucketu z poprzednimi wersjami. Jego
wcześniejsze wersje zostają w historii, ale żadna z nich nie staje się plikiem
bieżącym: na liście pliku nie ma, a w **Ochronie** i na stronie pliku widać go jako
usunięty.

## Archiwum

Archiwum to inny bucket tego samego magazynu, na tym albo innym serwerze. Musi mieć
włączone poprzednie wersje. Plik, którego czas minął, magazyn:

1. zapisuje w archiwum pod nazwą `<bucket>/<nazwa pliku>`, z tym samym opisem
   i etykietami,
2. czyta z archiwum i porównuje SHA-256 tego, co przeczytał, z SHA-256 oryginału,
3. czeka, aż serwer archiwum potwierdzi, że wszystkie kopie są u niego na dysku, a nie
   tylko w pamięci, także przy zapisie „relaxed”,
4. tuż przed usunięciem sprawdza, czy ta sama wersja kopii nadal tam jest, i dopiero
   wtedy usuwa oryginał.

Sama odpowiedź „zapisano” nie wystarcza. Kopia zrobiona wcześniej też jest czytana
i porównywana w tym samym przejściu, w którym znika oryginał. Gdy ktoś w tym czasie
zmieni opis pliku, plik zostaje do następnego przejścia, a kopia dostaje nowy opis.

Pliki trafiają do archiwum w imieniu osoby, która je ustawiła. Ta osoba musi móc
w nim zapisywać i czytać, a okno sprawdza to przed zapisaniem ustawienia. W archiwum
działa jego własny limit miejsca, nazwy plików i czas przechowywania.

### Gdy plik nie może trafić do archiwum

Oryginał zostaje na miejscu. Wiersz „Archiwum” w ustawieniach mówi, ile plików
przeniesiono, ile czeka i na co, a „Zobacz które” wymienia pliki, które zostają:

| Powód | Co dalej |
| --- | --- |
| Serwer z archiwum nie odpowiada, archiwum jest pełne albo osoba, która je ustawiła, straciła do niego prawo | Czekają wszystkie. Magazyn próbuje co godzinę. |
| Błąd na serwerze z bucketem | Czekają wszystkie, także pliki do usunięcia bez archiwum. Magazyn próbuje co godzinę, a co się stało, mówi dziennik serwera. |
| Plik ma zakaz usuwania | Zostaje do końca zakazu. |
| Plik zaszyfrował program swoim kluczem (SSE-C) | Zostaje. Magazyn nie może go przeczytać. |
| Plik na dysku zmienił się od zapisania | Zostaje i nie trafia do archiwum. Trzeba go wysłać jeszcze raz. |
| Kopia jest inna niż oryginał | Zostaje. Magazyn próbuje jeszcze raz co godzinę. |

## Co z tym mają wspólnego inne ustawienia

- **Zakaz usuwania** (Object Lock, blokada prawna) zawsze wygrywa z czasem
  przechowywania.
- **Automatyczne sprzątanie** (reguły lifecycle) nie usuwa gotowych plików
  w buckecie, w którym ustawiono czas przechowywania, także bez terminu. Nadal usuwa
  poprzednie wersje i niedokończone wysyłki. Okno mówi o tym, gdy taka reguła jest.
  Po przeskoku zegara albo po przerwie dłuższej niż doba też czeka dobę, zanim coś
  usunie, a po aktualizacji do tej wersji pierwsze sprzątanie rusza po dobie.
- **Poprzednie wersje** nie mają czasu przechowywania. Jak długo zostają, mówi
  zakładka **Ochrona**.

## Co zostaje zapisane

| Gdzie | Co |
| --- | --- |
| Dziennik audytu platformy, `s3.keeping.apply` | Każda porcja: bucket, ile plików i bajtów, usunięte (`deleted`) czy przeniesione (`archived`) i do którego archiwum. Bez nazw plików, bo czytają go też osoby, które nie mają prawa do bucketu. |
| Dziennik audytu platformy, `s3.keeping.waits` | Archiwum nie przyjmuje plików: powód i ile czeka. Raz na początku kłopotu, nie co godzinę. |
| Dziennik dostępu bucketu | Każdy plik z nazwą i wielkością, jako `LifecycleExpiration` (usunięty) albo `LifecycleTransition` (przeniesiony). |

Każda zmiana ustawienia też ma wpis w dzienniku audytu.
