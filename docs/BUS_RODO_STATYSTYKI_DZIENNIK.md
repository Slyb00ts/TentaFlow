# TentaBus: dane osobowe w statystykach i w dzienniku komunikatów

Nota dla administratora danych, inspektora ochrony danych i administratora
TentaFlow. Mówi, jakie dane osobowe mogą trafić do **statystyk ruchu** i do
**dziennika komunikatów** (TB-05), gdzie leżą, jak długo, kto je widzi i jak je
usunąć. Opis działania funkcji: `docs/BUS_STATYSTYKI_DZIENNIK.md`. Ogólne
zasady bezpieczeństwa mostków (hasła, TLS, sekrety w klastrze): rozdział
„Bezpieczeństwo i RODO” w `docs/BUS_MOSTKI.md`.

Nota nie jest opinią prawną. Podaje fakty o działaniu systemu, które
administrator danych porównuje z własnym rejestrem czynności przetwarzania.

## W skrócie

- **Statystyki ruchu nie zawierają treści wiadomości.** Zawierają liczby i
  nazwy (tematów, odbiorców, przepływów, kroków, mostków). Nazwa bywa daną
  osobową tylko wtedy, gdy ktoś nazwał temat albo przepływ imieniem lub
  numerem identyfikującym osobę.
- **Dziennik komunikatów domyślnie zapisuje same metadane.** Metadane mogą
  jednak identyfikować osobę pośrednio (nadawca, identyfikator korelacji,
  skrót klucza). **Treść** trafia do dziennika tylko po jawnym włączeniu na
  karcie tematu, po maskowaniu albo, wyjątkowo, w całości.
- **Pełna treść bez maskowania zawiera dane osobowe** (jeśli temat je niesie)
  i wymaga wpisania nazwy tematu oraz zostawia ślad w audycie.
- Dane leżą **poza TentaBus**: w bazie PostgreSQL klienta albo w plikach
  SQLite na nodach. Retencja jest domyślnie 30 dni (dziennik), 48 godzin
  (statystyki minutowe) i 90 dni (statystyki godzinowe).
- **Usunięcie mostka nie usuwa danych.** Tabelę w PostgreSQL i plik SQLite
  usuwa administrator.

## Co może zawierać każda funkcja

### Statystyki ruchu

| Dane | Przykład | Dane osobowe? |
| --- | --- | --- |
| Liczby: wywołania, rekordy, błędy, bajty, histogramy rozmiaru i czasu | 1203 wywołań, p95 12 ms | nie |
| Nazwa tematu | `hl7.adt` | tylko gdy nazwa niesie dane osoby |
| Nazwa odbiorcy (grupy odbiorców) i czytającego | `grupa-rejestracja` | tylko gdy nazwa niesie dane osoby |
| Nazwa przepływu i etykiety kroków | `przekaz-skierowan` | jak wyżej |
| Mostek i trasa | `mostek-pg / hl7.adt` | jak wyżej |
| Identyfikator noda, identyfikatory przepływu i kroku | `a1b2…` | nie (identyfikator techniczny) |

Statystyki **nie zapisują** identyfikatora użytkownika, adresu IP, treści,
kluczy wiadomości ani nagłówków. Rozbicie jest po temacie, odbiorcy, przepływie
i kroku, nie po osobie.

Wniosek: żeby statystyki nie zawierały danych osobowych, nie nazywaj tematów,
przepływów i kroków nazwiskami, numerami PESEL, numerami pacjentów itp.
(najlepiej: nazwy opisują system i proces, a nie osobę).

### Dziennik komunikatów: metadane

Jeden wiersz na wiadomość. Kolumny, które mogą dotyczyć osoby:

