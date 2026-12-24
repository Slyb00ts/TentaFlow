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

## Źródła danych i licencje

Pochodzenie definicji i teksty licencji są w `tentaflow-health/data/NOTICE.md`.
