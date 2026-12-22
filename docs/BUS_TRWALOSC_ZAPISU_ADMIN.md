# TentaBus: trwałość zapisu, alarmy replikacji i „Uzupełnij kopie” - poradnik administratora

Stan: 18.12.2026, siódma runda naprawy replikacji (gałąź `t3/tentaflow-replication-round-two`, decyzje właściciela R1 i R3 z `SUM/tentabus/NAPRAWA-REPLIKACJI-O3-O4-O6.md`).

Dokument opisuje osiem rzeczy, które administrator klastra TentaBus widzi w konsoli i w Zabbix:

1. ustawienie topiku „Gwarancja zapisu”, czyli kiedy zapis dostaje potwierdzenie;
2. stan replikacji noda, który ma włączony mesh, a jego replikacja nie działa;
3. node bez mesh i topiki z co najmniej dwiema kopiami;
4. alarm „mniej kopii, niż ustawiono” i przycisk „Uzupełnij kopie”;
5. czego nie wolno robić z nodem przywróconym ze starego obrazu dysku;
6. dlaczego TentaBus nie startuje, gdy jego katalog danych jest pusty albo należy do czegoś innego;
7. co dzieje się z kopiami noda, który zmienia środowisko;
8. co zrobić, gdy plik jednej partycji jest uszkodzony.

Słownictwo jak w aplikacji: „node”, „topik”, „kopia” (replika partycji), „node prowadzący” (lider partycji). O tym, który node prowadzi topik, mówi `docs/BUS_ROZKLAD_LIDEROW_ADMIN.md`.

## Gwarancja zapisu

### Co oznacza

Topik ma liczbę kopii (RF) ustawioną przy tworzeniu. Gwarancja zapisu mówi, na ilu z tych kopii musi być rekord, zanim nadawca dostanie potwierdzenie.

| W konsoli | W API (`ack_guarantee`) | Kiedy zapis jest potwierdzony |
| --- | --- | --- |
| „Większość kopii (zalecane)” | `majority` | Rekord jest na większości **wszystkich skonfigurowanych** kopii topiku: przy RF 1 na 1, przy RF 2 na 2, przy RF 3 na 2, przy RF 5 na 3. Liczy się RF topiku, nie bieżący zestaw kopii zgodnych (ISR), który zmniejsza się, gdy kopia odpadnie. |
| „Dostępność - potwierdzaj też na części kopii” | `available` | Dawne zachowanie: lider liczy tylko kopie z bieżącego ISR. Przy RF 2 lider, który stracił drugą kopię, potwierdza sam. |

`majority` jest domyślne dla każdego topiku, także dla topików istniejących przed aktualizacją (migracja bazy 238 dodaje kolumnę z wartością `majority`). Zapisy do DLQ (`__dlq.<topik>`) zawsze wymagają większości wszystkich kopii, niezależnie od ustawienia topiku źródłowego. Zmiana topiku DLQ, która przełącza go na `available` albo obniża `acks`, jest odrzucana (`bus.dlq_guarantee_fixed`, REST 409); podniesienie `acks` jest dozwolone. Wiersz DLQ osłabiony wcześniej (np. przez starszą wersję) jest czytany jako `majority`.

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

Co dokładnie ryzykuje `available`:

- RF 2: node odcięty od drugiego dalej potwierdza zapisy. Po powrocie połączenia, gdy partycję prowadzi już drugi node, te zapisy znikają.
- RF 3 i więcej: node odcięty od większości przestaje potwierdzać (lider potrzebuje kontaktu z większością kopii). Przy `acks=leader` zapis jest jednak potwierdzony, gdy jest tylko na nodzie prowadzącym; jeśli ten node padnie przed skopiowaniem, zapis znika.
- `acks=quorum`: zapis zawsze czeka na większość kopii partycji, także przy `available`. Większość liczy się tu od bieżącego zestawu kopii partycji, a nie od RF topiku, więc partycja rozmieszczona na mniejszej liczbie nodów niż RF potrzebuje mniej potwierdzeń.

### Jak zmienić

Konsola: topik, „Ustawienia”, karta „Zapis i kopie”, „Zmień”. Pole „Gwarancja zapisu” ma dwie wartości. Po wybraniu „Dostępność” okno pokazuje ostrzeżenie „Potwierdzona wiadomość może zginąć”, a podsumowanie zmian mówi, co się zmieni. Przy RF 1 podpowiedź mówi, że zapis czeka tylko na node prowadzący (obie wartości działają tak samo). Zmiana trafia do audytu `bus.topic.update`. Każda partycja stosuje nową wartość od chwili, gdy jej node prowadzący dostanie nowe ustawienia topiku (zapis przekazany do innego noda liczy się według ustawień tamtego noda). Przy zmianie z `available` na `majority` node prowadzący, do którego zmiana jeszcze nie dotarła, może przez chwilę potwierdzać po staremu. Jeśli to ważne, wstrzymaj zapisy do topiku do czasu, aż każdy node pokaże nową wartość w ustawieniach topiku.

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