| Kolumna | Co zawiera | Dane osobowe? |
| --- | --- | --- |
| `topic` | nazwa tematu | jak wyżej |
| `published_at`, `logged_at` | czas przyjęcia wiadomości | w połączeniu z innymi danymi tak, ale sam czas nie identyfikuje |
| `topic_partition`, `msg_offset` | miejsce wiadomości | nie |
| `key_hash` | hasz blake3 z kluczem organizacji z klucza wiadomości | pośrednio: hasz stałej wartości jest stałym znacznikiem tej osoby (pozwala łączyć wiadomości), choć nie ujawnia wartości |
| `correlation_id`, `trace_id` | identyfikatory śladu | pośrednio, gdy system nadawcy wkłada w nie identyfikator osoby |
| `producer` | tożsamość nadawcy z nagłówka `tf.actor` (użytkownik, klucz API, przepływ); puste, gdy temat ma regułę anonimizacji przed zapisem | tak, gdy nadawcą jest użytkownik |
| `logged_by` | node, który zapisał | nie |
| `headers` | **tylko** nagłówki `tf.*` | nie (nagłówki użytkownika nie są zapisywane nigdy) |
| `size_bytes`, `content_type`, `schema_id` | rozmiar i typ | nie |

Klucza wiadomości w postaci jawnej w dzienniku **nie ma**: jest tylko skrót
(wyszukiwanie po kluczu wymaga podania dokładnej wartości). Skrót powstaje,
gdy administrator doda w „Ukrywaniu danych” tematu pierwszą zasadę „Zahaszuj”.

### Dziennik komunikatów: treść

Treść (kolumna `payload`, stan `payload_state`) zapisuje się tylko wtedy, gdy
administrator włączy ją na karcie tematu w sekcji „Dziennik w bazie”:

| Tryb | Co leży w bazie | Dane osobowe |
| --- | --- | --- |
| Metadane (domyślnie, `none`) | brak treści | nie z treści |
| Treść po maskowaniu (`masked`) | treść po zasadach ukrywania klucza mostka; pola zamaskowane są zastąpione, zahaszowane są jednokierunkowo, ukryte usunięte | pozostałe pola nadal mogą być osobowe |
| Pełna treść bez maskowania (`full`) | cała treść wiadomości | **tak**, jeśli temat niesie dane osobowe |
| `truncated` | początek treści (limit 256 KiB domyślnie, najwyżej 8 MiB) | zależnie od trybu w chwili zapisu |
| `omitted_binary`, `omitted_error` | brak treści | nie |

Maskowanie jest tak dobre, jak **zasady ukrywania** klucza mostka. System
sprawdza, że zasada ukrywa co najmniej jedno pole, ale **nie wie, które pola
są osobowe**. Obowiązek zadeklarowania wszystkich pól osobowych w zasadach
spoczywa na administratorze tematu. W tematach z JSON Schema działa to tylko
dla pól najwyższego poziomu zadeklarowanych w schemacie; w tematach bez
schematu (HL7, XML, tekst) zasady są deklaracją administratora, której
system nie weryfikuje względem faktycznej treści.

Zapis treści jest **domyślnie wyłączony**. Włączenie zapisu pełnej treści
wymaga wpisania nazwy tematu i zapisuje się w audycie
(`bus.bridge.full_content_confirmed`); zmiana trybu to
`bus.bridge.content_mode`; cofnięcie to `bus.bridge.full_content_withdrawn`.
Temat binarny nigdy nie zapisuje treści.

## Gdzie leżą dane i jak długo

| Dane | Miejsce | Retencja domyślna | Kto usuwa |
| --- | --- | --- | --- |
| Statystyki, bufor/lokalnie | plik `traffic-stats.db` w katalogu danych każdego noda | minuty 48 godz. (6 - 168), godziny 90 dni (7 - 400) | TentaFlow, sam |
| Statystyki, wspólna baza | `<schemat>.traffic_minute` i `<schemat>.traffic_hour` w PostgreSQL klienta | jak wyżej | TentaFlow w trybie `managed`; administrator bazy w `external` |
| Dziennik, PostgreSQL | tabela dziennika w PostgreSQL klienta, partycje dzienne | 30 dni (1 - 3650) | TentaFlow w trybie `managed` (co godzinę, całe partycje); administrator bazy w `external` |
| Dziennik, SQLite | `<katalog danych noda>/bus-log/<id mostka>.db`, osobny na każdym nodzie (katalog 0700, plik 0600) | 30 dni (1 - 3650), całe dni UTC | TentaFlow |
| Wpisy audytu przeglądania i zmian | dziennik audytu TentaFlow | zgodnie z retencją audytu TentaFlow | zgodnie z polityką audytu |

