# Magazyn danych: zajętość i prognoza

Dokument dla administratora magazynu i osób, które prowadzą buckety. Mówi, skąd
bierze się wykres w zakładce **Zajętość**, jak powstaje data końca miejsca i kiedy
magazyn nie podaje jej wcale.

## Co widać i kto to widzi

**Magazyn danych**, **Zajętość**. Lista po prawej wybiera, o czym mowa:

| Wybór | Co jest liczone | Linia u góry | Kto widzi |
| --- | --- | --- | --- |
| Serwer | cały dysk, na którym leży magazyn, razem z innymi programami | rozmiar dysku | administrator magazynu |
| Cała organizacja | jej buckety na wszystkich serwerach | limit miejsca magazynu, jeżeli jest | administrator magazynu |
| Bucket | wszystko, co liczy się do jego limitu: pliki, poprzednie wersje i niedokończone wysyłki | limit bucketu, jeżeli jest | administrator magazynu i osoby, które prowadzą bucket |

Do wykresu bucketu prowadzi też „Zobacz, jak rośnie” w jego ustawieniach.

Magazyn zapisuje zajętość co godzinę. Z każdego dnia (UTC) zostaje ostatni zapis.
Historia zaczyna się od aktualizacji do wersji z tą zakładką: wcześniejszej nie da
się odtworzyć. Dni, w których serwer był wyłączony, nie mają zapisu, a w sumie
całej organizacji liczy się za nie poprzedni znany stan.

## Prognoza

Prognoza odpowiada na jedno pytanie: kiedy skończy się miejsce, jeżeli plików będzie
przybywać tak jak dotąd. Magazyn bierze ostatnie 90 dni i porównuje ze sobą wszystkie
dni odległe o co najmniej tydzień, żeby wolne weekendy nie zmieniały wyniku. Każda
para daje jedno tempo. Tempo środkowe daje datę „około”, a data najwcześniejsza
i najpóźniejsza pomijają po jednej dziesiątej najszybszych i najwolniejszych.

Zamiast daty jest zdanie, gdy data byłaby zgadywaniem:

| Zdanie | Kiedy |
| --- | --- |
| Za wcześnie na prognozę | Znane są mniej niż dwa tygodnie. Pod spodem jest dzień, od którego prognoza będzie. |
| Nie da się przewidzieć, ile miejsca będzie potrzeba | Zajętość spada albo rośnie skokami: szybkie tempo jest ponad cztery razy większe od wolnego. |
| Miejsca starczy na ponad dwa lata | Dalej prognoza nie sięga. |
| Miejsca już nie ma | Dysk albo limit jest pełny. |

Bez limitu nie ma też daty. Wtedy zdanie mówi, ile przybywa w tygodniu.

## Co zwolni najwięcej miejsca

Lista ma najwyżej dziesięć pozycji, od największej. Kliknięcie prowadzi tam, gdzie
można coś z tym zrobić. Nic nie jest usuwane z tej listy.

| Pozycja | Co to jest | Gdzie prowadzi |
| --- | --- | --- |
| Poprzednie wersje plików | wcześniejsze wersje i pliki już usunięte, które nadal zajmują miejsce | Ochrona |
| Pliki starsze niż rok | bieżące pliki zapisane ponad rok temu | Ustawienia, „Czas przechowywania” |
| Niedokończone wysyłki | części wysyłek zaczętych ponad dobę temu | Ustawienia, „Automatyczne sprzątanie” |

Pliki z zakazem usuwania nie są liczone, bo nie da się ich zwolnić.

## Gdzie leży historia

W małej bazie `.tfs3/occupancy.db` w folderze magazynu, więc wędruje razem z nim.
Gdy nie da się jej zapisać, magazyn działa dalej, a powód jest w dzienniku serwera.