## Node bez mesh

Node uruchomiony celowo bez mesh trzyma jedną kopię każdego topiku. Topik, który wymaga co najmniej dwóch kopii, potwierdzałby wtedy zapis na jednym dysku. Dlatego taki node:

- odmawia utworzenia topiku z RF 2 lub większym;
- odmawia podniesienia RF istniejącego topiku do 2 lub więcej (zapis tej samej wartości, którą topik już ma, przechodzi);
- odmawia zapisu do topiku, który potwierdza zapis dopiero na dwóch lub więcej kopiach: przy `majority` każdy topik z RF 2 lub większym, przy `available` topik z `acks=quorum` (RF 2 lub więcej) albo z RF 3 lub więcej.

Każda odmowa ma kod `bus.replication_needs_mesh` (REST 409 `bus_replication_needs_mesh`) i nic nie zapisuje. Nie jest to stan przejściowy: ponowienie da ten sam wynik, dopóki node nie dostanie mesh albo topik nie przejdzie na jedną kopię. Topiki DLQ powstają jak dotąd, ale zapis do DLQ topiku z RF 2 lub większym jest odrzucany, więc publikacja z odrzuconym rekordem kończy się błędem zamiast ciszy.

Widok „Partycje i kopie” na takim nodzie pokazuje RF ustawiony w topiku, więc topik z RF 2 i jedną kopią widać jako topik z niedoborem kopii.

Przy aktualizacji: node bez mesh, na którym istnieją topiki z RF 2 lub większym (utworzone przed tą zmianą), po aktualizacji przestanie przyjmować do nich zapisy. Przed aktualizacją zmień ich RF na 1 albo skonfiguruj mesh.

## Mniej kopii, niż ustawiono

### Skąd się bierze

Topik utworzony, gdy część nodów nie odpowiadała, dostaje kopie tylko na nodach dostępnych. Rozmieszczenie nie jest potem ponawiane samo. Przy gwarancji `majority` zapisy do takiego topiku mogą być odrzucane, bo większość liczy się od skonfigurowanego RF. Przykład: topik z RF 2 rozmieszczony na jednym nodzie nie przyjmie żadnego zapisu, dopóki nie dostanie drugiej kopii.

Partycja może też nie mieć przydziału wcale (np. gdy rozmieszczenie po starcie replikacji nie miało czego naśladować). Nie ma wtedy ani kopii, ani noda prowadzącego. Konsola pokazuje ją z zerem kopii i powodem „brak przydziału”, a alarm ją liczy. Taką partycję rozmieszcza zapis ustawień topiku na nodzie, który ma ją prowadzić; „Uzupełnij kopie” jej nie obsługuje.

### Alarm

- Konsola, „Przegląd”: alert „Topik <nazwa> ma mniej kopii, niż ustawiono” (liczba partycji, kopie z ustawionych) z akcją „Zobacz topik”. Topiki wewnętrzne (`__*`) nie mają tego alertu.
- Konsola, topik, sekcja „Partycje i kopie”: ostrzeżenie „Mniej kopii, niż ustawiono” i, dla administratora, przycisk „Uzupełnij kopie”.
- Zabbix: pozycja `tentaflow_bus_under_replicated_partitions[<instancja>]` (liczba partycji prowadzonych przez ten node, które mają mniej kopii niż RF topiku, plus partycje bez przydziału, które liczy osiągalny node o najniższym identyfikatorze; każdą partycję liczy jeden node, więc suma po nodach to liczba partycji z niedoborem) i wyzwalacz HIGH „TentaBus <instancja>: partitions with fewer copies than configured”.

### „Uzupełnij kopie”

Przycisk w sekcji „Partycje i kopie” topiku. Widzi go tylko administrator instancji TentaBus.

Przycisk tylko **dodaje** kopie. Nie zamienia ani nie usuwa żadnej istniejącej kopii: usunięta kopia mogłaby być jedną z większości, która trzyma potwierdzony zapis. Zamiana lub zmniejszenie zestawu kopii nie jest w tej wersji dostępne ani w konsoli, ani na serwerze (żądanie, które pomija istniejącą kopię, jest odrzucane z kodem `bus.replica_removal_unsupported`).