Dodatkowo:

- **Kopie zapasowe** bazy PostgreSQL, plików SQLite i katalogu danych noda
  zawierają to samo, co oryginał. Retencja kopii jest osobna i nie podlega
  ustawieniom TentaFlow.
- **Replikacja klastra TentaBus** nie przenosi dziennika między nodami;
  dziennik SQLite jest na każdym nodzie osobno (ta sama wiadomość może być w
  dwóch plikach po zmianie lidera partycji).
- Dane są przesyłane do PostgreSQL przez TLS (połączenie bez szyfrowania w
  środowisku Prod wymaga potwierdzenia administratora i zapisuje się w
  audycie). Sama baza i dysk **nie są szyfrowane przez TentaFlow**: szyfrowanie
  wolumenów to rola środowiska (rekomendacje niżej).
- Statystyki w trybie PostgreSQL zostają w plikach nodów jako bufor 48 godzin,
  mimo wspólnej bazy.

## Kto może to zobaczyć

**Statystyki** (zakładka „Statystyki”, uprawnienie `bus.read`):

- czytający widzi wiersze **tylko dla tematów, które może czytać**, i dla
  przepływów i mostków, które z nich korzystają;
- **nazwy przepływów i kroków** widzi tylko ten, kto może zobaczyć **bieżącą
  definicję** przepływu; pozostali widzą identyfikatory, także w eksporcie CSV;
- wiersze „Pozostałe” i tematów usuniętych widzi tylko administrator
  organizacji czytający wszystko;
- tematy techniczne (grupy `tf-*`) są ukryte;
- eksport CSV powstaje w przeglądarce czytającego z tego, co ma na ekranie, i
  nie jest zapisywany na serwerze. **Pobrany plik jest poza kontrolą
  TentaFlow**.

**Dziennik komunikatów** (zakładka „Dziennik”):

- wymaga osobnego uprawnienia **`bus.log`** („Dziennik: podgląd”, kolumna
  „LOG”), domyślnie odmownego; rola administratora organizacji go **nie
  nadaje**;
- czytający widzi wyłącznie wiersze tematów, które sam może czytać, a treść
  przechodzi przez **jego** zasady ukrywania (może zobaczyć mniej niż zapisano,
  nigdy więcej);
- każde przeglądanie zapisuje wpis audytu `bus.log.browse` (kto, kiedy, jakie
  filtry; **bez treści i bez klucza**), na każdym nodzie, który odpowiedział;
- **Ważne:** kto ma bezpośredni dostęp do bazy PostgreSQL albo do pliku SQLite
  (administrator bazy, ktoś z kontem `SELECT`), **omija wszystkie te zasady**.
  Dostęp do bazy dziennika należy traktować tak jak dostęp do samych danych
  osobowych.

## Jak usunąć dane

Najpierw ustal, czy usunąć trzeba **wszystko po upływie terminu** (retencja),
czy **dane konkretnej osoby** (żądanie z art. 17 RODO). Dla każdego miejsca
poniżej.

### Retencja

- **Dziennik, `managed`:** skróć retencję w ustawieniach tabeli mostka
  („Jak długo trzymać dziennik”). Starsze dni znikają zaraz po zapisaniu, a
  potem co godzinę; **tego nie da się cofnąć**. Usunięcie partycji zapisuje
  się w audycie jako `bus.log.maintenance`.
- **Dziennik, `external`:** retencję prowadzi administrator bazy (cron albo
  pg_partman): `DROP TABLE <schemat>.<tabela>_pYYYYMMDD`, albo odłączenie
  partycji. Pole retencji w mostku jest wtedy tylko informacją.
- **Dziennik, SQLite:** skróć retencję w mostku; stare dni UTC są usuwane.
  Pole „Próg rozmiaru pliku na nodzie” **nie usuwa danych**, tylko zgłasza
  alarm.
