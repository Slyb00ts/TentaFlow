# Aplikacja z formularzem

Przepływ może być aplikacją dla ludzi: mają kafelek, wypełniają pola i widzą wynik.
Za formularzem może stać dowolny model albo usługa, np. własny model z rejestru
podłączony blokiem „Usługa zewnętrzna”.

## Jak ją zrobić

1. Otwórz przepływ, po prawej wybierz „Udostępnianie” i „Zmień udostępnianie”.
2. Włącz „Udostępnij jako aplikację z formularzem” i dodaj pola. Pole ma nazwę,
   rodzaj i może być wymagane.
3. W blokach używaj wartości pod nazwą podaną przy polu, np. `payload.wiek_pacjenta`.
   Zmiana nazwy zapisanego pola nie zmienia tego, pod czym widzą je bloki.
4. Opublikuj przepływ i na ekranie „Użytkownicy” nadaj ludziom prawo do niego.
   Gdy przepływ wywołuje usługę zewnętrzną, wskaż te same osoby przy tej usłudze
   („Ustawienia” → „Usługi zewnętrzne”): przepływ działa z prawami tego, kto go użył.

| Rodzaj pola | Co dostaje przepływ |
|---|---|
| Krótki tekst, Dłuższy tekst, Wybór z listy | tekst |
| Liczba | liczba |
| Tak albo nie | `true` albo `false` |
| Data | tekst `RRRR-MM-DD` |
| Plik | `{"name": …, "type": …, "data": …}`, treść w base64 |

Puste pole to `null`. Serwer sprawdza dane jeszcze raz, więc przepływ nie dostanie
wartości innego rodzaju ani spoza listy.

## Wynik

Wynik to to, co oddały ostatnie bloki przepływu:

- tekst i liczbę widać wprost,
- obiekt jako listę nazw i wartości; pole o takiej samej nazwie jak w formularzu ma
  jego podpis,
- listę obiektów jako tabelę,
- obraz jako obraz, a inny plik do pobrania.

Praca idzie w tle, więc stronę można zamknąć. Każdy widzi tylko swoje wyniki: 20
ostatnich, przez 7 dni. Może je usunąć wcześniej.

## Granice

- Formularz ma do 40 pól, a jego pliki razem do 25 MB.
- Kolejka zadań jest wspólna z usługą REST, zob. „Zlecenie w tle” w
  `PRZEPLYW_JAKO_USLUGA_REST.md`.
- Wynik jest na węźle, na którym wysłano formularz.
