# Czy można bezpiecznie ukryć PII przed wysłaniem do AI?

**Badanie lokalne z 21 grudnia 2026 r.** [Interaktywny raport z przykładami](../../output/html/tentaflow-pii.html) · [Całe wiadomości](../../output/html/skutecznosc-pii.html) · [Wartości i czas](../../output/html/porownanie-pii.html) · [Projekt ochrony i kryteria odbioru](ochrona-ai-bus-trening.md) · [Indeks danych](badanie-pii/README.md) · [Pakiet do powtórzenia badania](../../output/research/tentaflow-pii-benchmark.zip)

## Decyzja dla produktu

**Nie ma podstaw do dopuszczenia automatycznej wysyłki dowolnego polskiego dokumentu do zewnętrznego LLM.** Docelowo przynajmniej 99,5% całych wiadomości z PII ma być chronionych bez pominięcia, przy zerowej liczbie zmian poza PII. Żaden z przetestowanych gotowych detektorów nie wykazał obu właściwości w przekroju prób. W przeprowadzonym badaniu całość materiału była syntetyczna. W kodzie produktu nie włączono nowego przetwarzania.

**Od czego zacząć.** Dla znanych rekordów TentaBus pierwszeństwo ma dokładny schemat i deterministyczna podmiana wartości. Dla polskich pism z zagranicznymi nazwiskami wybrałbym do pilota lokalny [BardsAI v2](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v2) z kontrolą podziału wierszy, [PII Guard NER](https://huggingface.co/watt-mind/pii-guard-ner-xlmr-base) i dodatkowym sprawdzeniem osób zapisanych wersalikami. Dla mieszanych danych potrzebne są też reguły identyfikatorów i klasyfikacja innych rodzajów PII. Więcej detektorów oznacza ryzyko nadmiarowych zmian. Wprowadzać tylko zmierzone reguły łączenia. Nie używać braku trafienia jako zezwolenia.

**Najważniejsza obserwacja.** Ten sam zestaw GLiNER2 PL, BardsAI v2, HerBERT i reguły pozostawił PII w 6 z 1000 krótkich wiadomości i 2 z 500 dłuższych pism. W tych drugich osiągnął 99,6% pokrycia całych wiadomości, lecz w 339 pismach chciał zastąpić też fragment spoza PII. Tylko 159 z 500 przeszło oba sprawdzenia. Kryterium wierności obejmuje zwykłą kropkę, kod części i tabulator.

**Granica zaufania.** Model wykrywający dane działa lokalnie i musi móc przeczytać treść. Model zadaniowy otrzymuje dopiero dopuszczoną wersję. W profilu wymagającym braku identyfikowalności niepewny lub nieobsługiwany materiał zostaje w zaufanej granicy. Detektor proponuje zakresy, kod wykonuje podmiany, a autoryzacja kontroluje przywracanie. Próg 99,5% służy do odbioru jakości. Nie jest akceptacją pięciu znanych ujawnień.

### Co oznacza to dla użytkownika

| Zastosowanie | Co zrobić automatycznie | Co musi pozostać pod kontrolą |
| --- | --- | --- |
| **Czat i pozostałe wywołania AI** | Zastąpić oznaczone dane znacznikami po dołączeniu historii, dokumentów i wyników narzędzi. Przywracać dopiero w odpowiedzi dla uprawnionej osoby. | Wymusić ochronę także bez przepływu. Brak analizy albo zbyt duże ryzyko blokuje wyjście. Dostawca nie powinien dostawać mapy ani oryginalnego załącznika. |
| **TentaBus** | Na podstawie schematu stworzyć nową wiadomość dla odbiorcy. Model analizuje wolny tekst. Osobno kontrolować klucz, nagłówki, historię, ponowienia i kolejkę błędów. | Dla statystyk preferować agregaty. Jeżeli odbiorca potrzebuje stale wiązać sprawy tej samej osoby, wybrać profil pseudonimizacji. |
| **Trening w ML Studio** | Na żądanie utworzyć osobną wersję danych bez słownika odwracającego. Ograniczyć osoby, daty, miejsca, metadane i unikatowe historie. | Ocenić możliwość identyfikacji na podstawie całego zbioru, użyteczność po zmianie oraz po treningu ryzyko zapamiętania. |
| **Katalog** | Lokalnie oceniać każdą wersję każdego pliku, także po zmianie jednego dokumentu w projekcie. | Klasyfikacja pliku jest wskazówką. Każdy połączony kontekst nadal wymaga własnej kontroli. |

**Pseudonimizacja i anonimowość.** Dopóki organizacja może przypisać oznaczenia do osoby, powinna nadal chronić dane jako osobowe. Samo zniszczenie mapy nie gwarantuje anonimowości. Ocenę identyfikowalności opisują [RODO, motyw 26 i art. 4 pkt 5](https://eur-lex.europa.eu/eli/reg/2016/679/oj/pol) oraz [EROD](https://www.edpb.europa.eu/system/files/2026-11/edpb-guidelines-at-a-glance-102026-anonymisation_en.pdf).

## Najważniejszy test dla TentaFlow

[Przejdź do porównania konkretnych pism](../../output/html/tentaflow-pii.html#nazwiska). Wybierz detektor, typ pisma i interesujący Cię błąd. Wyszukiwanie przyjmie też identyfikator, np. `latin-05-p5`. Widok opiera się na zapisanych wynikach. Nie wysyła tekstu do żadnej usługi i nie jest uruchomionym filtrem.

Łącznie sprawdziłem 18 różnych detektorów wskazujących zakresy, nie licząc konfiguracji precyzji, progów ani kombinacji. Oddzielnie uruchomiłem binarny detektor IBM i dwa modele językowe Bielik. Wspólny test dla wszystkich detektorów zakresów zawiera 1000 polskich wiadomości z zagranicznymi nazwiskami, 100 przykładów polskiej odmiany zagranicznych nazwisk, 100 tekstów bez danych i 30 uzupełniających zdań obcojęzycznych. Druga próba wprowadza 500 pism o innym układzie oraz 100 dalszych tekstów kontrolnych. Część detektorów oceniono tylko w pierwszym zestawie.

**Jak liczymy.** Jedno odsłonięte wystąpienie lub jego fragment oznacza błąd całej wiadomości. Kontrola obejmuje każdy niebiały znak oznaczonego PII, także apostrof, łącznik i znak łączący w Unicode. Poza wzorcowym zakresem nie może zmienić się nawet spacja. Zakładamy, że podmiana dotknie dokładnie sumy przedziałów wskazanych przez detektor. To ocena proponowanych podmian, bez odtwarzania działania docelowej aplikacji. Trafienie pod inną etykietą liczy się jako ukrycie tylko wtedy, gdy dana konfiguracja rzeczywiście wykorzystuje tę etykietę. Wpływ kategorii na decyzję ujawniły testy pola „Odbiorca”.

W tabeli **P** oznacza liczbę wiadomości z pominięciem, **Z** liczbę wiadomości z co najmniej jedną zmianą poza PII. Jeden tekst może mieć oba błędy. W kolumnie „czyste” policzono błędnie zmienione teksty kontrolne w dwóch próbach łącznie, jeśli dostępne są oba wyniki. Kreska oznacza brak pomiaru na drugim zestawie. Wynik pojedynczego modelu nie obejmuje wszystkich funkcji aplikacji danego dostawcy.

| Model i źródło | P /1000 | Z /1000 | Bez błędu /1000 | P /500 | Z /500 | Bez błędu /500 | Czyste zmienione |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [BardsAI v2](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v2) | 22 | 4 | 974 | 17 | 176 | 308 | 67/200 |
| [BardsAI v3](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v3) | 45 | 2 | 953 | 33 | 180 | 288 | 47/200 |
| [PII Guard NER](https://huggingface.co/watt-mind/pii-guard-ner-xlmr-base) | 50 | 10 | 940 | 90 | 148 | 266 | 10/200 |
| [Project Bastion INT8](https://huggingface.co/Project-Bastion/multilingual-pii-detector) | 51 | 207 | 743 | 78 | 148 | 311 | 14/200 |
| [BardsAI PL, kopia wjarka](https://huggingface.co/wjarka/eu-pii-anonimization-pl) | 63 | 51 | 891 | — | — | — | 14/100 |
| [Lexedit mBERT INT8](https://huggingface.co/lexedit/mbert-multilingual-legal-ner-pseudonymization) | 138 | 15 | 848 | 238 | 311 | 130 | 90/200 |
| [GLiNER2 PL privacy](https://huggingface.co/barpec12/gliner2-privacy-filter-PII-polish) | 143 | 1 | 857 | 97 | 160 | 250 | 38/200 |
| [piitier INT8](https://huggingface.co/emgiezet/piitier) | 153 | 0 | 847 | — | — | — | 15/100 |
| [BardsAI v1](https://huggingface.co/bardsai/eu-pii-anonimization-multilang) | 204 | 27 | 769 | — | — | — | 23/100 |
| [Privacy Filter emiemimi](https://huggingface.co/emiemimi/privacy-filter-multilingual-500) | 280 | 100 | 647 | 203 | 244 | 124 | 115/200 |
| [OpenAI Privacy Filter INT8](https://huggingface.co/openai/privacy-filter) | 308 | 182 | 527 | 187 | 239 | 121 | 44/200 |
| [OpenAI Privacy Filter, oryginał](https://huggingface.co/openai/privacy-filter/tree/7ffa9a043d54d1be65afb281eddf0ffbe629385b/original) | 312 | 175 | 529 | 193 | 236 | 120 | 44/200 |
| [Tabularis](https://huggingface.co/tabularisai/eu-pii-safeguard) | 337 | 8 | 656 | 232 | 255 | 134 | 45/200 |
| [HerBERT pczarnik](https://huggingface.co/ArkadiuszPawlak/pczarnik-herbert-ner-polish-pii) | 357 | 7 | 640 | 334 | 78 | 141 | 14/200 |
| [radlab PII PL](https://huggingface.co/radlab/pii-pl-v1.0) | 386 | 10 | 609 | 236 | 268 | 164 | 100/200 |
| [Lexedit HerBERT INT8](https://huggingface.co/lexedit/herbert-polish-legal-ner) | 544 | 1 | 456 | 263 | 282 | 69 | 69/200 |
| [Lexedit HerBERT OCR INT8](https://huggingface.co/lexedit/herbert-polish-legal-ner-ocr) | 567 | 32 | 413 | 271 | 267 | 75 | 65/200 |
| [AnonBert ENR](https://huggingface.co/Matela7/AnonBert-ENR) | 740 | 4 | 258 | — | — | — | 10/100 |
| [NASK BANonymizer-PL](https://huggingface.co/NASK-PIB/BANonymizer-PL) | 958 | 23 | 24 | 494 | 14 | 3 | 0/200 |

**Wzorce błędów.** BardsAI v2 ukrył całe PII w 978 z 1000 krótkich wiadomości. W 20 z 22 przypadków z pominięciem imię i nazwisko zapisano małymi literami. W pozostałych dwóch imię i nazwisko zapisane alfabetem arabskim rozdzielono końcem wiersza. W 100 zdaniach o konstrukcji „Adresatem pisma jest osoba o nazwisku …” BardsAI v2 i PII Guard miały komplet bez naruszenia reszty. W dodatkowej próbie 100 odmienionych nazwisk BardsAI v2 miał trzy pominięcia, a PII Guard i HerBERT pczarnik po zero. Model NASK uczył się m.in. nazwisk i pseudonimów. Samo ukrycie nazwiska zostawia imię i nie wystarcza do wyniku całej wiadomości. W teście 100 pojedynczych nazwisk NASK miał 67 niepełnych pokryć.

**Co zmienia pisownia.** W każdej z dziesięciu grup użyto 100 kombinacji na tych samych dziesięciu szablonach. Grupy dotyczą zapisu, nie narodowości. Sprawdzono także nazwiska wieloczłonowe, imię i nazwisko w osobnych polach, podpis w różnej kolejności, dwie osoby, powtórzenie nazwiska, e-mail i telefon. Dla każdej komórki poniżej liczba pokazuje wiadomości z pominięciem na 100, bez odejmowania przypadków nadmiarowego ukrycia.

| Pisownia | BardsAI v2 | PII Guard | OpenAI oryginał | OpenAI INT8 | Dostrojenie emiemimi |
| --- | ---: | ---: | ---: | ---: | ---: |
| Znaki diakrytyczne | 3 | 6 | 26 | 24 | 16 |
| Apostrofy | 3 | 7 | 21 | 21 | 17 |
| Nazwiska wieloczłonowe | 1 | 8 | 30 | 30 | 38 |
| Łączniki | 0 | 5 | 18 | 17 | 16 |
| Transliteracja ukraińska | 1 | 5 | 23 | 24 | 16 |
| Cyrylica ukraińska | 2 | 3 | 36 | 36 | 39 |
| Nazwy arabskie alfabetem łacińskim | 2 | 4 | 23 | 22 | 18 |
| Pisownia wietnamska | 7 | 10 | 40 | 40 | 31 |
| Znaki chińskie | 0 | 0 | 26 | 26 | 19 |
| Pismo arabskie | 3 | 2 | 69 | 68 | 70 |

### OpenAI Privacy Filter

[Oficjalny model](https://huggingface.co/openai/privacy-filter) wykonuje klasyfikację fragmentów, ma osiem kategorii i działa lokalnie. Jego karta wskazuje angielski jako główny język i ostrzega o ryzyku na mniej typowych nazwach oraz tekstach nieangielskich. Wyniku publikowanego na innych zbiorach nie można utożsamiać ze skutecznością dla całych polskich dokumentów. W badaniu uruchomiono trzy warianty.

1. [Oryginalny kod OPF](https://github.com/openai/privacy-filter/tree/f7f00ca7fb869683eb732c010299d901457f19c3) z wagami `original`, domyślną kalibracją Viterbiego i domyślnym przycinaniem białych znaków. Na 1000 krótkich wiadomości pominął dane w 312, a w 175 naruszył treść poza PII. Oba warunki spełniło 529 wiadomości. W próbie 500 dłuższych pism odnotowano odpowiednio 193, 236 i 120. Dla `latin-05-p5` ukrył „Søren”, pozostawił „Márquez” przy podpisie pola „Nazwisko”. W zdaniach o reklamacji zdarzało się też nadmiarowe ukrycie słów o błędnej fakturze.
2. [ONNX INT8 z tego samego wydania](https://huggingface.co/openai/privacy-filter/tree/7ffa9a043d54d1be65afb281eddf0ffbe629385b/onnx) z lokalnym dekoderem BIOES dał 308 pominięć i 182 nadmiarowe zmiany. Różnice dotyczą także wykonawcy i obróbki zakresów. Nie przypisujemy ich wyłącznie kwantyzacji.
3. [Społecznościowe dostrojenie emiemimi](https://huggingface.co/emiemimi/privacy-filter-multilingual-500) korzysta z 500 przykładów na język, m.in. polski. W naszym teście miało 280 pominięć i 100 zmian poza PII, ale także 40/100 zmienionych tekstów kontrolnych wobec 14/100 oryginału. Na 500 dłuższych pismach przeoczyło część danych w 203. To odrębne wagi, bez rekomendacji ze strony OpenAI.

**Czy warto dodać OpenAI jako drugi detektor?** Sprawdziłem najprostszą regułę. Obydwa modele dostają oryginał. Kod ukrywa każdy fragment wskazany przez przynajmniej jeden z nich. W 1000 krótkich wiadomości dołączenie oryginału OpenAI do BardsAI v2 zmniejszyło liczbę pominięć z 22 do 20, a liczbę wiadomości ze zmianą poza PII zwiększyło z 4 do 179. W 500 dłuższych pismach pominięcia spadły z 17 do 8, przy wzroście nadmiarowych zmian ze 176 do 322. W obu próbach zmalała liczba poprawnych wyników. Odradzam automatyczne łączenie wszystkich wskazań. Test dotyczy dwóch niezależnych odczytów oryginału. Nie mierzy ponownego skanowania po podmianach.

| Zestaw | Bez błędu na 1000 krótkich wiadomości | Bez błędu na 500 dłuższych pism |
| --- | ---: | ---: |
| BardsAI v2 | 974 | 308 |
| BardsAI v2 i oryginał OpenAI | 801 | 173 |
| BardsAI v2 i dostrojenie emiemimi | 877 | 162 |

W [przeglądarce wyników](../../output/html/tentaflow-pii.html#nazwiska) wybierz filtr „Wszystkie”, odszukaj pismo po identyfikatorze i zmień detektor, aby porównać zakresy na tym samym przykładzie.

### Co dokładnie oferuje IBM

[Granite 3.3 8B Security Library](https://huggingface.co/ibm-granite/granite-3.3-8b-security-lib) zawiera [eksperymentalny adapter PII](https://huggingface.co/ibm-granite/granite-3.3-8b-security-lib/commit/d0d1ffb76bde0561143e00a75c82a74fb77cf4ff). Dostaje tekst do kontroli, a po specjalnej roli `privacy` generuje pojedyncze `Y` lub `N`. Autorzy opisują zastosowanie do wyników modelu i odfiltrowanie materiałów z tekstem spoza ASCII przy dostrajaniu. Nie zwraca granic nazwiska. Osobnym rozwiązaniem IBM są [metryki PII w watsonx](https://www.ibm.com/docs/en/watsonx/saas?topic=metrics-pii), których udokumentowana lista języków nie obejmuje polskiego. Nie przenosimy tego ograniczenia na wszystkie produkty IBM.

Do lokalnego testu użyto [bazy Granite w MLX 4-bit](https://huggingface.co/mlx-community/granite-3.3-8b-instruct-4bit), adaptera IBM i [oficjalnego tokenizera z szablonem IBM](https://huggingface.co/ibm-granite/granite-3.3-8b-instruct). Przeliczono układ macierzy PEFT na MLX, sprawdzono wymiary, komplet 240 macierzy i wartość numeryczną dodawanego składnika dla wybranych warstw. Pobrano token o największym wyniku. Jest to test tej konkretnej konfiguracji lokalnej, nie pełnoprecyzyjnej bazy ani usługi chmurowej IBM. Próba dotyczy oceny naszych tekstów, co różni się od oceny wyłącznie odpowiedzi generowanych przez LLM.

| Próba IBM | Poprawnie rozpoznano PII | Przeoczenia | Fałszywe alarmy |
| --- | ---: | ---: | ---: |
| Krótkie wiadomości | 98/100 | 2 | — |
| Odmiana nazwisk | 100/100 | 0 | — |
| Dłuższe pisma | 98/100 | 2 | — |
| Dwie serie kontrolne | — | — | 25/200 |
| TentaFlow | 51/60 | 9 | 1/12 |
| **Łącznie** | **347/360** | **13** | **26/212** |

W każdej próbie odpowiedź miała jeden z dwóch dozwolonych formatów. Zdolność do stwierdzenia obecności PII w 96,39% dodatnich przykładów nie mierzy wykrycia każdej danej. Nie stosować `N` jako zgody na pominięcie filtra. [Podział prób IBM](badanie-pii/granite.csv) · [Widok w raporcie](../../output/html/tentaflow-pii.html#granite).

### Co dało połączenie modeli

| Konfiguracja w próbach osób i kontaktu | Krótkie z pominięciem /1000 | Zmiana poza PII /1000 | Pisma z pominięciem /500 | Zmiana poza PII /500 |
| --- | ---: | ---: | ---: | ---: |
| Suma BardsAI v2 i PII Guard, wszystkie ich klasy | 17 | 14 | 3 | 298 |
| Drugi odczyt BardsAI v2 i PII Guard, tylko osoby i kontakt | 0 | 73 | 4 | 135 |
| Granice pól i dodatkowe szukanie osoby przy braku pierwszego trafienia | 0 | 0 | 16 | 93 |
| Ochrona układu po dostrojeniu na obu zestawach | 0 | 0 | 0 | 0 |

Najpierw drugi odczyt pomocniczej kopii z wielkimi literami i usuniętymi podziałami linii pomógł odczytać małe litery. Modele zaczęły jednak włączać słowa „Rodzaj” i „Zakres” z następnego wiersza. Uwzględnienie granic pól dało idealny wynik na przykładach rozwojowych. Na kolejnych 500 pismach ujawniło się 16 pominięć oraz 93 nadmiarowe zmiany. Dotyczyły one 50 tabulatorów, 41 zamykających cudzysłowów i dwóch podziałów wiersza z wcięciem.

W ostatnim wariancie rozdzielono zakresy przy separatorach, zachowano oprawę cytatu i dodano niezależną kontrolę wierszy zapisanych w całości wielkimi literami przez BardsAI v3 i HerBERT pczarnik. Ta konfiguracja powstała **po obejrzeniu błędów w obu seriach**. Nie jest testem odbiorowym. Obejmuje tylko trzy rodzaje danych. W obu seriach po 100 kontrolnych nie zmieniła żadnego tekstu. [Wyniki łączenia detektorów](badanie-pii/pisma.csv).

### Formularze z wieloma typami PII

Wykorzystano 1000 innych pozycji z [PL-PII-Synthetic-v1](https://huggingface.co/datasets/rafalrudol/pl-pii-synthetic-v1). Każda zawiera osobę. W miejscu wskazanym przez wzorzec podstawiono jedną z 1000 kombinacji zagranicznych imion i nazwisk i przeliczono pozycje pozostałych adnotacji. Tak powstały wejścia testowe. Podczas rozpoznawania detektory nie widziały oznaczeń. Nazwiska i rodziny szablonów powtarzają się między próbami, chociaż źródłowe identyfikatory są rozłączne.

- W 1000 formularzy, m.in. zgłoszeniach szkody, umowach, CRM, wnioskach o paszport i przelewach, było 6837 oznaczeń. BardsAI v2 zasłonił wszystkie 1000 osób. W 442 formularzach pominął jednak co najmniej jedną inną wartość. Sam profil osób i kontaktu objął wszystkie osoby, telefony i e-maile bez dodatkowych zmian. Pozostawił 4513 wartości innych kategorii.
- Szerokie połączenie BardsAI v2 i v3, PII Guard, HerBERT, Lexedit, profilu układu i reguł pozostawiło 54 pominięcia, wszystkie przy tablicach rejestracyjnych. W 872 formularzach oznaczyło też coś poza wzorcem. Kategorie to m.in. organizacja, adres, rejestry i identyfikatory zgodnie z polityką zbioru. Nie każda organizacja lub rejestr musi stanowić PII w konkretnym wdrożeniu.
- Następnie zawężono BardsAI v2 do osób i kontaktów, dodając reguły konkretnych pól z uwzględnieniem podpisu wartości. Numer części i zakres ilości, np. „10-100 szt.”, nie powinny zmieniać się tylko dlatego, że wyglądają jak numer telefonu albo kod pocztowy. Miasto po kodzie rozpoznajemy w kontekście adresu. W próbie rozwojowej nie było pominięć i pozostało 156 rozbieżności dotyczących miejscowości. Na 100 kontrolnych nie było zmian.

**Próba po ustaleniu reguł.** Użyto pozostałych 900 identyfikatorów źródłowych z osobą, 6013 oznaczonych wystąpień i dodatkowych 62 tekstów bez oznaczeń. Zachowano wszystkie siedem rodzin szablonów. Wyniki odnoszą się do tego zakresu. [Dane obu prób](badanie-pii/reguly-pol.csv).

| Wynik na 900 formularzach | Sam BardsAI v2 | BardsAI v2 z regułami pól |
| --- | ---: | ---: |
| Bez pominięcia żadnej wartości | 528/900 | **898/900 (99,78%)** |
| Zmiana poza adnotacjami | 644 | **126** |
| Oba warunki w jednym tekście | 204/900 | **772/900 (85,78%)** |
| Zmienione dodatkowe teksty kontrolne | 62/62 | **0/62** |

Oba braki w ostatniej kolumnie dotyczą przelewów. BardsAI wykrył „سارة المصري” i „نور القاسمي”, ale przypisał im typ organizacji. Zawężenie do osób odrzuciło te wskazania. W prawdziwym systemie pole, w którym określono osobę fizyczną, musi być chronione niezależnie od wyniku modelu. Jeśli pole „Odbiorca” może oznaczać także firmę, niepewny typ wymaga potwierdzenia ze źródła lub wstrzymania. Ślepe zamaskowanie każdej organizacji też naruszyłoby regułę nienaruszania pozostałej treści.

**Granice wzorca.** W szablonie mieszanym za kodem pocztowym znajduje się miejscowość bez osobnej adnotacji, mimo że w innych szablonach występuje jako adres. W obu seriach wszystkie 156 i 126 dodatkowych zmian w tym profilu dotyczyło tylko tego fragmentu. Zachowano pierwotne adnotacje i wszystkie rozbieżności w wyniku. Nie wolno uznać testu za zaliczony przez zmianę etykiet po pomiarze. Trzeba uzgodnić regułę dotyczącą miejscowości i sprawdzić ją na nowych danych. [Wyniki według kategorii](badanie-pii/pola.csv) · [Pełne wiadomości](badanie-pii/formularze.csv).

### Co można zagwarantować w kodzie

W próbie 1000 rekordów JSON o jednym zamkniętym schemacie [sprawdzono podmianę 3000 pól](badanie-pii/schemat.csv). Nazwiska, imiona i e-maile były wskazane przez ścieżki pól. Kod zachował pozostałe bajty w obu trybach, odtworzył oryginał dla niezmienionych znaczników i odrzucił osiem błędnych lub nieznanych wariantów. Wynik dotyczy konkretnego formatu bez swobodnego opisu. Nie jest miarą rozpoznawania, działania LLM ani anonimowości. Osobno zweryfikowano rekonstrukcję bajtów 2062 prób formularzy względem zaproponowanych zakresów. Zgodność z zakresami nie dowodzi ich trafności.

**Jak potwierdzić próg.** Dla zamrożonej konfiguracji proponuję osobny test na rzeczywistych polskich dokumentach wewnątrz organizacji. Wzorcowe zakresy powinny być niezależnie oznaczone i uzgodnione. Ująć skany, wielostronicowe pisma, podpisy, historię rozmowy, cytaty i wyniki narzędzi. Podzielić materiał po osobach, instytucjach i rodzinach dokumentów, aby kopie podobnych formularzy nie podnosiły sztucznie pewności wyniku. Mierzyć automatyczne sukcesy na wszystkich wiadomościach z PII. Błędy, ręczne korekty i zatrzymania nie są sukcesem automatu. Dodatkowo wykazywać zmiany na tekstach bez PII, w tym w kodach części, nazwach produktów i formatach liczb.

Próg obserwowany 995/1000 jest innym warunkiem niż potwierdzenie dolnej granicy z 95% ufnością. Dla niezależnych, reprezentatywnych wiadomości bez pominięć [dokładna jednostronna granica dwumianowa](https://www.itl.nist.gov/div898/software/dataplot/refman2/auxillar/exacbino.htm) wynosi `0,05^(1/n)`. Potrzeba minimum 598 takich prób bez błędu, żeby przekroczyła 0,995. Przy 1000 próbach granica 95% dopuszcza najwyżej jedno pominięcie. To propozycja oceny wiarygodności pomiaru, nie dodatkowy warunek umowy. Dwa pominięcia na 900 nie wystarczają do takiego wniosku nawet przy założeniu niezależności. Żadna skończona próba nie dowodzi zerowego prawdopodobieństwa niepotrzebnej zmiany. Służą temu też ograniczenia formatu, weryfikacja rzeczywistych bajtów i decyzja o wstrzymaniu. [Narzędzie odbiorowe i instrukcja](badanie-pii/instrukcja.md#kontrola-na-własnym-oznaczonym-materiale).

## Porównanie pomocnicze na trzech szerszych zbiorach

W pierwszej części lokalnie uruchomiłem 11 zestawów wag na **963 wejściach z 6276 oznaczonymi wystąpieniami**. Osobno sprawdziłem precyzję obliczeń FP32 i INT8 dla dwóch modeli, wybrane progi, reguły oraz 16 kombinacji. Wszystkie próbki były syntetyczne. Test nie korzystał z dokumentów klientów ani z zewnętrznych usług rozpoznawania. Warstwa ochrony w produkcie wymaga odrębnego pomiaru na materiałach danej organizacji.

| Zbiór | Wejścia | Oznaczone wystąpienia | Co sprawdza |
| --- | ---: | ---: | --- |
| [Przykłady TentaFlow](badanie-pii/przyklady.tsv) | 72 | 105 | 30 wiadomości z czatu, 15 zdarzeń TentaBus, 15 tekstów podobnych do materiału treningowego i 12 prób bez danych. W tym 11 JSON, 2 XML i 2 segmenty HL7. |
| [pl-pii-bench, rewizja ddd2a814](https://github.com/pl-pii-bench/pl-pii-bench/tree/ddd2a8148d1b4b45789bf4d016cf286aced8f984/corpus) | 591 | 4360 | Wszystkie dostępne rekordy z przypiętego wydania. 33 podstawowe dokumenty, 231 ich wariantów, 14 ekstrakcji z PDF, 273 przykłady odmiany nazw osobowych, 12 testów identyfikatorów, 14 adresów i 14 tekstów kontrolnych. |
| [PL-PII-Synthetic-v1, Thinking Typewriters](https://huggingface.co/datasets/rafalrudol/pl-pii-synthetic-v1) | 300 | 1811 | Deterministyczna próbka spośród 2875 polskich tekstów, m.in. umowy, faktury, CRM oraz 19 tekstów bez oznaczeń. Kolejność według SHA-256 identyfikatora, pierwsze 300 rekordów. Zbiór przeznaczony do ewaluacji. |

**Jak czytać tę część.** Jeśli filtr ukryje tylko drugą połowę nazwiska albo z całego numeru pozostawi jedną cyfrę, wystąpienie jest niepełne. Pełne pokrycie wymaga zasłonięcia wszystkich liter i cyfr danego zakresu, także gdy model przypisał mu inną kategorię. Liczymy sumę zakresów wskazanych przez detektory. Puste znaki i interpunkcja nie decydują o sukcesie. „Tekst z luką” ma przynajmniej jedno niepełne wystąpienie. „Zmieniony kontrolny” oznacza zasłonięcie przynajmniej jednej litery lub cyfry tekstu bez oznaczonych danych. To miara pokrycia, różna od F1, klasyfikacji typu i oceny anonimowości.

### Porównanie pojedynczych detektorów

W kolumnach zestawów podaję liczbę całkowicie zakrytych wartości. W kolumnie kontrolnej mniej zmian jest korzystne. Pomiar czasu dotyczy jednej krótkiej próbki TentaFlow po rozgrzaniu na CPU Apple M1, z czterema wątkami obliczeniowymi. Nazwy prowadzą do kart konkretnych modeli.

| Detektor i źródło | TentaFlow /105 | Zmienione /12 | Mediana | pl-pii-bench /4360 | Formularze /1811 | Licencja z karty |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| [GLiNER2 PL, barpec12](https://huggingface.co/barpec12/gliner2-privacy-filter-PII-polish) | **85** | 3 | 302,9 ms | 2665 | 1695 | Apache-2.0 |
| [PII Guard NER, watt-mind](https://huggingface.co/watt-mind/pii-guard-ner-xlmr-base) | 82 | 0 | 29,6 ms | 3631 | 1699 | Apache-2.0 |
| [BardsAI PL, kopia wjarka](https://huggingface.co/wjarka/eu-pii-anonimization-pl) | 80 | 2 | 6,4 ms | 3443 | 1672 | Apache-2.0 |
| [BardsAI v2](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v2) | 77 | 1 | 11,3 ms | **4108** | 1749 | Apache-2.0 |
| [BardsAI v3](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v3) | 72 | 0 | 11,2 ms | 3786 | 1734 | Apache-2.0 |
| [OpenAI Privacy Filter](https://huggingface.co/openai/privacy-filter) | 69 | 3 | 20,2 ms | 1714 | 1507 | Apache-2.0 |
| [piitier, emgiezet](https://huggingface.co/emgiezet/piitier/blob/main/README.md) | 68 | 1 | 10,8 ms | 2960 | 1640 | Apache-2.0 |
| [BardsAI v1](https://huggingface.co/bardsai/eu-pii-anonimization-multilang) | 67 | 2 | 6,4 ms | 3710 | 1700 | Apache-2.0 |
| [Tabularis EU PII Safeguard](https://huggingface.co/tabularisai/eu-pii-safeguard) | 48 | 3 | 89,3 ms | 1719 | **1782** | Apache-2.0 |
| [HerBERT, ArkadiuszPawlak / pczarnik](https://huggingface.co/ArkadiuszPawlak/pczarnik-herbert-ner-polish-pii) | 45 | 1 | 5,8 ms | 1753 | 628 | CC BY 4.0 |
| [AnonBert ENR, Matela7](https://huggingface.co/Matela7/AnonBert-ENR) | 35 | 1 | 26,5 ms | 464 | 938 | MIT |

HerBERT jest modelem specjalistycznym. Zasłonił 44 z 47 oznaczeń osób TentaFlow, 1681 z 1687 w pl-pii-bench i wszystkie 273 krótkie próby odmiany. PII Guard osiągnął odpowiednio 45, 1681 i 273. Powtórzenia szablonów zwiększają te liczby. W 273 próbach odmiany jest 181 różnych tekstów. Z kolei GLiNER2 PL rozpoznał wszystkie osiem e-maili i dziewięć numerów telefonu TentaFlow, lecz tylko trzy z sześciu wystąpień PESEL.

**Zakres licencji.** To deklaracje z metadanych modeli. Przed dystrybucją sprawdzić prawa do konkretnych artefaktów, modeli bazowych i wymagane informacje o autorach. Przy HerBERT należy uwzględnić autora i [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). GLiNER2 PL i HerBERT wykorzystują m.in. [CLARIN-PL / KPWr](https://huggingface.co/datasets/clarin-pl/kpwr-ner). Karta GLiNER2 PL wskazuje także [KlusAI](https://huggingface.co/datasets/klusai/ds-kp-general-pl-50k). Pełne rewizje detektorów, rozmiary i sumy kontrolne znajdują się w [manifeście](badanie-pii/manifest.json). Pakiet nie zawiera wag modeli.

### Zestawy modeli i koszt dla rozmowy

Kombinacje łączą zakresy i dokładają reguły formatów oraz znane pola 15 zdarzeń TentaBus. Każdy model czytał surową próbkę oddzielnie. W tabeli podano pełne wystąpienia według pomocniczego kryterium liter i cyfr. Czasy pochodzą z osobnego przebiegu tych samych 72 krótkich przykładów. Mediana i p95 dotyczą generowania kandydatów oraz scalenia zakresów, bez załadowania modelu, OCR, transportu i czasu odpowiedzi LLM.

| Wariant | TentaFlow /105 | Kontrolne zmienione /12 | Dokumenty /4360 | Formularze /1811 | Mediana / p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| BardsAI PL + HerBERT | 101 | 2 | 3772 | 1766 | 19 / 34 ms |
| BardsAI v2 + HerBERT | 98 | 2 | 4184 | 1767 | 28 / 42 ms |
| BardsAI v2 + PII Guard | 98 | 1 | 4202 | 1784 | 42 / 51 ms |
| BardsAI v2 + GLiNER2 PL + HerBERT | 103 | 4 | 4221 | 1793 | 326 / 389 ms |
| BardsAI v2 + GLiNER2 PL + PII Guard | 102 | 3 | 4223 | 1797 | 342 / 443 ms |
| BardsAI PL + GLiNER2 PL + HerBERT | 103 | 5 | 3930 | 1799 | 322 / 398 ms |
| GLiNER2 PL + PII Guard + HerBERT | 103 | 4 | 3977 | 1796 | 339 / 403 ms |

- **Czat.** Wariant 103/105 z BardsAI v2 osiągnął 41/43 w czacie. Pozostały „ani kowalskiej” i fragment „z aurą” w opisie choroby. W 60 dodatnich wiadomościach całej próby TentaFlow miał 2 wiadomości z pominięciem i 7 ze zmianą poza oznaczeniami. Dodatkowo zmienił 4 z 12 kontrolnych. Najszybsza konfiguracja 19 ms nie ukryła w całości żadnego z trzech opisów medycznych. Kopia BardsAI PL pochodzi od wjarka. Przed dystrybucją trzeba potwierdzić jej pochodzenie.
- **TentaBus.** Sam schemat objął 32/37 wartości w 15 zdarzeniach. Pozostałe były w wolnym tekście. Wariant 103/105 z BardsAI v2 objął 37/37. Nie mierzy to integralności kluczy, nagłówków, kolejki błędów ani faktycznego zapisu na magistrali. Te kontrole opisuje [projekt wdrożenia](ochrona-ai-bus-trening.md).
- **Trening.** Ten zestaw pokrył 25/25 w 15 przykładach. Rozpoznanie identyfikatora nie odpowiada na pytanie o identyfikację osoby z kontekstu lub zapamiętanie danych przez model.
- **Identyfikatory.** W pl-pii-bench część oznaczeń zawiera także etykietę „PESEL”. W ośmiu niepełnych wystąpieniach tej kategorii dla opisanego wariantu cyfry były zakryte. Z kolei przy pięciu REGON-ach i jednym dowodzie pozostały widoczne cyfry. Wynik należy rozpatrywać razem z zasadami oznaczania.
- **Co działa obecnie.** Sześć [wzorców początkowych](../../tentaflow-core/src/db/seed.rs#L394), ocenionych jako suma niezależnych dopasowań, zakryło 49/105, pozostawiając luki w 41 z 60 wiadomości z PII. To przybliżony punkt odniesienia dla reguł. Nie testowano tak działającego czatu. Domyślna ścieżka nie daje obowiązkowej kontroli przed każdym wywołaniem.

### Jak odczytać różnicę między protokołami

W odrębnym, surowszym przeliczeniu uwzględniono każdy niebiały znak oznaczonego fragmentu i każdy znak poza nim. Dla zestawu BardsAI v2, GLiNER2 PL i HerBERT z regułami liczba dokumentów z dowolnym pominięciem w pl-pii-bench wzrosła z 51 do 221 na 577, a w formularzach z 18 do 49 na 281. Oznaczenia bywają szersze od samego identyfikatora. Znak interpunkcyjny i cyfra mają w tym konserwatywnym teście taki sam wpływ na wynik dokumentu. Te przeliczenia nie zastępują ręcznej klasyfikacji ryzyka. Przyjęta polityka musi jednoznacznie opisać granice PII.

[Surowe wyniki pokrycia](badanie-pii/wyniki.csv) i [wyniki dla kompletnych wiadomości](badanie-pii/wiadomosci.csv) można porównać lokalnie. Więcej niż jeden błąd w jednej wiadomości nie zwiększa liczby błędnych wiadomości. W zestawieniu odrębnych kategorii jedna wiadomość może trafić zarówno do pominięć, jak i do zmian poza PII.

## GUID, zmienne i odpowiedź modelu

Zmienna Flow może przechować nieuprawniające do odczytu odwołanie `vars.pii_context_id`. Nazwa jest propozycją. Preferowany mechanizm trzyma GUID i mapę poza grafem w kontekście serwera, z ograniczeniem organizacji, użytkownika, zadania, celu i czasu. Do LLM wysyła krótki znacznik. TentaFlow sprawdza jego pochodzenie i aktualne uprawnienia przed przywróceniem w widoku użytkownika. Sam GUID nie daje prawa dostępu. [Szczegóły działania i punkty w kodzie](ochrona-ai-bus-trening.md#guid-zmienne-flow-i-powrót-danych) · [RFC 9562 ` 8](https://www.rfc-editor.org/rfc/rfc9562.html#section-8).

W eksperymencie porównano 10 tych samych poleceń, dwa lokalne modele i pięć zapisów tego samego zestawu znaczników. Łącznie 100 odpowiedzi. Polecenie żądało dokładnie jednego wystąpienia każdego unikalnego znacznika bez dopisywania nowych. W kolumnie „wszystkie obecne” powtórzenie nie obniża wyniku. Koszt obejmuje tokeny treści użytkownika bez instrukcji systemowej i odpowiedzi, uśrednione po obu tokenizerach.

| Postać widoczna dla LLM | Wszystkie obecne /20 | Ścisłe polecenie /20 | Średnio tokenów wejścia |
| --- | ---: | ---: | ---: |
| `[[OSOBA_1]]` | 20 | 19 | 38,0 |
| GUID bez etykiety, 36 znaków | 16 | 13 | 98,6 |
| `[[OSOBA_…]]` z pełnym GUID-em | 19 | 19 | 112,5 |
| `[[OSOBA_7K4D]]` | 20 | 17 | 44,9 |
| `⟦OSOBA:7K4D⟧` | 15 | 14 | 54,9 |

**Skąd 19/20?** W małym Bieliku wróciły wszystkie cztery poprawne znaczniki, ale obok `[[SPRAWA_1]]` pojawił się też `[[SPRAWO_1]]`. Przy opisanym GUID-zie w innym zadaniu wróciła jedna z dwóch osób. Oba przykłady pokazują niedokładność generowania tekstu przez LLM. Do modelu nie trafiły oryginały. Odpowiedź „Wizyta potwierdzona” może nie zawierać żadnego nazwiska i jest to w porządku. W rozmowie brak znacznika nie jest błędem sam w sobie. Kiedy odbiorca albo numer ma trafić do dokładnego pola, wypełnia je zaufany kod. Nie zgadujemy, którą osobę model miał na myśli.

Test nie mierzy wykrywania PII przed wysyłką, poprawności językowej ani zachowania ról osób w zdaniu. Modele [Bielik 1,5B MLX](https://huggingface.co/LibraxisAI/Bielik-1.5b-v3-mlx-mxfp4) i [Bielik Minitron 7B MLX](https://huggingface.co/agentGreg/Bielik-Minitron-7B-v3.0-Instruct-MLX-4bit) działały lokalnie, bez losowania, z limitem 256 tokenów odpowiedzi. Jedna odpowiedź osiągnęła długość równą limitowi po ponownym zakodowaniu. Pierwszej próby 40 odpowiedzi z inną instrukcją i limitem 96 tokenów nie sumowano z główną. [Podgląd odpowiedzi](../../output/html/tentaflow-pii.html#odpowiedz) · [Tabela porównania](badanie-pii/identyfikatory.csv).

## Odtworzenie i ograniczenia

- Kod, przypięte rewizje, reguły, zbiory syntetyczne własnego autorstwa, surowe zakresy i rzeczywiste odpowiedzi są w [pakiecie badawczym](../../output/research/tentaflow-pii-benchmark.zip). Pomiar nie używa dokumentów klientów. Nie trenuje modeli. Pobranie wag i danych publicznych wymaga internetu. Przetwarzanie wniosków odbywało się lokalnie bez przesyłania tekstów do usług zewnętrznych.
- BardsAI v2 i v3 łączą wyniki podtokenów w słowa oraz stosują rozpoznanie e-maila zgodnie z ideą w [implementacji autorów](https://huggingface.co/bardsai/eu-pii-anonimization-multilang-v3/blob/main/pii_detector.py). Obliczenia wykonano w ONNX Runtime. Większość klasyfikatorów pracowała w oknach 512 tokenów z zakładką 128. GLiNER2 PL w PyTorch używał 31 etykiet, progów privacy i okien 230 z zakładką 54. Równolegle policzono balanced. Dla piitier użyto klasyfikatora, osobno z progiem 0,78 i bez niego. Nie odtwarzano pełnych usług dostawców z dodatkowymi regułami. Dla dwóch polskich modeli Lexedit zmierzono także sumę wskazań z progiem 0,2 dla osoby rekomendowanym przez autorów.
- Porównanie INT8 z FP32 na 72 przykładach przyniosło dla BardsAI v3 odpowiednio 72 i 73 pełne wartości, a dla piitier 68 i 69. To nie jest ogólny wniosek o kwantyzacji. Trzy wejścia rozgrzewające pominięto przy czasach. Czasy modeli uruchamianych współbieżnie w rozszerzeniu nie służą do porównania opóźnień.
- W pl-pii-bench są powiązane odmiany dokumentów, w tym 273 próby odmiany nazw o 181 różnych treściach. Sprawdzono tekst już wyodrębniony z PDF. Badanie nie mierzy jakości OCR, usuwania warstw pliku, głosu, zdjęć ani reidentyfikacji na podstawie pozostałej historii. Poszczególne zbiory oznaczają także niektóre organizacje, role i identyfikatory techniczne. „Poza PII” oznacza znaki spoza adnotacji danego eksperymentu.
- [pl-pii-bench](https://github.com/pl-pii-bench/pl-pii-bench) © 2026 Anonimator, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Do testu przeliczono format adnotacji i wyniki pokrycia. [PL-PII-Synthetic-v1](https://huggingface.co/datasets/rafalrudol/pl-pii-synthetic-v1) autorstwa Thinking Typewriters służy wyłącznie do ewaluacji. Pakiet pobiera oba zbiory z przypiętych źródeł. Nie redystrybuuje ich tekstów jako materiału treningowego.