- **Statystyki:** „Statystyki” → „Ustawienia” (minutowe i godzinowe).

### Dane konkretnej osoby

Dziennik jest tabelą SQL, więc wiersze usuwa się zapytaniem po stronie bazy.
**TentaFlow nie ma przycisku „usuń wiersze osoby”.** Przykłady (PostgreSQL;
nazwę schematu i tabeli podstaw własną; `psql` jako rola z prawem `DELETE`):

```sql
-- wiadomości o jednym identyfikatorze korelacji
DELETE FROM tentabus.message_log WHERE correlation_id = 'abc-123';

-- wiadomości jednego nadawcy z danego tematu i okresu
DELETE FROM tentabus.message_log
 WHERE topic = 'hl7.adt' AND producer = '<wartość z kolumny producer>'
   AND published_at >= '2026-12-01' AND published_at < '2027-01-01';
```

Konto, którym mostek loguje się do bazy, ma tylko `INSERT` i `SELECT`; usuwanie
robi rola administratora bazy. W pliku SQLite to samo robi administrator noda
(zatrzymanie mostka, kopia, `DELETE`, `VACUUM`). Po usunięciu osoby z wielu
wierszy wykonaj `VACUUM` (SQLite) albo poczekaj na autovacuum (PostgreSQL),
żeby usunięte bajty nie zostały w pliku. **Usuń też dane z kopii zapasowych w
ich własnym cyklu.**

Dane osoby w **treści** wiadomości da się znaleźć zapytaniem po `payload`
(`convert_from(payload, 'UTF8') ILIKE '%...%'`), ale tylko dla wierszy z
`payload_state` równym `masked` albo `full`. Wiersze z `payload_state = none`
nie mają treści, więc nie zawierają danych z treści.

### Usunięcie topiku

Usunięcie topiku usuwa go na **każdym nodzie, bez restartu**: zatrzymuje jego
partycje i czytających, kasuje katalog z wiadomościami, grupy odbiorców, miejsca
czytania, klucze rozpoznawania powtórzeń oraz wiersze statystyk tego topiku.
Node, który był wyłączony, robi to sam po powrocie.

- Topik utworzony ponownie pod tą samą nazwą zaczyna pusty. Node, który wraca po
  przerwie, usuwa dane starego topiku i zostawia dane nowego. Ponowione żądanie
  usunięcia (np. po zerwanym połączeniu z konsolą) nie usuwa nowego topiku.
- **Zostają:** wiersze topiku w dzienniku komunikatów (znikają z retencją albo z
  organizacją), wpisy audytu oraz sama nazwa topiku w znaczniku usunięcia, dzięki
  któremu wracający node wie, co usunąć.
- **Statystyki nie są dzielone między kolejne topiki o tej samej nazwie.** Minuta,
  w której topik usunięto i utworzono ponownie, zostaje cała, razem z tym, co
  policzył w niej jeszcze stary topik. Wiersz tej godziny node liczy od nowa z
  minut, które zostały w jego pliku.
- We wspólnej historii w PostgreSQL node usuwa swoje wiersze starego topiku, a z
  wierszy innych nodów tylko te, których minuta lub godzina skończyła się przed
  usunięciem: inny node mógł już utworzyć topik ponownie. Wiersz godziny, w której
  topik powstał ponownie, może tam zostać z liczbami obu topików.
  Chwile z różnych nodów porównuje się wprost, więc zegary serwerów muszą być
  zgodne (NTP). Gdy różnią się o kilka minut, o tyle może się przesunąć granica.
- Ze wspólnej historii statystyk w PostgreSQL wiersze znikają tylko w trybie
  `managed`. W trybie `external` konto mostka nie ma prawa `DELETE`, więc znikają
  z retencją, którą prowadzi administrator bazy.

### Usunięcie organizacji

Robi to administrator platformy na stronie „Organizacje” (grupa „Zarządzanie”).
Przed usunięciem strona pokazuje, co ma każdy node, a potwierdzeniem jest
przepisanie nazwy. **Tego nie da się cofnąć.**