Kopie dodaje się **po jednej** (2 → 3, potem 3 → 4). Jedno kliknięcie prowadzi całą kolejność: konsola dodaje pierwszą brakującą kopię każdej partycji, czeka, aż nowa kopia dogoni lidera, i dodaje następną. Serwer sam pilnuje tej reguły i odrzuca żądanie, które dodaje więcej kopii naraz (`bus.replica_add_too_many`). Przykład: topik z 1 kopią i RF 3 uzupełnia się w dwóch krokach, 1 → 2 i 2 → 3.

Powód: gdy w trakcie zmiany sieć się rozdzieli, część nodów może nie dostać nowej listy kopii. Gdyby stary zestaw mógł wtedy dalej wybierać lidera, działałyby dwa zestawy naraz i po powrocie sieci potwierdzone zapisy jednego z nich by zniknęły. Dlatego nowy zestaw działa dopiero wtedy, gdy większość dotychczasowych kopii trwale (na dysku, także po restarcie) zgodziła się opuścić stary.

1. Okno „Uzupełnij kopie - <topik>” pokazuje plan dla każdej partycji z niedoborem: na których nodach powstaną nowe kopie. Nowa kopia trafia na node, który odpowiada, jest w tym samym środowisku co node prowadzący partycję i nie ma jeszcze jej kopii; najpierw najmniej obciążony (najmniej prowadzonych i trzymanych partycji). Gdy takich nodów brakuje, okno mówi, ilu kopii nie ma gdzie dodać. Gdy konsola nie zna jeszcze środowiska noda prowadzącego (np. node dopiero dołączył), plan dla tej partycji nic nie dodaje i prosi o odświeżenie widoku.
2. Ostrzeżenie w oknie: nowa kopia najpierw pobiera wszystkie zachowane wiadomości od noda prowadzącego (obciążenie sieci i dysku) i do potwierdzeń liczy się dopiero, gdy dogoni. Przy `acks=all` albo przy gwarancji „większość kopii” zapisy do topiku mogą do tego czasu czekać lub być odrzucane z prośbą o ponowienie.
3. Po potwierdzeniu konsola wykonuje kroki po kolei i przy każdej partycji pokazuje postęp: „Dodawanie kopii 1 z 2…”, „Dodawanie kopii 1 z 2, czekam, aż nowa dogoni…”, „Dodano kopie: 2 z 2”. W czasie czekania okno można zamknąć („Przerwij”): dodane kopie zostają, następnych konsola nie doda, a przycisk można nacisnąć później jeszcze raz. Przy dużym logu czekanie może trwać długo; okno trzeba wtedy zostawić otwarte.
4. Jeden krok na serwerze (node prowadzący partycję, bezpośrednio albo przez mesh):
   - Zapis w audycie `bus.replica.reassign` (użytkownik, topik, partycja, epoka planu, nowa lista kopii). Bez niego nie ma zmiany (`bus.replica_audit_failed`).
   - Sprawdzenie, czy przydział nie zmienił się od powstania planu (`bus.replica_plan_stale`: trzeba odświeżyć widok).
   - Wstrzymanie zapisów do partycji: nowe zapisy czekają. Krok trwa zwykle ułamek sekundy, najwyżej kilka sekund.
   - Policzenie kopii z całym logiem lidera. Musi ich być tyle, żeby każda większość nowego zestawu zawierała choć jedną z nich: 1 przy 2 kopiach po zmianie, 2 przy 3 lub 4, 3 przy 5 lub 6. Na kopie z ISR, którym jeszcze czegoś brakuje, serwer czeka najwyżej 2 s; gdy samych kopii w ISR jest za mało, odmawia od razu i zapisów nie wstrzymuje.
   - Pytanie do dotychczasowych kopii, czy mogą opuścić stary zestaw. Potrzebna jest ich większość razem z liderem: 1 z 1, 2 z 2, 2 z 3, 3 z 4, 3 z 5. Gdy kopii z całym logiem albo odpowiadających jest za mało: odmowa `bus.replica_add_copies_not_ready`. Partycja z dwiema kopiami potrzebuje więc obu: gdy jeden z tych nodów jest stracony na zawsze, trzeciej kopii nie da się dodać. Gdy któryś node z kopią ma wersję bez tej funkcji (v0.6.0-beta): odmowa `bus.replica_add_node_outdated` z nazwą noda. W obu przypadkach nic się nie zmienia, a zapisy wracają od razu.
   - Zgoda kopii. Każda zapisuje ją na dysku obok logu (plik `set-change` w katalogu partycji) i od tej chwili nie głosuje, nie prowadzi ani nie potwierdza zapisów w starym zestawie, także po restarcie. Lider zgadza się ostatni.
   - Publikacja nowego przydziału: dotychczasowe kopie zostają w tej samej kolejności, nowa dochodzi na końcu. Zapisy wracają, gdy lider działa już na nowym zestawie. Nowa kopia pobiera log i wchodzi do ISR dopiero po dogonieniu lidera.
