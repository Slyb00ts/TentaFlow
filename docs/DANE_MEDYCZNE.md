# Dane medyczne w przepływach

Bloki z grupy „Dane medyczne” czytają, sprawdzają i tworzą dokumenty, którymi
wymieniają się systemy szpitala. Definicje norm są w programie, więc bloki
działają bez dostępu do internetu.

Ten sam przepływ działa po ręcznym uruchomieniu, po wywołaniu REST, z harmonogramu
i po wiadomości z TentaBus.

## Wiadomość HL7 v2

Obsługiwane wersje: 2.5.1, 2.6 i 2.7. Wiadomość innej wersji (np. 2.3 albo 2.5) też
da się odczytać i zmienić, ale sprawdzenie zgodności powie „nieznana wersja HL7”.

Blok „Wiadomość HL7” ma cztery działania.

- **Odczytaj pola.** Wybierz z listy, co odczytać, np. „Numer pacjenta (PID-3.1)”,
  albo wpisz miejsce: `PID-5.1`. Nazwa pola w przepływie wpisuje się sama i można ją
  zmienić. Część, która się powtarza (wyniki OBX, alergie AL1, rozpoznania DG1), daje
  listę: jeden element na każdy segment. Gdy w wiadomości nie ma wartości, pole ma
  `null`.
- **Zmień wiadomość.** Każde miejsce dostaje wartość z wyrażenia, np.
  `payload.nazwisko` albo stały tekst `'REJESTR'`. Blok bierze wiadomość, która do
  niego przyszła, albo tę, którą odczytał wcześniejszy blok „Wiadomość HL7”. Miejsca,
  których nie wymieniono, zostają co do znaku takie, jakie były, także segmenty Z.
- **Utwórz nową wiadomość.** Wybierz wersję i rodzaj, np. ORU^R01. Czas, numer
  i rodzaj blok wpisze sam.
- **Podziel plik na wiadomości.** Plik z kilkoma wiadomościami (także z nagłówkami
  FHS i BHS) staje się listą. Każdą wiadomość obsłuży blok „Mapowanie”.

### Jak zapisać miejsce

| Zapis | Co oznacza |
|---|---|
| `PID-5` | całe pole 5 segmentu PID |
| `PID-5.1` | pierwszy składnik pola |
| `PID-3.4.1` | pierwszy podskładnik czwartego składnika |
| `PID-3[2].1` | drugie powtórzenie pola |
| `OBX[3]-5` | trzeci segment OBX |
| `PID-3[*].1` | wszystkie powtórzenia, jako lista (tylko przy odczycie) |

Pole z kilkoma składnikami, odczytane w całości, jest dokumentem z kluczami `1`, `2`
i tak dalej. Tak samo można je wpisać: `{'1': payload.numer, '5': 'MR'}`.

### Zgodność z normą

„Sprawdź zgodność z normą HL7” sprawdza kolejność i powtórzenia segmentów, wymagane
pola, zapis dat, liczb i tekstów oraz kody z tabel HL7. Kodów z tabel, które każdy
szpital ustala sam, blok nie ocenia. Segmenty zaczynające się od Z mogą stać wszędzie.
Pole, którego dana wersja nie zna albo już nie używa, nie jest błędem: norma każe je
pominąć.

Dla nowej wiadomości sprawdzanie jest włączone, dla odebranej wyłączone, bo wiele
systemów wysyła wiadomości, które normę łamią.

### Gdy się nie uda

Wiadomość wychodzi portem „błąd” z dokumentem:

- `error`: krótki kod, np. `not_valid`,
- `message`: opis po angielsku,
- `problems`: lista miejsc i reguł, np. `{"place": "PID-7", "rule": "format"}`.

Wartości z wiadomości nie ma w żadnym z tych pól ani w dzienniku. Gdy z portu „błąd”
nic nie wychodzi, przepływ kończy się błędem z tym samym opisem.

### Polskie litery

W przepływie wiadomość jest tekstem Unicode. Na topiku i w połączeniu ma litery, które
wpisano w polu MSH-18: UTF-8, ISO 8859-1 do 8859-9 i 8859-15, ASCII, GB 18030,
KS X 1001, BIG-5 oraz `WINDOWS-1250`, którego normy nie znają, a wiele systemów używa.
UTF-16 blok odrzuca. „Odbiór z magistrali” zamienia litery na tekst, a „Publikacja do
magistrali” z powrotem, gdy topik ma rodzaj zawartości HL7. Gdy litery nie da się
zapisać w zestawie z MSH-18, blok zgłasza błąd i niczego nie wysyła.

