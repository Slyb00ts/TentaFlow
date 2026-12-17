# TentaBus: trwałość zapisu, alarmy replikacji i „Uzupełnij kopie” - poradnik administratora

Stan: 17.12.2026, druga runda naprawy replikacji (gałąź `t3/tentaflow-replication-round-two`, decyzje właściciela R1 i R3 z `SUM/tentabus/NAPRAWA-REPLIKACJI-O3-O4-O6.md`).

Dokument opisuje trzy rzeczy, które administrator klastra TentaBus widzi w konsoli i w Zabbix:

1. ustawienie topiku „Gwarancja zapisu”, czyli kiedy zapis dostaje potwierdzenie;
2. stan replikacji noda, który ma włączony mesh, a jego replikacja nie działa;
3. alarm „mniej kopii, niż ustawiono” i przycisk „Uzupełnij kopie”.

Słownictwo jak w aplikacji: „node”, „topik”, „kopia” (replika partycji), „node prowadzący” (lider partycji). O tym, który node prowadzi topik, mówi `docs/BUS_ROZKLAD_LIDEROW_ADMIN.md`.

## Gwarancja zapisu

### Co oznacza

Topik ma liczbę kopii (RF) ustawioną przy tworzeniu. Gwarancja zapisu mówi, na ilu z tych kopii musi być rekord, zanim nadawca dostanie potwierdzenie.

| W konsoli | W API (`ack_guarantee`) | Kiedy zapis jest potwierdzony |
| --- | --- | --- |
| „Większość kopii (zalecane)” | `majority` | Rekord jest na większości **wszystkich skonfigurowanych** kopii topiku: przy RF 1 na 1, przy RF 2 na 2, przy RF 3 na 2, przy RF 5 na 3. Liczy się RF topiku, nie bieżący zestaw kopii zgodnych (ISR), który zmniejsza się, gdy kopia odpadnie. |
| „Dostępność - potwierdzaj też na części kopii” | `available` | Dawne zachowanie: lider liczy tylko kopie z bieżącego ISR. Przy RF 2 lider, który stracił drugą kopię, potwierdza sam. |

`majority` jest domyślne dla każdego topiku, także dla topików istniejących przed aktualizacją (migracja bazy 232 dodaje kolumnę z wartością `majority`). Zapisy do DLQ (`__dlq.<topik>`) zawsze wymagają większości wszystkich kopii, niezależnie od ustawienia topiku źródłowego.

Ustawienie `acks` (karta „Zapis i kopie”) dalej mówi, na które kopie z ISR lider czeka. Gwarancja dokłada do tego dolną granicę: przy `majority` także `acks=leader` czeka na większość skonfigurowanych kopii.

### Dlaczego `majority` jest domyślne

Przy `available` i RF 2 podział sieci między dwoma nodami daje dwóch liderów, którzy potwierdzają zapisy osobno. Po powrocie połączenia jedna z kopii zostaje ucięta do logu drugiej i zapisy potwierdzone po tej stronie znikają, choć nadawca dostał potwierdzenie. Przy `majority` taki zapis nie dostaje potwierdzenia: lider bez większości odmawia, a nadawca ponawia.

### Co widzi nadawca, gdy kopii jest za mało

- Zanim lider dopisze rekord: odmowa `bus.not_enough_replicas` (`isr=<kopie w ISR> required=<większość>`). REST odpowiada 503 z kodem `bus_not_enough_replicas` i nagłówkiem `Retry-After: 1`, protokół aplikacji błędem `NotAvailable`. Nic nie zostało zapisane, można ponowić. Przepływy (`bus_publish`) ponawiają tak jak przy zmianie lidera.
- Gdy kopia odpadnie w trakcie czekania na potwierdzenia: rekord jest już w logu lidera, ale nie jest potwierdzony. Po czasie oczekiwania na potwierdzenia zapis kończy się tym samym `bus.not_enough_replicas`. Ponowienie może wtedy dać duplikat (at-least-once, tak jak dotąd przy `bus.ack_timeout`). Rekord bez potwierdzenia może zostać później zatwierdzony albo ucięty; potwierdzony nie zginie.

### Dwa nody

Przy dwóch nodach i `majority` zapis wymaga obu nodów. Gdy jeden node nie działa, zapisy do topików z RF 2 stoją: nadawcy dostają „spróbuj ponownie”, a przepływy ponawiają, dopóki drugi node nie wróci i nie dogoni. Żaden potwierdzony zapis nie ginie. Żeby pisać przy jednym niedziałającym nodzie, trzeba trzech nodów i RF 3 (większość to 2 z 3).