5. Partycje, których nie udało się zmienić, zostają w oknie z powodem; resztę można ponowić tym samym przyciskiem.

#### Gdy zmiana przerwie się w połowie

`bus.replica_add_unconfirmed` oznacza, że serwer zaczął zbierać zgody i nie dostał ich dość, np. padł node albo sieć. Lider oddaje wtedy partycję, a kopie rozstrzygają między sobą (bez udziału administratora, co kilka sekund): albo dokańczają zmianę i publikują nowy przydział, albo ją porzucają i działają dalej w starym zestawie. Do tego czasu zapisy do partycji mogą czekać. Trzeba odświeżyć widok i sprawdzić liczbę kopii, zanim się ponowi.

Kopia, która się zgodziła, a nie może dopytać potrzebnej liczby pozostałych, nie działa w żadnym zestawie, dopóki któraś z nich nie wróci. W logu noda jest wtedy „a change of the replica set waits for more copies of the old set” z listą pytanych nodów. Przy dwóch kopiach dzieje się tak, gdy drugi node padł w trakcie zmiany: partycja czeka na jego powrót, a wiadomości zostają na dysku. Ręcznego obejścia w tej wersji nie ma. Pliku `set-change` nie wolno usuwać: kopia uruchomiona ponownie i tak nie przejmie partycji bez odpowiedzi drugiej, a po powrocie drugiego noda oba zestawy mogłyby działać naraz. Gdy pliku zabraknie, a w `partition.meta` jest ślad, że był, kopia nie głosuje i nie prowadzi partycji, dopóki nie dostanie przydziału z epoką co najmniej taką, jaką już zna. W logu noda jest wtedy ERROR „the record of a replica-set change this copy agreed to cannot be read (file 'set-change' in the partition directory); the copy neither votes nor leads below that epoch”. Tak samo działa plik uszkodzony.

Ograniczenie: nowa kopia pobiera log od offsetu 0. Gdy retencja usunęła już początek logu lidera, lider kończy jej strumień błędem „requested offset ... is below the earliest retained offset” i kopia nigdy nie dogoni. Alarm o niedoborze kopii wtedy znika (lista kopii ma już RF pozycji), ale nowa kopia zostaje poza ISR (w „Partycje i kopie” jako kopia z opóźnieniem), a przy gwarancji „większość kopii” zapisy dalej mogą być odrzucane. Konsola tego nie sprawdza przed zmianą; partycja, której najstarsza zachowana wiadomość nie ma offsetu 0 (widać to w podglądzie wiadomości topiku), wymaga decyzji poza tym przyciskiem.

## Node przywrócony ze starego obrazu dysku

> **Nie uruchamiaj takiego noda z jego dawną tożsamością, gdy trzyma kopie partycji TentaBus.** Dotyczy to przywrócenia całego dysku albo maszyny wirtualnej z migawki lub kopii zapasowej, samego katalogu danych noda, samej bazy noda i samych katalogów partycji. Może zginąć potwierdzona wiadomość, a żaden alarm tego nie pokaże.

### Dlaczego

Każda kopia zapisuje na dysku, na którego lidera już zagłosowała, czy zgodziła się opuścić stary zestaw kopii i jakie wiadomości potwierdziła. Na tym opiera się obietnica, że potwierdzona wiadomość nie zginie. Stary obraz cofa wszystkie te zapisy naraz: node nie pamięta swoich głosów ani wiadomości, które po wykonaniu obrazu potwierdził, więc może zagłosować drugi raz albo pomóc wybrać lidera, który tych wiadomości nie ma.

Node nie potrafi tego wykryć sam. Przywrócony dysk jest spójny i wygląda jak po zwykłym restarcie. Ślad w `partition.meta` chroni tylko przed zgubieniem samego pliku `set-change`, nie przed cofnięciem całego dysku.

Zwykły restart, zanik zasilania i wymiana sprzętu z zachowaniem aktualnego dysku nie są tym przypadkiem: node wraca wtedy normalnie.

### Czego dziś nie da się zrobić

**W tej wersji nie ma bezpiecznego sposobu, żeby taki node wrócił na swoje miejsce z dawną tożsamością.** Musiałby najpierw dostać od działającej większości aktualny przydział i log, a do tego czasu nie głosować. Takiego trybu nie ma. Nie pomagają:

- skasowanie katalogu danych TentaBus na przywróconym nodzie: TentaBus na nim nie wystartuje (patrz „Katalog danych TentaBus i jego tożsamość”), a node dalej jest w zestawie kopii;
- skopiowanie katalogów partycji z innego noda: głosy tamtego noda nie są głosami tego;
- usunięcie kopii z zestawu: serwer tego nie obsługuje (`bus.replica_removal_unsupported`).

