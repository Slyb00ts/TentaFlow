# Magazyn danych: buckety dla jednostek i nazwy plików

Dokument dla administratora, który dzieli magazyn między jednostki, oraz dla autorów
programów, które wysyłają do niego pliki. Mówi, co zakłada ekran „Buckety dla
jednostek” i co się dzieje z plikiem o złej nazwie.

## Buckety dla jednostek

**Magazyn danych**, zakładka **Buckety**, przycisk „Buckety dla jednostek”. Widzi go
administrator platformy, bo razem z bucketami powstają grupy i ich prawa.

Lista jednostek jest podpowiedzią. Można ją zmienić, skrócić albo wydłużyć. Każda
jednostka dostaje dwa buckety, na przykład `3a-obrazy` i `3a-opisy`. Do tego
powstają dwa wspólne: `projekty` i `do-przekazania`.

| Co powstaje | Kto ma dostęp |
| --- | --- |
| Bucket na obrazy i bucket na opisy | Grupa wybrana przy jednostce: pobieranie, wysyłanie, podmiana i usuwanie plików. Nikt z innych jednostek. |
| Bucket na dane projektów | Tylko administrator, dopóki nie wybierze grupy. |
| Bucket na dane do przekazania dalej | Tylko administrator, dopóki nie wybierze grupy. Pliki znikają z niego po 30 dniach. |

- Grupę można wybrać z istniejących albo założyć nową. Nowa jest pusta: ludzi dodaje
  się do niej w **Użytkownikach**.
- Wybrane grupy dostają prawo otwierania Magazynu danych i wysyłania plików. Zakazu,
  który wcześniej ustawił administrator, ekran nie zdejmuje, tylko o nim mówi.
- Bucket, który już jest, zostaje bez zmian. Jeżeli ma do niego dostęp ktoś spoza
  jednostki, ekran mówi kto i prowadzi do zakładki **Dostęp**.
- Przerwane zakładanie kończy się ponownym naciśnięciem przycisku. Nic nie powstaje
  dwa razy.
- Buckety nie mają limitu miejsca. Ustawia się go potem w ustawieniach bucketu.

## Nazwy plików

W ustawieniach bucketu, w wierszu „Nazwy plików”, można ustalić, z czego składa się
nazwa: na przykład projekt, rodzaj badania i okolica ciała. Części oddziela ukośnik,
a na końcu stoi dowolna nazwa pliku:

```
onko-2026/MR/glowa/badanie-0012.dcm
```

Część może mieć listę dozwolonych wartości albo przyjmować dowolną. Wielkość liter ma
znaczenie. Nowe i dotychczasowe buckety mają te zasady wyłączone.

Od włączenia bucket przyjmuje tylko pliki nazwane według wzoru:

- dotyczy to każdego programu i konsoli, także nowej wersji pliku, który ma starą nazwę,
- pliki, które już są w buckecie, zostają. Można je pobierać, opisywać i usuwać,
- w konsoli wystarczy wybrać z list, do czego pliki należą, a nazwa ułoży się sama.

### Co dostaje program

Status `400`, kod `InvalidObjectName`. Komunikat mówi, która część nazwy jest zła
i jakie wartości są dozwolone, a nagłówek `x-tentaflow-name-example` podaje przykład
dobrej nazwy, zakodowany jak adres (`%20` zamiast spacji):

```
HTTP/1.1 400 Bad Request
x-tentaflow-name-example: onko-2026/TK/glowa/badanie-0012.dcm

<Error><Code>InvalidObjectName</Code><Message>...</Message></Error>
```

Wysyłka częściami jest odrzucana już przy rozpoczęciu, zanim program wyśle dane.