### Kiedy wybrać `available`

Tylko dla danych, których utrata po podziale sieci jest do przyjęcia (np. pomiary, które i tak przyjdą ponownie). Nigdy dla danych pacjentów, w tym wiadomości HL7.

### Jak zmienić

Konsola: topik, „Ustawienia”, karta „Zapis i kopie”, „Zmień”. Pole „Gwarancja zapisu” ma dwie wartości. Po wybraniu „Dostępność” okno pokazuje ostrzeżenie „Potwierdzona wiadomość może zginąć”, a podsumowanie zmian mówi, co się zmieni. Przy RF 1 podpowiedź mówi, że zapis czeka tylko na node prowadzący (obie wartości działają tak samo). Zmiana trafia do audytu `bus.topic.update` i działa od następnego zapisu.

### Wersje mieszane

- Node sprzed tej zmiany nie zna ustawienia. Gdy prowadzi partycję, stosuje dawne zasady (jak `available`). Gwarancja obowiązuje w pełni dopiero, gdy wszystkie nody są po aktualizacji.
- Wiersz topiku od starszego noda nie zmienia ustawienia zapisanego na nowszym nodzie. Nowy topik od starszego noda dostaje `majority`. Wartości, której node nie zna (z nowszej wersji), nie zapisuje; zostaje poprzednia.
- Konsola pokazuje pole „Gwarancja zapisu” tylko, gdy serwer je zgłasza (node po aktualizacji).

## Replikacja noda, która nie działa

### Zachowanie

Node z włączonym mesh nie obsługuje swoich kopii partycji, dopóki jego replikacja nie działa: zapis, odczyt i zatwierdzanie offsetów dostają `bus.not_leader` bez wskazania lidera (do ponowienia), tak jak w trakcie zmiany lidera. Bez działającej replikacji node nie wie, czy prowadzi partycję, czy tylko trzyma kopię partycji prowadzonej przez inny node. Dotyczy to także topików z jedną kopią i instancji TentaBus włączonych później.

- **Mesh nie wystartował** (błąd, przekroczony czas startu, brak QUIC): node nie przechodzi do pracy w pojedynkę. Ponawia start mesh w tle co 2 s, podwajając przerwę do 60 s. Dziennik noda: ERROR „the configured mesh did not start; the bus partitions of this node stay unavailable until it does, retrying in the background”. W pojedynkę pracuje tylko node bez skonfigurowanego mesh.
- **Mesh działa, a replikacja instancji nie wystartowała** (np. błąd odczytu przydziałów partycji z bazy): instancja ponawia start w tle co 1 s, podwajając przerwę do 30 s, bez restartu noda. Wyłączenie instancji przerywa ponawianie. Instancja ma zawsze najwyżej jeden menedżer replikacji. Dziennik noda: ERROR „replication init failed; this node serves none of its bus partitions until replication starts, retrying in the background”.

Mesh uruchomiony dopiero przez ponowienie obsługuje replikację, przekazywanie zapisów i routing. Widoki konsoli, które przy starcie noda nie dostały mesh, zobaczą go dopiero po restarcie noda.

### Gdzie to widać

- Konsola, „Przegląd”: alert „Replikacja nie działa: połączenie z innymi nodami nie wystartowało” albo „Replikacja tej instancji nie wystartowała”, z liczbą nieudanych prób i czasem od pierwszej porażki.
- Konsola, „Partycje i kopie”: partycje tego noda nie mają lidera, a powód to „replikacja na tym nodzie jeszcze nie działa”.
- Zabbix: pozycja `tentaflow_bus_replication_unavailable[<instancja>]` (1, gdy replikacja instancji na tym nodzie nie działa, w tym przez pierwsze sekundy startu; 0, gdy działa albo mesh nie jest skonfigurowany) i wyzwalacz HIGH „TentaBus <instancja>: replication not running for more than {$TENTAFLOW.BUS.REPLICATION_DOWN_FOR}”. Makro `{$TENTAFLOW.BUS.REPLICATION_DOWN_FOR}` ma domyślnie `3m`; zwykły start noda uruchamia replikację w kilka sekund.

## Mniej kopii, niż ustawiono

### Skąd się bierze

