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
w buckecie. Okno mówi, ile ich jest i kiedy pierwszy z nich przestanie tu być. Nic
nie dzieje się wcześniej niż dobę po zapisaniu ustawienia, także gdy pliki są dużo
starsze. Usuwanie plików, które już tu są, trzeba w oknie potwierdzić.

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
bucketu. Plik bez własnego czasu nie jest więc plikiem bez reguły. Inna wartość tego
nagłówka jest odrzucana (`InvalidArgument`), żeby nadawca dowiedział się o pomyłce
od razu. W buckecie, w którym nie ustawiono czasu przechowywania, nagłówek jest
zwykłym opisem pliku i niczego nie zmienia.

## Archiwum

Archiwum to inny bucket tego samego magazynu, na tym albo innym serwerze. Musi mieć
włączone poprzednie wersje. Co godzinę, o pełnej godzinie, magazyn:

1. zapisuje w archiwum kopię każdego pliku, którego czas minął, pod nazwą
   `<bucket>/<nazwa pliku>`, z tym samym opisem i etykietami,
2. czyta kopię z powrotem i porównuje jej SHA-256 z SHA-256 oryginału.

Dopiero zgodna suma oznacza, że kopia jest. Sama odpowiedź „zapisano” nie wystarcza.
Gdy ktoś potem zmieni opis pliku, kopia dostaje nowy opis przy następnym przejściu.

Pliki trafiają do archiwum w imieniu osoby, która je ustawiła. Ta osoba musi móc
w nim zapisywać i czytać, a okno sprawdza to przed zapisaniem ustawienia. W archiwum
działa jego własny limit miejsca, nazwy plików i czas przechowywania.

### Gdy plik nie może trafić do archiwum

Oryginał zostaje na miejscu. Wiersz „Archiwum” w ustawieniach mówi, ile plików ma
kopię, ile czeka i na co, a „Zobacz które” wymienia pliki, które zostają:

| Powód | Co dalej |
| --- | --- |
| Serwer z archiwum nie odpowiada, archiwum jest pełne albo osoba, która je ustawiła, straciła do niego prawo | Czekają wszystkie. Magazyn próbuje co godzinę. |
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
- **Poprzednie wersje** nie mają czasu przechowywania. Jak długo zostają, mówi
  zakładka **Ochrona**.

Dziennik audytu platformy ma wpis `s3.keeping.archive` po każdym przejściu, które coś
przeniosło albo na coś trafiło, i wpis o każdej zmianie ustawienia.