1. Organizacja dostaje stan „usunięta”. Od tej chwili na każdym nodzie, do
   którego stan dotarł, nie da się do niej publikować, czytać z niej ani utworzyć
   topiku, także automatycznie.
2. Każdy node usuwa swoje dane: topiki, grupy odbiorców, mostki i katalogi
   wiadomości wszystkich instancji TentaBus (także wyłączonych), wiersze i pliki
   dziennika SQLite, statystyki, klucz skrótów pól tej organizacji, a na końcu
   wiersze w PostgreSQL w trybie `managed`. Node, który był wyłączony, robi to po
   powrocie.
3. W trybie `external` strona pokazuje skrypt SQL dla administratora bazy i czeka
   na potwierdzenie, że został wykonany. Skrypt usuwa tylko wiersze tej
   organizacji i można go uruchomić kilka razy. TentaFlow nie sprawdza tej bazy:
   opiera się na potwierdzeniu, które trafia do audytu.
   - Skrypt i potwierdzenie są dostępne dopiero wtedy, gdy **każdy** node klastra
     zgłosił, że przestał zapisywać dane tej organizacji. Wiersz dopisany po
     wykonaniu skryptu zostałby w bazie na zawsze. Do tego czasu strona podaje
     nazwę serwera, na który czeka. Serwer usunięty z klastra już się nie liczy:
     jeśli nadal działa i ma dostęp do bazy, najpierw go wyłącz. Jeśli taki
     serwer po potwierdzeniu wróci do klastra, uruchom skrypt jeszcze raz.
   - Gdy organizacja miała dziennik w PostgreSQL, node zgłasza koniec zapisów
     dopiero po około pół minuty: tyle baza może jeszcze kończyć ostatni zapis.
   - Każda baza to osobny wiersz i osobne potwierdzenie, także gdy dwa nody w
     czasie podziału sieci zapisywały statystyki do dwóch różnych baz.

Liczba „co najmniej” na stronie i w audycie znaczy, że usunięto tyle lub więcej:
część danych nie dała się odczytać albo serwer zatrzymał się między usunięciem
danych a zapisaniem ich liczby.

Nieudany krok jest ponawiany sam, w odstępach od 5 sekund do godziny; stan i
powód widać na stronie, a Zabbix dostaje alarm (patrz „Monitorowanie” w
`docs/BUS_MOSTKI.md`).

**Usunięcie jest odrzucane, dopóki:**

- organizacja jest organizacją domyślną (tej nie można usunąć wcale);
- ma instancję aplikacji S3, jej pliki, klucze dostępu albo zachowane klucze
  szyfrowania po odinstalowanej instancji. Danych ani kluczy S3 TentaFlow nigdy
  nie usuwa razem z organizacją: najpierw trzeba świadomie usunąć instancję;
- jej mostek przechowuje wspólną historię statystyk całej platformy;
- którykolwiek node ma wersję bez tej funkcji, bo nie usunąłby swoich danych.

**Co zostaje po usunięciu organizacji:**

- wpisy audytu: kto i kiedy zlecił usunięcie oraz co usunął każdy node (liczby,
  bez treści);
- konta użytkowników (tracą tylko dostęp do tej organizacji) i nazwa organizacji
  na liście „Usunięte”;
- puste tabele i schemat w PostgreSQL - usuwane są wiersze, nie tabele;
- wiersze w bazie mostka, który usunięto **przed** organizacją: po usunięciu
  mostka TentaFlow nie zna już tej bazy. Usuń je tak jak w „Całkowite usunięcie”;
- kopie zapasowe i systemy, do których wiadomości już dotarły.

Polecenie `tentaflow-cli org delete <id> --confirm-name "<nazwa>"` robi to samo na
pojedynczym nodzie. Na nodzie sparowanym z innymi jest odrzucane, bo tylko strona
„Organizacje” pyta pozostałe nody, czy umieją usunąć swoje dane.

### Całkowite usunięcie