### Co zrobić

1. Nie uruchamiaj przywróconego noda. Jeśli już działa, zatrzymaj go od razu. Obraz zachowaj do wglądu.
2. Sprawdź w „Partycje i kopie”, które partycje miały na nim kopię i czy mają lidera na pozostałych nodach.
3. Postaw zamiast niego **nowy node**: czysta instalacja z pustym katalogiem danych. Przy pierwszym starcie node tworzy własną, nową tożsamość. Nie przenoś do niego bazy ani katalogów ze starego obrazu. Sparuj go z klastrem jak każdy nowy node.
4. Partycje z **trzema lub więcej kopiami**, których większość działa: podnieś RF topiku o liczbę kopii, które chcesz dodać, i użyj „Uzupełnij kopie”. Nowa kopia pobiera cały log od lidera. Stary node zostaje w zestawie jako kopia, która już nie wróci, więc liczy się do większości:
   - RF 3 podniesione do 4: większość to 3 z 4, czyli wszystkie działające kopie. Zapisy działają, ale awaria następnego noda je wstrzyma.
   - RF 3 podniesione do 5 (dwa nowe nody): większość to 3 z 5, działają cztery kopie. Partycja znów przeżyje awarię jednego noda.

   Przy gwarancji `majority` większość liczy się od nowego RF od razu po jego zmianie, więc zapisy mogą czekać, aż pierwsza nowa kopia dogoni lidera.
5. Partycje z **dwiema kopiami**: trzeciej kopii nie da się dodać, bo na zmianę muszą zgodzić się obie dotychczasowe. Druga kopia ma wszystkie wiadomości potwierdzone z gwarancją `majority`, ale nowych z tą gwarancją nie przyjmie. Gdy druga kopia prowadzi partycję, odczyt działa: utwórz nowy topik na działających nodach i przenieś do niego wiadomości programem, który czyta stary. Gdy jej nie prowadzi, nie ma dziś obejścia: zachowaj katalog partycji i zgłoś to. Nie przełączaj starego topiku na `available` po to, żeby tylko ruszył: zapis jest wtedy na jednym dysku.
6. Partycje z **jedną kopią**, która była na tym nodzie: wiadomości są tylko w obrazie. Nikt inny o nich nie głosuje, więc nie ma z kim się rozjechać, ale wszystko, co przyszło po wykonaniu obrazu, przepadło.

Jeśli zatrzymany node nie był cofnięty, tylko leżał wyłączony z aktualnym dyskiem, uruchom go normalnie: dogoni lidera sam.

Dlatego kopie zapasowe nodów TentaBus nie zastępują kopii partycji. Przed utratą noda chroni RF 3, nie migawka dysku.

## Katalog danych TentaBus i jego tożsamość

### Co się zmieniło

Pierwsze włączenie instancji TentaBus na nodzie zapisuje w jej katalogu danych plik tożsamości `log/_identity.json`, a node zapamiętuje jego numer w swojej bazie `tentaflow.db`. Ta pamięć dotyczy tylko tego noda i nie jest replikowana. Przy każdym następnym starcie node porównuje jedno z drugim, zanim cokolwiek w katalogu otworzy albo utworzy. Tak samo działa wolumen TentaS3.

Powód: wolumen, który nie został zamontowany, wygląda jak pusty katalog. Node bez tego sprawdzenia uznałby swoje partycje za puste, a partycję, którą prowadzi, mógłby w tym stanie rozesłać na pozostałe kopie. Potwierdzone wiadomości by zginęły.

### Kiedy TentaBus nie startuje

Pliku nie ma, nie da się go odczytać albo jest to plik innego katalogu, innej instancji lub innego noda. Dotyczy to całego katalogu danych instancji i samego podkatalogu `log`, więc wolumen może być zamontowany na jednym albo na drugim.

Nie dotyczy to noda, na którym instancja jeszcze nigdy nie działała. Gdy jego pierwszy start się nie udał, na przykład katalogu danych nie dało się utworzyć, node to pamięta i po usunięciu przyczyny startuje zwyczajnie, także gdy w międzyczasie dostał kopie partycji.

Instancja na tym nodzie wtedy nie działa i niczego w katalogu nie tworzy. Reszta noda działa. Pozostałe kopie traktują ten node jak wyłączony: partycje z większością działających kopii pracują dalej.

### Gdzie to widać

- Konsola, „Dodatki”, instancja TentaBus: plakietka „Nody z błędem”. Po najechaniu widać node i powód: „TentaBus was not started on this node: its data directory <ścieżka> is empty or belongs to something else. The volume with its data is probably not mounted. Checked: ...”.
- Dziennik noda: ERROR z tą samą treścią.

### Co zrobić