## Zasób FHIR R4

Obsługiwana wersja: FHIR R4 (4.0.1), wszystkie rodzaje zasobów, zapis JSON i XML.
Blok „Zasób FHIR” ma cztery działania.

- **Sprawdź zasób.** Budowa, wymagane pola, typy wartości, kody z wymaganych słowników,
  odnośniki i reguły normy.
- **Zamień JSON na XML albo XML na JSON.** Treść zostaje co do znaku: wynik `1.50` jest
  dalej `1.50`, a nie `1.5`. Zasób z polem, którego norma nie zna, nie zostanie
  zamieniony, bo to pole by przepadło. Komentarzy z XML nie da się zapisać w JSON.
- **Odczytaj pola.** Wybierz z listy, np. „Nazwisko (name.family)”, albo wpisz miejsce.
  Można tu wpisać dowolne wyrażenie FHIRPath.
- **Utwórz zasób z danych.** Dziewięć rodzajów ma gotową listę miejsc, m.in. Patient,
  Observation i AllergyIntolerance. Przy innych rodzaj i miejsca się wpisuje. Wartość
  to pole przepływu, np. `payload.nazwisko`, albo stały tekst w apostrofach: `'final'`.

Zasób niezgodny z normą wychodzi portem „błąd”, tak samo jak wiadomość HL7: z listą
miejsc i reguł, bez wartości z zasobu. Obserwacje znaków życiowych (tętno, ciśnienie,
temperatura i inne) blok sprawdza według ich profilu, także gdy zasób go nie wymienia.
Sprawdzanie, które nie skończy się w 20 s, daje błąd `unfinished`, nigdy „dobrze”.

Kodów LOINC i SNOMED CT program nie ma, bo mają własne licencje. Szpital, który ma do nich
prawo, wczytuje je z pliku. Bez słownika program mówi, że kodu nie sprawdzono.

### Z HL7 v2 na FHIR i z powrotem

Dwa bloki jeden po drugim. Na FHIR: „Wiadomość HL7” odczytuje pola, a „Zasób FHIR”
tworzy z nich zasób. Z powrotem: „Zasób FHIR” odczytuje pola, a „Wiadomość HL7” tworzy
wiadomość. Które pole dokąd trafia, ustala się w tych blokach. Gotowego przepisu
z mapowaniem HL7 program jeszcze nie ma.

### Schematy dla innych systemów

System, który sprawdza dokumenty sam, pobiera schematy opublikowane przez HL7 z tego
serwera, zwykłym kluczem API. Internet nie jest potrzebny.

| Adres | Co daje |
|---|---|
| `GET /v1/fhir/r4/schemas` | lista 300 plików: nazwa, rodzaj, rozmiar i adres |
| `GET /v1/fhir/r4/schemas/patient.xsd` | jeden plik, np. XSD, Schematron (`patient.sch`) albo JSON Schema (`fhir.schema.json`) |
| `GET /v1/fhir/r4/schemas.zip` | wszystkie pliki naraz |

Pliki XSD odwołują się do siebie nazwami, więc do sprawdzenia dokumentu XML trzeba mieć
cały komplet w jednym folderze:

```sh
curl -H "Authorization: Bearer $KLUCZ" -o schematy.zip https://serwer/v1/fhir/r4/schemas.zip
unzip -d schematy schematy.zip
xmllint --noout --schema schematy/patient.xsd pacjent.xml
```

## Połączenie z systemem szpitala (MLLP)

Systemy szpitala wysyłają wiadomości HL7 v2 przez MLLP: jedno połączenie TCP, wiadomość,
odpowiedź i dopiero następna wiadomość. W TentaFlow robi to mostek w TentaBus:
„Mostki” → „Dodaj mostek” → „HL7 v2 (MLLP)”. Wiadomości trafiają na topik, a z topiku
bierze je przepływ. Topik musi mieć rodzaj zawartości HL7 v2.

Mostek jest po utworzeniu wstrzymany. Port otwiera się i wiadomości wychodzą dopiero po
„Włącz mostek”. Każdy mostek robi jedno z dwóch:

- **Szpital łączy się z nami.** Program czeka na porcie i zapisuje wiadomości w jednym
  topiku. Port jest otwarty tylko na nodzie, który prowadzi ten topik. Po awarii
  otwiera go node, który topik przejął, więc szpital musi znać adresy obu.
- **My łączymy się ze szpitalem.** Program wysyła wiadomości z topiku po kolei, każdą po
  potwierdzeniu poprzedniej.