- **Usunięcie mostka dziennika nie usuwa tabeli w PostgreSQL ani pliku
  SQLite.** Robi to dopiero usunięcie całej organizacji (wyżej), i tylko dla
  mostków, które jeszcze wtedy istnieją. Po usunięciu samego mostka:
  - PostgreSQL: `DROP TABLE <schemat>.<tabela> CASCADE` (usuwa też widok
    `<tabela>_json` i partycje); jeśli schemat należał tylko do dziennika,
    `DROP SCHEMA`;
  - SQLite: usuń `<katalog danych noda>/bus-log/<id mostka>.db` na każdym
    nodzie (i jego pliki `-wal` i `-shm`).
- **Statystyki:** `DROP TABLE` na `traffic_minute` i `traffic_hour` w schemacie
  albo `DROP SCHEMA`; pliki `traffic-stats.db` na nodach po zatrzymaniu
  TentaFlow. Procedura usunięcia schematu statystyk po zatrzymaniu nodów jest
  też opisana w „Odmowa TFS02” w `docs/BUS_MOSTKI.md`.
- **Audyt:** wpisy `bus.log.browse` i inne wpisy audytu nie zawierają treści
  wiadomości i nie wymagają usunięcia z tego tytułu; ich retencja jest
  osobna.

## Zalecenia

1. **Zostaw tryb metadanych**, o ile treść nie jest naprawdę potrzebna. To
   wystarcza do ustalenia „kto, kiedy, do jakiego tematu, ile bajtów”.
2. **Treść zapisuj po maskowaniu.** Dla klucza mostka zadeklaruj zasady
   „Zamaskuj” i „Zahaszuj” **dla każdego pola osobowego** (nazwisko, PESEL,
   adres, numer telefonu, numer dokumentu), nie tylko dla jednego. Po zmianie
   schematu tematu sprawdź zasady ponownie.
3. **Pełną treść bez maskowania włączaj wyłącznie dla tematów bez danych
   osobowych** (np. telemetria), na podstawie rejestru czynności. Nazwa
   tematu w potwierdzeniu jest tylko zabezpieczeniem przed pomyłką, nie
   podstawą prawną.
4. **Krótka retencja.** Ustaw retencję dziennika na najkrótszy okres, jakiego
   potrzebujesz do diagnostyki (zamiast domyślnych 30 dni, jeśli 7 wystarczy).
   Zapisz wybór w rejestrze czynności. Statystyki minutowe zostaw przy 48
   godzinach.
5. **Szyfrowane wolumeny.** Szyfruj dysk lub wolumin z bazą PostgreSQL,
   plikami `bus-log/` i `traffic-stats.db` oraz kopiami zapasowymi (LUKS,
   szyfrowanie dysków chmury, szyfrowanie na poziomie klastra). TentaFlow
   szyfruje hasła mostków, nie dane dziennika.
6. **Tylko TLS do bazy.** Nie potwierdzaj połączenia bez szyfrowania w
   środowisku Prod; adres bazy nie powinien być lokalnym ani metadanowym
   (Prod to odrzuca).
7. **Minimalne uprawnienia.** `bus.log` nadawaj nielicznym rolom, nie całej
   organizacji. Konto bazy mostka w trybie `external` ma tylko `INSERT` i
   `SELECT`. Rolę z prawem `DELETE` i bezpośredni dostęp do bazy dziennika
   trzymaj u kilku osób; to oni omijają zasady widoczności.
8. **Nazwy bez osób.** Nie nadawaj tematom, przepływom, krokom ani mostkom
   nazw zawierających dane osobowe (statystyki i dziennik je kopiują).
9. **Eksport CSV** statystyk traktuj jak dokument roboczy: nie zawiera treści,
   ale nazwy, a po pobraniu TentaFlow nad nim nie panuje.
10. **Przegląd.** Raz na kwartał sprawdź, które tematy mają włączony dziennik
    z treścią (karta tematu, sekcja „Dziennik w bazie”; kolumna „Co
    zapisujemy” w mostku dziennika), i porównaj z rejestrem czynności. Wpisy
    audytu `bus.bridge.full_content_confirmed` pokazują, kto i kiedy włączył
    pełną treść.