1. Sprawdź, czy wolumen jest zamontowany pod podaną ścieżką. Najczęściej wystarczy go zamontować.
2. Uruchom node ponownie albo wyłącz i włącz instancję TentaBus. Instancja startuje ze swoimi danymi i dogania lidera.
3. Przenosząc dane na inny dysk, zatrzymaj node i skopiuj **cały** katalog razem z plikiem `log/_identity.json`.
4. Dysk stracony na zawsze oznacza **nowy node**: postępuj jak w „Co zrobić” w rozdziale „Node przywrócony ze starego obrazu dysku”. Nie ma sposobu, żeby uruchomić TentaBus na pustym katalogu z dawną tożsamością noda, i nie wolno tworzyć pliku tożsamości ręcznie.

Usunięcie instancji usuwa też pamięć o jej katalogu, więc instancja zainstalowana od nowa zaczyna od pustego.

### Przy aktualizacji

Node sprzed tej zmiany nie ma ani pliku, ani pamięci. Jeśli przy pierwszym starcie nowej wersji dane są na miejscu, dostaje jedno i drugie sam. Jeśli katalog jest pusty, a według rejestru node trzyma partycje tej instancji, TentaBus nie startuje i czeka na wolumen. **Przed aktualizacją sprawdź, że wolumen z danymi jest zamontowany.**

Jeden przypadek wymaga uwagi: node, na którym TentaBus nie uruchomił się ani razu już w wersji v0.6.0-beta (plakietka błędu od początku), a który ma w rejestrze kopie partycji. Po aktualizacji wygląda tak samo jak node, który działał i stracił wolumen, więc TentaBus na nim nie startuje. Usuń przyczynę i uruchom go jeszcze przed aktualizacją. Po aktualizacji pozostaje nowy node.

## Zmiana środowiska noda

Nody różnych środowisk nie wymieniają ze sobą danych TentaBus. Node, który zmienia środowisko, musi więc najpierw opuścić zestawy kopii, w których jest.

### Co robi node przed zmianą

Zanim zmieni środowisko, node przez najwyżej 20 s:

1. przekazuje partycje, które prowadzi, kopii zgodnej z nim (ISR);
2. prosi node prowadzący każdej partycji, żeby usunął jego kopię z zestawu;
3. czeka, aż większość pozostałych kopii ma nowy zestaw zapisany we własnej bazie, a nie tylko w pamięci (na to ma co najmniej 6 s, więc całość trwa najwyżej około 27 s).

Punkt 3 chroni przed sytuacją, w której odchodzący node zabiera ze sobą jedyny zapis nowego zestawu, a pozostałe po wspólnym restarcie wracają do starego. Kopia, która poznała nowy zestaw od innej kopii, a jej baza nie dostała go w 2 s, zapisuje go tam sama.

Usunięcie kopii idzie tą samą drogą co dodanie: zgadza się na nie większość dotychczasowych kopii razem z liderem, a nowy zestaw zaczyna działać dopiero potem. Dodatkowo większość kopii, które **zostają**, musi mieć cały log: 1 z 1, 2 z 2, 2 z 3. Dzięki temu żaden potwierdzony zapis nie zależy od kopii, która odeszła.

Nowe środowisko działa od razu po zmianie, bez restartu noda: replikacja TentaBus startuje w nim od nowa.

### Kiedy kopia zostaje w zestawie

Gdy zgody nie da się uzyskać (kopie nie odpowiadają, żadna inna nie jest zgodna, lider ma starszą wersję), kopia **zostaje w zestawie**, a środowisko mimo to się zmienia. Zapis nigdy nie jest narażany po to, żeby usunąć kopię. Partycja pracuje wtedy z jedną kopią mniej, niż pokazuje lista.

- Konsola, „Przegląd”: alert „Kopia na nodzie <node> jest w tyle” albo „Node <node> nie odpowiada”; w „Partycje i kopie” kopia jest poza ISR.
- Zabbix: `tentaflow_bus_isr_size_min[<instancja>]` spada poniżej liczby kopii. Gotowego wyzwalacza na tę pozycję szablon nie ma.
- Dziennik zdarzeń noda, który zmienił środowisko: `bus.replica.evicted_env_change` (jeden wpis na instancję: ile kopii usunięto, ile zostało i dlaczego). Na nodach prowadzących: `bus.replica.removed` przy każdej usuniętej kopii.

Żeby dokończyć usuwanie: przywróć nodowi poprzednie środowisko, poczekaj, aż jego kopie dogonią, usuń przyczynę z wpisu i zmień środowisko jeszcze raz.

### Kiedy zmiana środowiska jest odrzucana

Tylko gdy pozostałe kopie mogłyby bez tego noda nie dokończyć zmiany zestawu i zostać bez noda prowadzącego:

- node zgodził się już na zmianę zestawu kopii, a nowy przydział jeszcze nie przyszedł;
- nowy przydział zna już ten node, a większość pozostałych kopii nie ma go jeszcze zapisanego.

Komunikat: „the environment was not changed, because the copies of a bus partition are still being changed ...; try again in a minute”. Nic się wtedy nie zmienia; ponów po minucie.

Node pamięta to także po restarcie: jeśli nowy przydział mógł opublikować właśnie on, zmiana jest odrzucana, dopóki większość pozostałych kopii go nie potwierdzi. Przywróć więc łączność z ich nodami i ponów. Gdy te nody przepadły na dobre, partycja i tak nie ma większości; usuń jej topik, a zmiana środowiska przejdzie.

### Partycja bez lidera po odejściu noda

Zdarza się tylko po wersji rozwojowej, która usuwała już kopie, ale nie sprawdzała zapisu nowego zestawu (punkt 3 wyżej). Objaw: pozostałe nody uruchomiły się ponownie w tym samym czasie i od tej pory partycja nie ma lidera, a „Partycje i kopie” pokazuje w zestawie node, który odszedł.

1. Przywróć temu nodowi poprzednie środowisko, razem z jego katalogiem danych. Partycja dostaje lidera w ciągu kilkunastu sekund.
2. Zaktualizuj wszystkie nody i poczekaj, aż kopie będą w ISR.
3. Zmień środowisko noda jeszcze raz.

Gdy tego noda nie da się już przywrócić, nie ma bezpiecznej drogi ręcznej. Nie usuwaj plików partycji ani wpisów w bazie: pliki pamiętają zgodę na nowy zestaw. Zachowaj katalogi danych pozostałych nodów i zgłoś problem.

### Przed zmianą

- **Zaktualizuj wszystkie nody.** Lider w starszej wersji nie umie usunąć kopii, więc kopia zostanie w zestawie.
- **Partycja z dwiema kopiami** zostaje po zmianie z jedną. Przy gwarancji `majority` nie przyjmie wtedy zapisów, dopóki nie dostanie drugiej. Najpierw dodaj kopię na innym nodzie („Uzupełnij kopie” po podniesieniu RF), potem zmieniaj środowisko.
- **Partycja z jedną kopią**, która jest na tym nodzie, nie ma komu oddać danych. Jej log zostaje na dysku tego noda i po zmianie nikt w starym środowisku jej nie obsługuje.
- Po zmianie sprawdź alert „Topik ... ma mniej kopii, niż ustawiono” i uzupełnij kopie na pozostałych nodach.

## Uszkodzony plik partycji

Obok logu każdej partycji leżą dwa małe pliki: `partition.meta` (którego lidera kopia uznała i co potwierdziła) i `partition.epochs` (pod którym liderem powstały jej wiadomości). Gdy któregoś nie da się odczytać albo jest uszkodzony, partycja na tym nodzie **nie otwiera się**: kopia nie głosuje, nie prowadzi i nie potwierdza zapisów. Wcześniej taki plik był traktowany jak brak pliku, a kopia bez pamięci głosów mogła pomóc wybrać niewłaściwego lidera. Brak pliku jest dalej poprawny (nowa partycja, log sprzed aktualizacji).

Dziennik noda podaje ścieżkę i powód, np. „.../partition.meta is damaged or of an unknown version; without it this copy of the partition does not know which leaders it promised to follow and what it confirmed, so it stays closed”. Node próbuje otworzyć partycję ponownie sam; po przejściowym błędzie odczytu wraca bez restartu.

Gdy plik jest uszkodzony na stałe:

- **Topik z kilkoma kopiami:** nie usuwaj pliku. Kopia bez niego zachowałaby się jak node przywrócony ze starego obrazu. Potraktuj ją jak kopię na straconym dysku i postępuj jak w „Co zrobić” w rozdziale „Node przywrócony ze starego obrazu dysku”.
- **Topik z jedną kopią:** nikt inny o tej partycji nie głosuje. Zatrzymaj node, zachowaj kopię katalogu partycji, usuń uszkodzony plik i uruchom node.

## Partycja zatrzymana po błędzie dysku

Pojedynczy nieudany zapis nie szkodzi: partycja go wycofuje, producent dostaje błąd, a następne zapisy działają. Gdy nie uda się też wycofanie, gdy zawiedzie skracanie logu kopii albo okresowe utrwalanie danych, node nie wie już na pewno, co jest na dysku. Partycja na tym nodzie **zatrzymuje się** i nie przyjmuje niczego do ponownego otwarcia, nawet jeśli dysk działa już dobrze.

### Co się dzieje z partycją