Topik utworzony, gdy część nodów nie odpowiadała, dostaje kopie tylko na nodach dostępnych. Rozmieszczenie nie jest potem ponawiane samo. Przy gwarancji `majority` zapisy do takiego topiku mogą być odrzucane, bo większość liczy się od skonfigurowanego RF. Przykład: topik z RF 2 rozmieszczony na jednym nodzie nie przyjmie żadnego zapisu, dopóki nie dostanie drugiej kopii.

### Alarm

- Konsola, „Przegląd”: alert „Topik <nazwa> ma mniej kopii, niż ustawiono” (liczba partycji, kopie z ustawionych) z akcją „Zobacz topik”. Topiki wewnętrzne (`__*`) nie mają tego alertu.
- Konsola, topik, sekcja „Partycje i kopie”: ostrzeżenie „Mniej kopii, niż ustawiono” i, dla administratora, przycisk „Uzupełnij kopie”.
- Zabbix: pozycja `tentaflow_bus_under_replicated_partitions[<instancja>]` (liczba partycji prowadzonych przez ten node, które mają mniej kopii niż RF topiku; każdą partycję liczy jeden node, więc suma po nodach to liczba partycji z niedoborem) i wyzwalacz HIGH „TentaBus <instancja>: partitions with fewer copies than configured”.

### „Uzupełnij kopie”

Przycisk w sekcji „Partycje i kopie” topiku. Widzi go tylko administrator instancji TentaBus.

1. Okno „Uzupełnij kopie - <topik>” pokazuje plan dla każdej partycji z niedoborem: na których nodach powstaną nowe kopie. Nowa kopia trafia na node, który odpowiada, jest w tym samym środowisku co node prowadzący partycję i nie ma jeszcze jej kopii; najpierw najmniej obciążony (najmniej prowadzonych i trzymanych partycji). Gdy takich nodów brakuje, okno mówi, ilu kopii nie ma gdzie dodać.
2. Ostrzeżenie w oknie: nowa kopia najpierw pobiera wszystkie zachowane wiadomości od noda prowadzącego (obciążenie sieci i dysku) i do potwierdzeń liczy się dopiero, gdy dogoni. Przy `acks=all` albo przy gwarancji „większość kopii” zapisy do topiku mogą do tego czasu czekać lub być odrzucane z prośbą o ponowienie.
3. Po potwierdzeniu konsola wysyła dla każdej partycji zmianę zbioru kopii do noda, który tę partycję prowadzi (bezpośrednio albo przez mesh). Ten node zmienia przydział partycji (nowa wersja przydziału w ledgerze), a nowa kopia dołącza jako follower, pobiera log i wchodzi do ISR dopiero po dogonieniu lidera. Zmiana trafia do audytu `bus.replica.reassign` na nodzie prowadzącym (użytkownik, topik, partycja, nowa lista kopii).
4. Partycje, których nie udało się zmienić, zostają w oknie z powodem; resztę można ponowić tym samym przyciskiem.

Ograniczenie: nowa kopia pobiera log od offsetu 0. Gdy retencja usunęła już początek logu lidera, lider kończy jej strumień błędem „requested offset ... is below the earliest retained offset” i kopia nigdy nie dogoni. Alarm o niedoborze kopii wtedy znika (lista kopii ma już RF pozycji), ale nowa kopia zostaje poza ISR (w „Partycje i kopie” jako kopia z opóźnieniem), a przy gwarancji „większość kopii” zapisy dalej mogą być odrzucane. Konsola tego nie sprawdza przed zmianą; partycja, której najstarsza zachowana wiadomość nie ma offsetu 0 (widać to w podglądzie wiadomości topiku), wymaga decyzji poza tym przyciskiem.

## Zmiany na drucie i w bazie (dla wdrożenia)

- Migracja bazy 232 (`bus_topic_ack_guarantee`): kolumna `bus_topics.ack_guarantee` (`majority` lub `available`, domyślnie `majority`). Numery 226-231 należą do innych prac; do ich scalenia drabina migracji ma lukę. Nie wdrażać tej zmiany na żadnym nodzie przed scaleniem 226-231: baza wykonuje tylko migracje o numerze wyższym od najwyższego już wykonanego, więc 226-231 zostałyby na niej pominięte na zawsze.
- Protokół konsoli (CBOR, pola dopisane na końcu z wartością domyślną, starszy serwer ich nie wysyła): `ack_guarantee` w opcjach i konfiguracji topiku, `configured_replicas` w opisie partycji i `replication` (stan replikacji noda) w odpowiedzi listy kopii.
- Ramki replikacji między nodami bez zmian.