### Kto może się łączyć

| Zabezpieczenie | Co jest potrzebne |
|---|---|
| „Szyfrowane, z certyfikatami obu stron” | nasz certyfikat z kluczem i certyfikat urzędu (CA) szpitala; lista adresów jest dodatkowa |
| „Szyfrowane” | nasz certyfikat z kluczem i lista adresów |
| „Bez szyfrowania” | lista adresów i osobna zgoda administratora; dane pacjentów idą wtedy jawnym tekstem |

„Kto może się łączyć” to adresy IP albo sieci, np. `10.1.0.0/16`. Kto jest spoza listy,
zostaje rozłączony przed pierwszą wiadomością.

Przy łączeniu się ze szpitalem program sprawdza jego certyfikat, a „z certyfikatami obu
stron” pokazuje także swój.

### Co odpowiadamy szpitalowi

| Odpowiedź | Kiedy | Co ma zrobić szpital |
|---|---|---|
| `AA` | wiadomość jest zapisana w topiku i skopiowana tak, jak każe topik | wysłać następną |
| `AE` | wiadomości nie da się odczytać, brakuje w niej MSH-10 albo topik jej nie przyjął | poprawić ją; ponowienie nic nie da |
| `AR` | program nie zdążył jej zapisać albo kończy pracę | wysłać ją jeszcze raz |
| `AR` bez numeru wiadomości | to nie jest wiadomość HL7 albo jest za duża | poprawić ją; ponowienie nic nie da |

Przy odmowie odpowiedź podaje w segmencie ERR miejsce, np. `PID-7`, kod z tabeli HL7 0357
i opis reguły po angielsku, bez wartości z wiadomości (do wersji 2.4 pierwszy opis jest
w MSA-3). Dziennik programu zapisuje to samo. Nadawca, który wypełnia MSH-15, dostaje
`CA`, `CE` i `CR` albo nic, zależnie od tego, o co poprosił.

„Odrzucaj wiadomości niezgodne ze standardem HL7” dokłada sprawdzenie z rozdziału
„Zgodność z normą”. Domyślnie jest wyłączone. „Zapis liter” mówi, jak czytać wiadomość,
która nie ma nic w MSH-18.

### Ta sama wiadomość drugi raz

Szpital, który nie dostał odpowiedzi, wysyła wiadomość jeszcze raz. Program ją poznaje,
odpowiada `AA` i nie zapisuje drugi raz. Pamięta to topik, więc działa to także po
restarcie i po przejęciu topiku przez inny node, tak długo, jak długo topik trzyma
pierwszą wiadomość.

Za tę samą uznaje się wiadomość o tej samej treści, także MSH-10 i nadawcy. Czas
wysłania (MSH-7) i zapis liter (MSH-18) mogą być inne. Wiadomość z tym samym numerem,
ale z inną treścią, jest nowa: część systemów po restarcie liczy numery od początku
i wynik badania nie może wtedy zginąć.

### Gdy szpital nie przyjmie naszej wiadomości

- `AA` albo `CA`: wysłane, idzie następna.
- `AE` albo `CE`: wiadomość trafia do „Nieprzetworzonych”, idzie następna.
- `AR` albo `CR`, które mówią, że typ, wersja lub zdarzenie nie są obsługiwane: tak samo.
- Inne `AR` i `CR`, brak odpowiedzi albo zerwane połączenie: ta sama wiadomość jest
  wysyłana ponownie, a następne czekają. Gdy zginęła sama odpowiedź, szpital dostanie wiadomość
  dwa razy i powinien poznać ją po MSH-10.

### Ograniczenia mostka

| Ustawienie | Domyślnie | Zakres |
|---|---|---|
| „Połączenia naraz” | 16 | 1-256 |
| „Czas na odpowiedź (ms)” | 30000 | 1000-300000 |
| „Czas na połączenie (ms)” (tylko wysyłanie) | 10000 | 1000-120000 |
| „Największa wiadomość (bajty)” | 8388608 | do 33554432 |

Wiadomość musi dojść w całości w ciągu 120 s od pierwszego bajtu, a szyfrowanie musi się
uzgodnić w ciągu 10 s. Kto milczy, nie jest rozłączany. Kolejność jest zachowana
w obrębie nadawcy (MSH-3 i MSH-4). Wiadomości odłożone na „Nieprzetworzone” zawierają
dane pacjentów, tak samo jak topik, i mają jego prawa dostępu.

## Źródła danych i licencje

Pochodzenie definicji i teksty licencji są w `tentaflow-health/data/NOTICE.md`.