- **Kopia, która nie prowadzi:** wypada z ISR i nie nadrabia. Nie głosuje i nie zostanie liderem. Pozostałe kopie działają dalej.
- **Node prowadzący, RF 3 lub więcej:** gdy większość zestawu jest zgodna (ISR) bez niego, oddaje prowadzenie w ciągu kilku sekund, a zapisy przejmuje inna kopia. Przy RF 3 znaczy to, że obie pozostałe kopie są w ISR.
- **Node prowadzący, RF 1 lub 2 albo za mało zgodnych kopii:** prowadzi dalej, żeby dało się czytać, a zapisy odrzuca z kodem `bus.partition_poisoned`.

### Gdzie to widać

- Dziennik noda: ERROR ze ścieżką partycji i słowami „partition is now poisoned” albo „the partition stops until it is reopened”. Gdy node oddał prowadzenie: ERROR „stepped down - a disk error stopped the log of this partition; its copy here takes part in nothing until the node restarts”.
- Konsola, „Przegląd”: alert „Kopia na nodzie <node> jest w tyle”; w „Partycje i kopie” kopia jest poza ISR.
- Producent: błąd `bus.partition_poisoned`, gdy partycja nie ma komu oddać prowadzenia.

### Co zrobić

1. Sprawdź dysk noda: dziennik systemu, SMART, wolne miejsce, stan wolumenu sieciowego.
2. Gdy dysk jest zdrowy, uruchom ponownie **całą maszynę**, nie tylko usługę. System może trzymać w pamięci dane, których nieudany zapis nie przeniósł na dysk. Po restarcie samej usługi node odczytałby je z pamięci i uznał za zapisane.
3. Po starcie kopia dogania lidera sama i wraca do ISR.
4. Gdy błędy się powtarzają, potraktuj dysk jak stracony: „Co zrobić” w rozdziale „Node przywrócony ze starego obrazu dysku”.

Node nie otwiera takiej partycji sam właśnie z powodu z punktu 2.

## Zmiany na drucie i w bazie (dla wdrożenia)

- Migracja bazy 238 (`bus_topic_ack_guarantee`): kolumna `bus_topics.ack_guarantee` (`majority` lub `available`, domyślnie `majority`).
- Protokół konsoli (CBOR, pola dopisane na końcu z wartością domyślną, starszy serwer ich nie wysyła): `ack_guarantee` w opcjach i konfiguracji topiku, `configured_replicas` w opisie partycji i `replication` (stan replikacji noda) w odpowiedzi listy kopii, `expected_leader_epoch` w żądaniu zmiany kopii (`ReassignRequest`). Serwer odrzuca `ReassignRequest` bez `expected_leader_epoch` albo bez numeru partycji, więc konsola sprzed tej zmiany nie uzupełni kopii na nowym nodzie.
- Nowe kody błędów: `bus.replica_plan_stale`, `bus.replica_removal_unsupported`, `bus.replica_add_too_many`, `bus.replica_add_copies_not_ready`, `bus.replica_add_node_outdated`, `bus.replica_add_unconfirmed`, `bus.replica_audit_failed`, `bus.replication_needs_mesh`, `bus.dlq_guarantee_fixed`.
- Replikacja między nodami: dwie nowe ramki (`SetChange`, `SetChangeReply`), bit funkcji `BUS_FEATURE_SET_CHANGE` i pola dopisane na końcu (`candidate_set` w pytaniu kandydata, `withheld` i `placed` w odpowiedzi, `epoch_slots` w `Hello`). Starszy node ich nie zna i nie dostaje nowych ramek; liczby kopii partycji, którą trzyma, nie da się zmienić, dopóki nie zostanie zaktualizowany.
- Usuwanie kopii przy zmianie środowiska: nowa ramka `RemoveCopy`, wysyłana tylko do nodów z bitem `BUS_FEATURE_SET_CHANGE`. Serwer przyjmuje ją tylko od noda, który prosi o usunięcie własnej kopii.
- Dwa pola dopisane na końcu: `follower_epochs` w `HelloAck` (pod którymi liderami powstał niepotwierdzony koniec logu kopii; bez niego lider ucina log do ostatniego wspólnego numeru lidera) i `ledger_epoch` w odpowiedzi `LeoReply` (przydział zapisany w bazie noda, a nie tylko w pamięci).
- Nowy plik `log/_identity.json` w katalogu danych instancji i wpis `bus.data_dir:<instancja>` w tabeli `settings` bazy noda. Bez migracji bazy.
- Nowy plik `set-change` w katalogu partycji i ślad po nim na końcu `partition.meta` (starszy node go pomija). Migracji bazy nie wymaga. Kopii partycji z kopii zapasowej nie wolno podkładać działającemu klastrowi: patrz „Node przywrócony ze starego obrazu dysku”.
