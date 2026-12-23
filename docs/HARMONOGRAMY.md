# Harmonogramy

Ekran „Scheduler” uruchamia przepływy i akcje dodatków o ustalonym czasie. Harmonogram
przepływu można też założyć z „Ustawień” w edytorze przepływu. Harmonogramy zakłada i zmienia
administrator. Audytor je widzi razem z historią uruchomień, ale niczego nie zmienia i nie
dostaje żadnych danych: ani tych, na których pracuje przepływ, ani wyniku akcji dodatku, ani
treści jej błędu, bo to też mogą być czyjeś dane. Widzi, kiedy uruchomienie było i jak się
skończyło, a przy błędzie przepływu nazwę bloku i powód zwykłym zdaniem, bez cytatów
z odpowiedzi usługi.

## Kiedy

| Powtarzanie | Zapis w bazie |
|---|---|
| codziennie | `cron`, np. `0 7 * * *` |
| w wybrane dni tygodnia | `cron`, np. `0 7 * * 1,3,5` (0 i 7 to niedziela) |
| w dniu miesiąca | `cron`, np. `0 6 31 * *` |
| co ile minut, godzin albo dni | `interval`, np. `15m` |
| raz | `once`, chwila w RFC 3339 |

- Godzina jest godziną na zegarze w strefie harmonogramu, więc nie przesuwa się po zmianie
  czasu na letni albo zimowy. Gdy zegar przeskakuje z 2:00 na 3:00, start o 2:30 jest
  o 3:30; godzina, która jest tego dnia dwa razy, liczy się raz.
- Dzień 29., 30. albo 31. w krótszym miesiącu oznacza jego ostatni dzień.
- Po wyłączeniu serwera jest jeden zaległy start, nie wszystkie pominięte.
- Gdy poprzednie uruchomienie jeszcze trwa, start jest pomijany i widać to na liście.
- Harmonogram „raz” wyłącza się po swoim starcie.
- Serwer sprawdza terminy co 30 sekund, więc start może być do pół minuty po terminie.

## Który serwer

Harmonogram widać na wszystkich połączonych serwerach, ale uruchamia go tylko ten, do
którego należy, czyli na którym powstał. Start jest zapisany przed uruchomieniem, więc nie
powtórzy się także po nagłym wyłączeniu; takie uruchomienie ma stan „przerwane”.
Na innym serwerze można go przejąć przyciskiem „Uruchamiaj na tym serwerze”. Przejęcie nie
dzieje się samo: serwer, z którym tylko nie ma połączenia, może nadal działać.

## Prawa

Uruchomienie ma prawa osoby, która zapisała harmonogram ostatnia. Są sprawdzane przy zapisie
i przy każdym starcie: po utracie prawa do przepływu uruchomienie kończy się odmową.
„Uruchom teraz” ma prawa osoby, która je naciska.

## Dane i wynik

Przepływ dostaje dane wpisane w harmonogramie tak jak usługa REST: jako `payload`, a blok z
modelem jako pytanie. Kroki i odpowiedź są w „Zdarzeniach”, na tych samych zasadach co dla
innych uruchomień; lista na ekranie „Scheduler” ma tylko czas, stan i powód błędu. Zostaje
200 ostatnich uruchomień harmonogramu.

## Kolejny rodzaj akcji

Harmonogram mówi tylko „kiedy”. To, co się wtedy dzieje, jest rodzajem akcji: jedną
implementacją `ScheduledAction` w `tentaflow-core/src/scheduler/action.rs`, dopisaną do listy
`actions` w tym samym pliku. Czas, serwer, historia i limit czasu są wspólne.
