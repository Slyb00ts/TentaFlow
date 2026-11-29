# RAG jako dwa czytelne, edytowalne flow — plan docelowy

Stan: **plan do akceptacji, nic z niego nie jest wdrożone.** Data: 2026-11-26.
Zastępuje kierunek z `RAG_UNIFICATION_PLAN.md` w jednym punkcie: flow RAG przestają być
systemowe i zamknięte, stają się edytowalnymi flow fabrycznymi.

## 1. Cel

1. Jedna para flow dla całej platformy: **wrzucanie dokumentu** i **wyszukiwanie z odpowiedzią**.
   Projekty, addon RAG i każda inna aplikacja używają tych samych dwóch.
2. Nic o zachowaniu RAG nie jest zaszyte w kodzie: każdy krok to blok widoczny we Flow
   Builderze, z opisem po ludzku i ustawieniami.
3. Każde wywołanie modelu językowego to **agent** z własnym promptem, modelem i parametrami,
   edytowalny w ekranie Agentów.
4. Graf wiedzy powstaje zawsze, tymi samymi blokami i agentami.
5. Każda zmiana jakości jest mierzona na stałym zestawie pytań, nie „na oko".

## 2. Stan obecny (zweryfikowany w kodzie)

| Obszar | Co jest | Problem |
|---|---|---|
| Flow | 3 flow systemowe: ingest, query, retrieval-round | Tylko podgląd; serwer odrzuca zapis; każdy start nadpisuje treść z binarki |
| Trzeci flow | Ciało pętli jako osobny flow | Blok `loop` nie umie trzymać ciała w tym samym flow |
| Bloki RAG | 9 bloków poza katalogiem: `rag_query_seed`, `rag_graph_seed`, `vector`, `reranker`, `rag_accumulate`, `rag_overview`, `rag_graph_facts`, `rag_judge`, `rag_finalize` | Brak opisu i ustawień; limity to stałe w Rust (20 fragmentów, 32 tys. znaków, 40 plików, 16 ziaren grafu…) |
| Prompty | Sędzia i odpowiedź: w JSON flow. Ekstrakcja grafu, streszczenia, konflikty, scalanie encji: stałe w Rust | Nie da się ich zmienić bez nowej binarki |
| Agent projektu | Projekt wskazuje agenta czatu | Brany jest z niego tylko model; prompt agenta jest ignorowany |
| Reranker | Blok działa w trybie `vector` (kolejność z wyszukiwania + próg) | Prawdziwy reranking jest wyłączony od naprawy „zepsutego rerankera GGUF" |
| Wyszukiwanie | Tylko gęste wektory | Backend wektorowy ma już wyszukiwanie hybrydowe z fuzją RRF, ale flow go nie używa |
| Chunking | Stały rozmiar 2048 znaków z nakładką 200 | Nie patrzy na nagłówki ani tabele |
| Obejścia w Projektach | Kod i URL: własna ścieżka w Rust. Narzędzie agenta `core.project_knowledge_search`: własne wyszukiwanie. Streszczenia: własny kod | Zmiana flow ich nie dotyczy |
| Graf | Metoda MemGraphRAG na wbudowanym CozoDB (to nie jest baza Memgraph). Ekstrakcja w bloku rdzenia, konflikty i scalanie encji w kodzie addona RAG | W Projektach domyślnie wyłączony; logika rozdzielona między rdzeń i addon |
| Grafiki, skany, tabele | Aliasy `rag-parse`, `rag-ocr`, `rag-page-elements`, `rag-table-structure`, `rag-graphic-elements` | Na węźle deweloperskim wszystkie puste — ta ścieżka nie działa |

## 3. Co mówi research (listopad 2026)

Uporządkowane od największego zysku na jednostkę kosztu. Źródła na końcu.

| # | Technika | Zmierzony zysk | Koszt |
|---|---|---|---|
| 1 | Embedder dobrany na polskim benchmarku PIRB, nie na średniej MTEB | do +13 pkt nDCG@10 (Qwen3-Embedding-0.6B: 50,7; PolDense-400M: 63,2) | zero |
| 2 | Reranker cross-encoder | +13 pkt nDCG@10 (ViDoRe V3) | 0–2% czasu tury |
| 3 | Chunking po strukturze (akapity/sekcje) + rodzic–dziecko | nDCG@5 0,46 wobec 0,24 dla stałego rozmiaru | zero wywołań LLM |
| 4 | BM25 z lematyzacją polską + fuzja RRF | +1 do +4 pkt, najwięcej przy małych embedderach | indeks leksykalny |
| 5 | Kontekst fragmentu (prefiks „skąd jest ten fragment") | −35% do −49% nietrafionych wyszukiwań (pomiar Anthropic) | 1 wywołanie LLM na fragment przy wrzucaniu |
| 6 | Przycinanie kontekstu + mały weryfikator odpowiedzi | małe modele odpowiadają na 41,6% pytań z mylącym kontekstem mimo polecenia „nie zmyślaj" | 1 krótkie wywołanie |
| 7 | Przepisywanie pytania (adaptacyjne) | +2,8 pkt | 1 wywołanie na pytanie |
| 8 | Wyszukiwanie wieloetapowe (to, co dziś robi sędzia) | pomaga tylko w pytaniach wieloskokowych | ok. 1,5× czasu |
| 9 | Graf wiedzy | wygrywa w pytaniach wieloskokowych i przekrojowych; w pytaniach o fakt przegrywa ze zwykłym RAG | najdroższy przy wrzucaniu |

Wnioski dla nas:
- Trzy najtańsze i największe zyski (embedder, reranker, chunking) są dziś niewykorzystane.
- Semantyczny chunking i dzielenie na „propozycje" nie zwracają kosztu — nie budujemy.
- Graf ma sens jako **drugi kanał** obok wektorów, nie zamiast. Tak jest już pomyślany
  nasz MemGraphRAG; koszt ekstrakcji trzeba pokazać użytkownikowi.
- Baza Memgraph nie jest potrzebna: to osobny serwer, nie zadziała na telefonie, a CozoDB
  daje nam to samo wbudowane w proces. Zostajemy przy CozoDB.

## 4. Mechanizmy, których brakuje w silniku flow

1. **Pętla z ciałem w tym samym flow.** Blok `loop` dostaje własny podgraf, rysowany w
   builderze jako ramka z blokami w środku. Dzięki temu są dwa flow, nie trzy.
2. **Agent przez istniejący blok „Agent".** Blok jest w palecie i ma jedno pole: wybór agenta.
   Uruchamia jednak cały flow agenta (historia, pętla narzędzi, zapis tury) i zwraca samą
   odpowiedź końcową. Do sprawdzenia w etapie 2: czy strumieniuje tokeny i ile dokłada czasu
   przy krótkim wywołaniu sędziego. Jeśli nie nadaje się wprost, rozszerzamy ten blok o tryb
   „jedno wywołanie, bez narzędzi" — nie dodajemy drugiego bloku.
3. **Flow fabryczne zamiast systemowych.** Jak Default Chat: edytowalne, start węzła nie
   nadpisuje zmian, w UI jest „przywróć wersję fabryczną". Nowa binarka przynosi nową wersję
   fabryczną, ale nie rusza flow zmienionego przez użytkownika — builder pokazuje wtedy
   „dostępna nowsza wersja fabryczna".
4. **Wybór flow w ustawieniach projektu.** Projekt ma dwa pola: „Flow wrzucania plików" i
   „Flow wyszukiwania", domyślnie para platformowa, do zmiany na dowolny inny flow. Pole „agent
   czatu" znika z projektu — agent odpowiadający jest częścią wybranego flow. Zostaje pole
   „Model projektu": używają go ci agenci we flow, którzy nie mają własnego modelu. Agent z
   ustawionym modelem zawsze używa swojego. Ta reguła jest opisana pod polem w ustawieniach
   projektu, razem z listą agentów wybranego flow i informacją, który z nich weźmie model
   projektu, a który ma własny. Instancja addona RAG dostaje te same pola.

### 4a. Co pokazało przejście przez GUI (Flow Builder, 2026-11-26)

- **Pętlę można wstawić samemu.** „Loop" jest w palecie, da się ją przeciągnąć na nowy flow i
  ustawić: flow-ciało (lista flow), warunek końca, maks. iteracji, iteracja podsumowująca.
  Nie jest zaszyta — ale ciało musi być osobnym flow, a warunek końca to wyrażenie CEL nad
  kluczami, których nikt nie widzi (`meta.harness_done`).
- **Blok „Agent" jest w palecie**, z gotowym wpisem dla każdego agenta.
- **Żadnego z bloków wyszukiwania RAG nie ma w palecie** (84 pozycje, zero z nich). Użytkownik
  nie zbuduje dziś własnego flow wyszukiwania.
- **Dziewięć bloków pokazuje surową nazwę typu** („rag_finalize", „vector", „reranker") i
  komunikat „ten typ bloku nie ma parametrów", choć część ma konfigurację widoczną tylko jako
  surowy JSON.
- **Panel kłamie o ustawieniach.** Blok odpowiedzi pokazuje puste pole „Model", bo model
  przychodzi ukrytymi kluczami (`model_meta_key`, `model_fallback`); `frequency_penalty` nie
  ma pola. Blok historii pokazuje „Maks. wiadomości", a faktycznie działają trzy inne limity.
- **Dane między blokami idą ukrytymi kluczami** (`rag_citations`, `rag_accumulated`,
  `rag_current_query`…), nie przez porty widoczne na płótnie.
- Nazwy bloków są pół po angielsku („LLM Call", „Trigger"), pół po polsku.

### 4b. Zasada odbioru

Każdy etap kończy się przejściem przez GUI, nie przez pliki JSON: oba flow budujemy od zera
z palety we Flow Builderze, klikając. Etap nie jest skończony, dopóki:
- każdy blok z §6 i §7 da się przeciągnąć z palety, ma polską nazwę i opis,
- każde ustawienie, od którego zależy wynik, ma pole w panelu (żadnych ukrytych kluczy
  konfiguracji i żadnych stałych w kodzie poza limitami bezpieczeństwa),
- to, co blok dostaje i co oddaje, widać w zakładce portów (fragmenty, fakty z grafu,
  bieżące pytanie, werdykt sędziego jako nazwane wejścia i wyjścia),
- flow zbudowany ręcznie daje te same odpowiedzi na złotym zestawie co fabryczny.

## 5. Agenci RAG

Seedowani, edytowalni jak każdy agent; nazwy zaczynają się od „RAG". Puste pole „model"
oznacza „model wskazany w projekcie", więc na telefonie nie trzeba trzymać drugiego modelu.

| Agent | Rola | Gdzie używany | Domyślny model |
|---|---|---|---|
| „RAG Odpowiedź” | Odpowiada wyłącznie z kontekstu, z cytowaniami; mówi „nie wiem", gdy brak danych | wyszukiwanie | z projektu |
| „RAG Sędzia” | Ocenia, czy zebrany kontekst wystarcza; podaje następne pod-pytanie | wyszukiwanie | z projektu |
| „RAG Pytanie” | Zamienia pytanie z rozmowy na samodzielne zapytanie; rozbija złożone | wyszukiwanie | z projektu |
| „RAG Weryfikator” | Sprawdza, czy każde zdanie odpowiedzi ma pokrycie w kontekście | wyszukiwanie (opcjonalnie) | z projektu |
| „RAG Kontekst fragmentu” | Pisze 1–2 zdania „skąd jest ten fragment" | wrzucanie | `rag-llm` |
| „RAG Graf — ekstrakcja” | Wyciąga encje i relacje z fragmentów | wrzucanie | `rag-llm` |
| „RAG Graf — konflikty” | Rozstrzyga sprzeczne fakty na podstawie dowodów | wrzucanie / harmonogram | `rag-llm` |
| „RAG Graf — scalanie encji” | Decyduje, czy dwie encje to ta sama rzecz | wrzucanie / harmonogram | `rag-llm` |
| „RAG Grafiki i wykresy” | Opisuje grafikę lub wykres i wyciąga z niego dane | wrzucanie | model z wizją |
| „RAG Streszczenie” | Streszcza plik (hierarchicznie) | wrzucanie | `rag-llm` |

Każdy agent RAG ma pole modelu jak każdy inny agent: puste = model projektu, wpisany model
lub alias wygrywa zawsze. Gdy serwer i telefon mają używać różnych modeli w tej samej roli,
w agencie ustawia się **alias** z modelem serwera jako celem i modelem telefonu jako
zapasowym (istniejący mechanizm aliasów, strategia „pierwszy dostępny") — agent i flow
zostają wspólne dla obu węzłów, bez osobnej logiki.

Projekt nie wskazuje już agenta czatu: kto chce innego odpowiadającego, podmienia agenta w
bloku „Odpowiedz" swojego flow. Pozostałe funkcje agentów w projekcie (generatory testów,
krytyk, dokumentalista) nie dotyczą RAG i zostają.

## 6. Flow 1: „RAG — wrzucanie dokumentu"

Kolejność bloków. „Ustawienia" to pola widoczne w builderze.

| # | Blok | Co dokładnie robi | Ustawienia |
|---|---|---|---|
| 1 | Wyzwalacz | Przyjmuje plik albo adres URL i metadane (dokument, źródło, ścieżka) | — |
| 2 | Rozpoznaj typ dokumentu | Po typie MIME i sygnaturze pliku kieruje na jedną gałąź | mapowanie typ → gałąź, limit rozmiaru |
| 3a | Tekst z Worda / Excela / PowerPointa | Wyciąga tekst, nagłówki i tabele bez modelu | arkusze/slajdy do pominięcia, limit wierszy |
| 3b | Tekst z pliku tekstowego lub kodu | Dekoduje plik; dla kodu zapamiętuje numery linii | kodowanie, lista rozszerzeń kodu |
| 3c | Pobierz stronę WWW (nowy) | Pobiera publiczny adres i wyciąga treść artykułu | limit znaków, tryb (statyczny / przeglądarka) |
| 3d | Tekst z PDF | Bierze warstwę tekstową; strony bez tekstu oznacza do OCR | próg „strona bez tekstu" |
| 3e | Strony na obrazy | Renderuje strony do odczytu przez model | DPI, limit stron |
| 3f | Odczytaj stronę modelem (OCR) | Zamienia obraz strony na markdown z tabelami HTML i wzorami | model, format tabel, limit tokenów |
| 3g | Opisz grafiki i wykresy | Agent „RAG Grafiki i wykresy” opisuje każdą grafikę i wyciąga dane wykresu do tabeli | agent, minimalny rozmiar grafiki, język opisu |
| 4 | Scal dokument | Składa wyniki gałęzi w jeden markdown w kolejności czytania | — |
| 5 | Podziel na fragmenty | Tnie po nagłówkach i akapitach; tabel nie rozcina; kod tnie po liniach | tryb (struktura / zdania / linie kodu), rozmiar, nakładka, rozmiar fragmentu-rodzica |
| 6 | Dodaj kontekst fragmentu | Dokleja prefiks: tytuł pliku i ścieżka nagłówków; opcjonalnie zdanie od agenta „RAG Kontekst fragmentu” | tryb (wyłączony / nagłówki / agent), agent |
| 7 | Policz wektory | Embeduje fragmenty | model, wymiary, rozmiar partii |
| 8 | Zbuduj indeks słów | Lematyzuje (polski, angielski) i liczy wektor rzadki do wyszukiwania po słowach | język, włącz/wyłącz |
| 9 | Zapisz w bazie wektorowej | Usuwa stare fragmenty dokumentu i zapisuje nowe, transakcyjnie | przestrzeń, metryka |
| 10 | Wyciągnij graf wiedzy | Agent „RAG Graf — ekstrakcja” wyciąga encje i relacje; zapis z pochodzeniem per dokument | agent, znaków na wywołanie, próg pewności faktu, włącz/wyłącz |
| 11 | Scal encje | Znajduje kandydatów na tę samą encję; agent „RAG Graf — scalanie encji” decyduje | agent, próg podobieństwa, limit par |
| 12 | Rozstrzygnij sprzeczne fakty | Wykrywa sprzeczności bez modelu; agent „RAG Graf — konflikty” rozstrzyga | agent, limit konfliktów na przebieg |
| 13 | Streść plik | Agent „RAG Streszczenie” pisze jedno streszczenie pliku | agent, limit długości, włącz/wyłącz |
| 14 | Wyjście | Raport: liczba fragmentów, encji, pominiętych stron i powód | — |

Bloki 10–13 biegną równolegle do 7–9 i nie blokują dostępności dokumentu w wyszukiwaniu.

## 7. Flow 2: „RAG — wyszukiwanie i odpowiedź"

| # | Blok | Co dokładnie robi | Ustawienia |
|---|---|---|---|
| 1 | Wyzwalacz | Przyjmuje pytanie, zakres (projekt/kolekcja) i rozmowę | — |
| 2 | Historia rozmowy | Dokłada poprzednie wiadomości | limit znaków, limit na wiadomość |
| 3 | Przygotuj pytanie | Agent „RAG Pytanie” robi z pytania samodzielne zapytanie | agent, tryb (wyłączony / przepisz / rozbij) |
| 4 | **Pętla wyszukiwania** | Powtarza bloki 4a–4h, aż sędzia uzna kontekst za wystarczający | maks. rund (1 = bez sędziego) |
| 4a | Policz wektor pytania | Embeduje bieżące zapytanie | model |
| 4b | Szukaj fragmentów | Wyszukiwanie po znaczeniu i po słowach, wyniki łączone | ile wyników z każdego kanału, fuzja (RRF / wagi), filtry |
| 4c | Szukaj w grafie | Znajduje encje z pytania, rozchodzi się po grafie, zwraca fakty i powiązane fragmenty | maks. encji, maks. faktów, głębokość, włącz/wyłącz |
| 4d | Ustaw wyniki modelem (reranking) | Model rerankujący ocenia parę pytanie–fragment i sortuje | model, ile zostawić, próg odcięcia |
| 4e | Rozszerz do fragmentu-rodzica | Zamienia trafiony mały fragment na jego większy fragment-rodzica | włącz/wyłącz, limit znaków |
| 4f | Zbierz kontekst | Dokłada wyniki rundy do zebranych, usuwa duplikaty, pilnuje limitu | maks. fragmentów, maks. znaków |
| 4g | Dodaj przegląd plików | Gdy pytanie jest przekrojowe: lista plików ze streszczeniami albo skrót wielu plików | maks. plików, długość skrótu, włącz/wyłącz |
| 4h | Sędzia wyszukiwania | Agent „RAG Sędzia” zwraca: wystarczy / szukaj dalej z takim pytaniem / potrzebny przegląd | agent, limit długości pod-pytania |
| 5 | Ułóż kontekst | Numeruje fragmenty, dodaje nazwy plików, oddziela dane od poleceń | format cytowań, czy dołączać obrazy stron |
| 6 | Odpowiedz | Agent „RAG Odpowiedź” pisze odpowiedź strumieniowo | agent, limit tokenów, temperatura |
| 7 | Sprawdź odpowiedź | Agent „RAG Weryfikator”; przy braku pokrycia odpowiedź jest poprawiana albo zamieniana na „nie wiem" | agent, włącz/wyłącz (domyślnie wyłączony) |
| 8 | Wyjście | Strumień tekstu i lista źródeł | tryb (strumień / JSON z cytatami) |

Zmiany względem dziś: `rag_query_seed` znika (robi to pętla), `rag_judge` łączy się z
wywołaniem sędziego w jeden blok, `rag_finalize` staje się „Ułóż kontekst". Każdy blok
dostaje wpis w katalogu z opisem i ustawieniami, a stałe z Rust stają się ich wartościami
domyślnymi.

## 8. Modele

| Zadanie | Dziś | Kandydaci | Uwaga |
|---|---|---|---|
| Embeddingi | jina-v5-small (CC BY-NC 4.0 — niekomercyjna, potwierdzone na karcie) | patrz §8a | zmiana modelu = ponowne zindeksowanie |
| Reranker | jina-reranker-v3 (CC BY-NC 4.0; wyłączony w praktyce) | patrz §8b | Najpierw naprawić sam blok |
| OCR stron (`rag-parse`) | brak | PaddleOCR-VL-1.6 (0,9B, Apache-2.0, są GGUF i MLX), OvisOCR3 (0,8B, Apache-2.0) | Oba ~96–97 pkt OmniDocBench; brak pomiarów polskich znaków dla wersji 2026 — test własny obowiązkowy |
| Grafiki i wykresy | brak | Gemma 4 E4B (już wdrożona, ma wizję), Qwen3.5 4B/9B | Indeksujemy opis + tabelę danych, zachowujemy wycinek obrazu |
| Odpowiedź | Bielik Minitron | Gemma 4 E4B, Bielik 11B v3.1 | Wynik dzisiejszych testów |
| Sędzia | ten sam model co odpowiedź | bez zmiany — patrz §8c | Decyzja właściciela: nie mnożymy modeli |

### 8a. Embeddingi: Nemotron a modele polskie

| Model | Parametry | Wymiary | Licencja | Polski (PIRB) | Rozmiar 4-bit |
|---|---|---|---|---|---|
| Nemotron 3.5 Embed 8B (tekst + obraz, 20.10.2026) | 8,4 mld | 4096 | OpenMDW-1.1, komercyjna | brak pomiaru | ok. 5 GB |
| Nemotron 3.5 Embed 1B (tekst + obraz) | 1,55 mld | 2048 | OpenMDW-1.1 | brak pomiaru | ok. 1 GB |
| Nemotron 3 Embed 1B (sam tekst, 16.07.2026) | 1,14 mld | 2048 | OpenMDW-1.1 | brak pomiaru | 749 MB |
| PolDense-1B | 1 mld | 1792 | Gemma | 64,1 | — |
| PolDense-400M | 0,4 mld | 1024 | Gemma | 63,2 | — |
| PolDense-150M | 0,15 mld | 768 | niesprawdzona | 61,1 | — |
| PolDense-68M | 68 mln | 512 | Gemma | 59,0 | ok. 70 MB |
| EmbeddingGemma-300M | 0,3 mld | 768 | Gemma | 55,2 | oficjalne wersje mobilne |

- Najnowszy Nemotron to rodzina 3.5 Embed; do samego tekstu właściwy jest Nemotron 3 Embed 1B.
- **Dla Nemotrona nie ma żadnego pomiaru po polsku**, a polski nie jest wśród 34 języków, na
  których NVIDIA go oceniała. Jego wynik wielojęzyczny (71,0 MMTEB) to pomiar własny NVIDII.
- Modele polskie są mniejsze: PolDense-400M ok. 3 razy, PolDense-68M ok. 17 razy od
  Nemotrona 1B.
- Wersje GGUF Nemotrona są społecznościowe, a obsługa jego dwukierunkowej uwagi w llama.cpp
  nie jest potwierdzona — wektory trzeba porównać z wynikiem referencyjnym przed użyciem.
- **Jeden indeks = jeden embedder.** Projekt synchronizowany między serwerem a telefonem
  przenosi wektory tylko wtedy, gdy oba węzły mają ten sam model; inaczej telefon indeksuje
  od nowa. To przemawia za modelem, który uciągnie telefon.

Uzupełnienie z żywej tabeli PIRB (stan 23.11.2026):
- Poprzednik Nemotrona tej samej wielkości, llama-nemotron-embed-1b-v2, ma 58,2 — mniej niż
  PolDense-68M (59,0), który jest 18 razy mniejszy. Nemotron 3 Embed 1B nie jest na liście.
- EuroDense-435M (9 języków, w tym polski i angielski): 61,2 po polsku i 59,2 po angielsku
  (pomiar autorów). PolDense jest strojony pod polski i nie ma podanego wyniku angielskiego.
- Bez licencji Gemma: snowflake-arctic-embed-l-v2.0 (Apache-2.0, 59,2) i pplx-embed-v1-0.6b
  (MIT, 59,1).
- **Bielik nie wydał gęstego embeddera.** Wydał Bielik-SPLADE (24.11.2026; 82M i 50M, tylko
  polski, licencja Gemma) — model wektorów rzadkich, czyli dokładnie to, czego potrzebuje blok
  „Zbuduj indeks słów". Kandydat na ten blok zamiast klasycznego BM25 z lematyzacją.

Licencja Gemma (PolDense, EuroDense, Bielik-SPLADE, polskie rerankery) pozwala na użycie
komercyjne, ale z warunkami: przekazanie ograniczeń użycia dalej, plik NOTICE, polityka
zakazanych zastosowań, a Google może ograniczyć użycie naruszające warunki. Do oceny prawnej.

Decyzja przez pomiar w etapie 0, jeden model dla serwera i telefonu: Nemotron 3 Embed 1B,
PolDense-400M, PolDense-150M, EuroDense-435M — po polsku i po angielsku, także po kwantyzacji.
Model jest ustawieniem bloku „Policz wektory", więc wybór nie blokuje reszty planu.

### 8a-bis. Bielik-SPLADE jako indeks słów (karta modelu sprawdzona 26.11.2026)

- Model wektorów rzadkich dla polskiego: tekst → ważony zbiór słów ze słownika 50 001 pozycji,
  średnio 379 niezerowych na fragment i 123 na pytanie. Limit 512 tokenów, bez prefiksów.
- Wynik (pomiar autorów, 32 publiczne zadania PIRB): 82M — 55,0; 50M — 53,8; wariant
  „static" (pytanie kodowane tabelą, bez sieci) — 52,4; klasyczny BM25 — 40,3.
- Szybkość: 3,7 ms na pytanie na CPU w wersji ONNX int8 (pomiar autorów); wariant „static"
  nie uruchamia modelu przy pytaniu wcale — dobre dla telefonu.
- Pasuje do naszego backendu bez zmian formatu: wektor rzadki to u nas `{indices, values}`,
  a wyszukiwanie hybrydowe z fuzją już istnieje.
- Do zrobienia: silnik liczący wektory rzadkie (ONNX), blok „Zbuduj indeks słów", zapis
  wektora rzadkiego w bloku zapisu (dziś zawsze pusty), przestrzeń tworzona z obsługą
  wektorów rzadkich — istniejące projekty wymagają ponownego zindeksowania.
- Ograniczenia: tylko polski (dla tekstów angielskich potrzebny drugi kanał albo sam embedder),
  fragment dłuższy niż 512 tokenów jest ucinany, licencja Gemma.

### 8b. Reranker

| Model | Parametry | Licencja | Polski (PIRB, reranking) |
|---|---|---|---|
| polish-reranker-roberta-v3 (tylko polski, kontekst 8k) | 443 mln | Gemma | 65,2 |
| polish-reranker-bge-v2 | 568 mln | Gemma | 63,6 |
| jina-reranker-v3.5 | 597 mln | niekomercyjna | 62,9 |
| llama-nemotron-rerank-1b-v2 | 1,24 mld | OpenMDW-1.1 | 62,6 |
| bge-reranker-v2-m3 (wielojęzyczny) | 568 mln | Apache-2.0 | 61,7 |
| Qwen3-Reranker-0.6B | 596 mln | Apache-2.0 | 53,2 |

Kandydaci do pomiaru: polish-reranker-roberta-v3 (najlepszy po polsku, do sprawdzenia na
tekstach angielskich) i bge-reranker-v2-m3 (czysta licencja, wielojęzyczny).

### 8c. Modele decyzyjne: basal i Bielik-One

**Decyzja właściciela (26.11.2026): sędzia używa tego samego modelu, który udziela odpowiedzi.**
Osobnego modelu sędziego nie wprowadzamy, bo każdy dodatkowy model to problem na telefonie.
Agent „RAG Sędzia” ma więc puste pole modelu i bierze model projektu. Poniższe to notatka na
później, poza zakresem etapów 0–5; ze złotego zestawu wypada pomiar basal.

Wniosek dla całego planu: na telefonie rezydują model odpowiedzi, embedder i reranker;
indeks słów (Bielik-SPLADE) w wariancie „static" nie dokłada modelu przy pytaniu.

basal (autor: Remek / rkinas, Apache-2.0, polski i angielski) to modele „decyzji typowanych":
LLM dostrojony tak, by w jednym przejściu, bez generowania tekstu, zwrócić skalibrowane
prawdopodobieństwa dla podanych opcji (tak/nie, wybór, ocena, wybór narzędzia). Rozmiary:
basal-omni-pico 0,75 mld, basal-2.0-mini 1,6 mld, 4.5B, max 11 mld; są wersje GGUF i MLX.
Bielik-One (SpeakLeash, 4B/7B/11B, Apache-2.0) to ten sam rodzaj modelu.

- **Jako reranker — nie.** Działa, ale słabo jak na rozmiar: basal-2.0-mini (1,6 mld) 61,2,
  basal-2.0-max (11 mld) 68,7, a polish-reranker-roberta-v3 (0,44 mld) 68,9 w tym samym teście.
- **Jako sędzia — pasuje do zadania, ale sam z siebie nie przyspiesza.** Pytanie „czy kontekst
  wystarcza" to decyzja tak/nie z pewnością, więc model decyzyjny daje skalibrowany wynik
  zamiast JSON-u do parsowania. Czas sędziego to jednak prawie w całości wczytanie promptu:
  w pomiarze 1942 tokeny promptu i 9 tokenów odpowiedzi (ok. 2 s wobec 0,1 s). Brak
  generowania oszczędza więc ułamek sekundy. Zysk czasowy da dopiero mały model decyzyjny
  (basal-omni-pico 0,75 mld), bo szybciej wczytuje prompt.
- Ograniczenie: model decyzyjny nie napisze następnego pod-pytania. Blok „Sędzia wyszukiwania"
  dostaje więc dwa ustawienia: model decyzji (wystarczy / nie) i agenta, który formułuje
  pod-pytanie tylko wtedy, gdy decyzja brzmi „nie".
- Co naprawdę skraca sędziego (ustawienia bloków, do zmierzenia w etapie 5):
  mniejszy kontekst dla sędziego (tylko fragmenty po rerankingu, przycięte), mały model o
  szybkim wczytywaniu, oraz wspólny początek promptu sędziego i odpowiedzi (najpierw fragmenty,
  potem polecenie), żeby ten sam model nie wczytywał tych samych fragmentów dwa razy —
  wymaga pamięci podręcznej promptu w silniku, do sprawdzenia.
- Skuteczność w roli sędziego nie ma niezależnego pomiaru (autorzy podają własny benchmark) —
  sprawdzamy na złotym zestawie, zwłaszcza basal-omni-pico i 2.0-mini pod telefon.

Wyszukiwania po obrazach stron (rodzina ColPali) nie budujemy teraz: po rerankingu ścieżka
tekstowa wypada nie gorzej, a indeks obrazów to 0,2–6 MB na stronę.

## 9. Pomiar

- Złoty zestaw: 40–50 pytań po polsku na dokumentach testowych, z oczekiwaną odpowiedzią i
  wskazanym fragmentem źródłowym; w tym pytania wieloskokowe, o tabele, o wykresy i pułapki
  bez odpowiedzi w dokumentach.
- Metryki osobno: trafność wyszukiwania (recall@k) i jakość odpowiedzi (wierność, odmowa na
  pułapkach).
- Każdy etap z §10 kończy się przebiegiem zestawu i porównaniem z poprzednim.

## 10. Etapy

| Etap | Zakres | Efekt dla użytkownika |
|---|---|---|
| 0 | Złoty zestaw i skrypt pomiaru; pomiar stanu obecnego | Punkt odniesienia |
| 1 | Wszystkie bloki RAG w katalogu: nazwy, opisy, ustawienia zamiast stałych; bez zmiany zachowania | Flow da się przeczytać i zrozumieć |
| 2 | Agent w bloku modelu; seed agentów RAG; prompty z flow i z Rust przeniesione do agentów | Prompty i modele edytowalne w Agentach |
| 3 | Pętla z ciałem w tym samym flow; dwa flow fabryczne z przywracaniem; wybór flow per projekt/addon | Dwa edytowalne flow |
| 4 | Projekty bez obejść: kod, URL, narzędzie agenta i streszczenia przez flow; scalanie encji i konflikty z addona RAG jako bloki rdzenia; graf domyślnie włączony | Jedna ścieżka dla wszystkich |
| 5 | Jakość: prawdziwy reranker, chunking po strukturze z rodzicem, wyszukiwanie po słowach, kontekst fragmentu, model OCR i opis grafik | Mierzalnie lepsze odpowiedzi |
| 6 | Notes na wspólnych blokach (patrz §10a) | Notatki korzystają z tych samych ustawień i ulepszeń |

Etapy 1–3 nie zmieniają jakości odpowiedzi, tylko przejrzystość i sterowalność; etap 5 można
zacząć równolegle po etapie 1.

TentaVision i Code Studio są poza zakresem: to inne zadania (obraz z kamer, indeks kodu).

### 10-stan. Stan wdrożenia (2026-11-26)

- **Etap 1 — zrobiony.** Dziewięć bloków RAG jest w palecie z polską nazwą, opisem i polami
  ustawień; limity, które były stałymi w kodzie, czyta się z ustawień bloku (wartości domyślne
  bez zmian). Bloki „Model LLM" i „Historia rozmowy" pokazują ustawienia, których faktycznie
  używają. Sprawdzone w Flow Builderze na obu flow wyszukiwania.
- **Etap 2 — zrobiony dla wyszukiwania.** Sędzia i odpowiedź to bloki „Agent" z agentami
  „RAG Sędzia" i „RAG Odpowiedź" (prompt, model, temperatura i limit tokenów w agencie; pusty
  model = model projektu). Agenci działają przez flow „RAG — wywołanie agenta" (jedno wywołanie
  modelu, bez historii, narzędzi i wpisu przebiegu). Blok „Werdykt sędziego" kończy pętlę, gdy
  sędzia powtarza pod-pytanie. Pozostali agenci z §5 dochodzą razem ze swoimi blokami (etap 5).
- Zmierzone: Bielik Minitron bywa gadatliwy jako sędzia (dopisuje tekst po JSON-ie do limitu
  96 tokenów, ok. 0,9 s); werdykt jest czytany poprawnie. Gemma 4 E4B kończy po 5 tokenach.
- **Etap 3 — zrobiony (2026-11-27).**
  - Są dwa flow zamiast trzech: pętla wyszukiwania jest ramką w „RAG — wyszukiwanie i
    odpowiedź" (blok startu rundy ma pole „Maks. rund wyszukiwania", blok „Werdykt sędziego"
    kończy pętlę). Osobne flow rundy zostało wycofane. Silnik w trybie strumieniowym wykonuje
    ramkę stojącą przed blokiem, który strumieniuje odpowiedź.
  - Oba flow są **fabryczne**, nie systemowe: można je edytować, start platformy nie nadpisuje
    zmian, a wersję fabryczną przywraca się jednym przyciskiem. Flow nieruszone przez nikogo
    dostaje nową wersję fabryczną automatycznie.
  - Ustawienia projektu mają kartę „RAG projektu": flow wrzucania plików, flow wyszukiwania i
    „Model projektu" (kolejność: model agenta → model projektu → alias z flow `rag-llm`).
    Pole „agent czatu" zniknęło — agenci czatu są blokami we flow wyszukiwania.
  - Bloki RAG mają nazwy i opisy w pięciu językach.
- **Graf wiedzy przy wrzucaniu — przebudowany (2026-11-27).**
  - Ekstrakcja idzie w dwóch krokach, każdy jest agentem: „RAG Ekstraktor encji" wypisuje
    encje fragmentu, „RAG Ekstraktor grafu" łączy je relacjami, mając tę listę przed sobą
    (wzór: HippoRAG / MemGraphRAG). Puste pole agenta encji = jeden krok.
  - Blok zapisuje **wzmianki** (fragment → encja), więc encja bez faktu nie ginie: kolejny
    dokument łączy się z wcześniejszym bez czytania go ponownie, a wyszukiwanie dochodzi od
    encji do fragmentów (ustawienia „fragmentów na rundę" i „maks. fragmentów" w bloku faktów).
  - **Próg częstości**: relacja wypowiedziana raz jest zapisana jako oczekująca i wchodzi do
    użycia, gdy powtórzy się w innym fragmencie lub dokumencie (ustawienia: próg, liczenie z
    typami encji). Widok „Graf" w wiedzy projektu pokazuje encje, relacje i liczbę oczekujących.
  - W dwóch krokach relacja z końcem spoza listy encji jest pomijana (ustawienie bloku) —
    tak z grafu wypadają rzeczy pospolite.
  - Zmierzone na jednym dokumencie (12 fragmentów): Gemma 4 E4B — 59 faktów w użyciu, 11
    oczekujących, 0 nieczytelnych odpowiedzi, ok. 60 s. Gemma 4 12B (4-bit) — 21 faktów, 3 z 12
    odpowiedzi nieczytelne (model gubi klucze JSON, tak samo w referencyjnym mlx w Pythonie).
    Bielik do grafu się nie nadaje.
  - Czat: blok faktów loguje, ile dokłada (`graph facts added to the context`); w pomiarze
    jedno z dwóch pytań dostało 12 faktów i 2 fragmenty, drugie nic.
- **Konflikty w grafie (MemGraphRAG, 2026-11-27).** Nowy blok „Konflikty w grafie wiedzy" po
  ekstrakcji, z dwoma agentami jak w artykule (arXiv 2606.00610) i jego repozytorium:
  - kandydaci bez modelu: fakty o tym samym źródle i relacji, ale różnych celach;
  - „RAG Wykrywacz konfliktów" ocenia grupę (relacja jedno- czy wielowartościowa; konflikt
    wzajemny / czasowy / ziarnistości / duplikat / brak) i ma być zachowawczy — dalej idzie
    tylko twardy konflikt z pewnością od progu (ustawienie, domyślnie 0,85);
  - „RAG Arbiter konfliktów" dostaje sprzeczne fakty z fragmentami dokumentów, z których
    pochodzą, i każdy zostawia, odrzuca albo doprecyzowuje (czas, poziom szczegółowości);
  - oceniona grupa nie jest oceniana ponownie, dopóki nie dojdzie do niej nowy fakt.
  Różnice wobec artykułu: sprawdzamy grupę jednym wywołaniem (oni — każdy fakt osobno), nie
  mamy listy relacji odwracalnych („ojciec") i nie rozbijamy dużych skupisk na składowe.
- **Równoległe gałęzie.** Wrzucanie: graf (ekstrakcja → konflikty) biegnie obok wektorów
  (embedding → zapis). Wyszukiwanie: od wektora pytania ruszają razem gałąź fragmentów i gałąź
  grafu, a „Zbierz kontekst" łączy oba wyniki. Blok grafu nie widzi już wyników wektorowych,
  więc odpadło wzmocnienie encji potwierdzonych we fragmentach; zostało ważenie rzadkością.
- **Sprawdzanie faktu względem fragmentu** (agent „RAG Weryfikator faktów", ustawienie bloku
  ekstrakcji) jest domyślnie wyłączone: nie ma go w artykule, a na Gemma 4 E4B z 59 faktów
  zostawiło 32, odrzucając prawdziwe (dokument pisze punktami bez podmiotu w zdaniu).
- **Wektory faktów.** Blok „Wektory faktów grafu" (koniec gałęzi grafu przy wrzucaniu) zapisuje
  każdy fakt w użyciu jako zdanie „źródło relacja cel" w przestrzeni wektorowej `facts`.
  W wyszukiwaniu „Encje z pytania (graf)" stoi za „Embeddings": wektorem pytania znajduje
  najbliższe fakty, ich encje startują przejście po grafie, a same fakty idą do kontekstu jako
  pierwsze. Zniknęło dopasowywanie odmienionych słów (łata sprzed wektorów); dokładna nazwa
  encji z pytania nadal jest punktem startu. Wektor faktu usuniętego z grafu kasuje pierwsze
  wyszukiwanie, które na niego trafi.
- **Wynik flow.** Blok „Wynik flow" wskazuje, wyjście którego bloku jest odpowiedzią flow;
  we flow wrzucania stoi za zapisem wektorów, więc wynik nie zależy już od długości ani
  kolejności gałęzi.
- Otwarte: etap 0 (zbiór pytań i pomiar), 4 (scalanie encji), 5, 6; hub głównego tematu
  dokumentu w grafie; fragmenty dopasowane wektorowo jako punkty startu przejścia po grafie
  (w artykule startują też od nich).

### 10a. Notes

Notes ma własną, równoległą kopię RAG w kodzie addona: dzieli notatkę na fragmenty (stałe
2048 znaków), liczy wektory, wyciąga encje modelem, scala duplikaty encji, buduje graf
`notes_kg`, szuka po wektorach i po grafie z fuzją RRF i generuje odpowiedź. Wszystko na
stałych w kodzie, z własnymi promptami i aliasami `notes-llm` / `notes-embeddings`.

Powinien działać na tych samych blokach: te same kroki, a każde ulepszenie RAG (reranker,
chunking, wyszukiwanie po słowach) trzeba by inaczej robić drugi raz. Trzy rzeczy są w Notes
swoiste i muszą zostać obsłużone ustawieniami bloków, nie osobnym kodem:
- **uprawnienia per notatka** — blok „Szukaj fragmentów" musi przyjąć listę dozwolonych
  dokumentów jako filtr przed rankingiem,
- **powiązania między notatkami** (podobieństwo + wspólne encje) — osobny blok po zapisie,
- **kolejka analizy z opóźnieniem po zapisie** — zostaje w addonie jako wyzwalacz flow.

## 11. Decyzje właściciela

1. **Graf zawsze włączony** podnosi koszt wrzucania: jedno wywołanie modelu na ok. 6 tys.
   znaków dokumentu plus scalanie i konflikty. Proponowane: domyślnie włączony, z
   przełącznikiem w bloku i widocznym licznikiem wywołań.
2. **Model embeddingów**: obecny i obecny reranker mają licencję niekomercyjną. Wybór
   następcy przez pomiar (§8a); wymiana oznacza ponowne zindeksowanie wszystkich projektów.
3. Rozstrzygnięte: **jeden embedder wspólny dla serwera i telefonu**, nie większy niż
   Nemotron 3 Embed 1B. Wybór modelu przez pomiar na złotym zestawie (§8a).

## 12. Źródła

- Chunking: arxiv.org/html/2603.06976, arxiv.org/abs/2410.13070
- Kontekst fragmentu: anthropic.com/engineering/contextual-retrieval, arxiv.org/abs/2504.19754
- Polski benchmark PIRB i embeddery: arxiv.org/html/2609.12913v2, arxiv.org/html/2402.13350v2
- Reranking i wyszukiwanie po obrazach (ViDoRe V3): arxiv.org/html/2601.08620v2
- Rerankery: jina.ai/news/jina-reranker-v3-0-6b-listwise-reranker-for-sota-multilingual-retrieval
- Wyszukiwanie agentowe a stały potok: arxiv.org/html/2601.07711v2
- Grafy: arxiv.org/html/2502.14802 (HippoRAG 2), arxiv.org/abs/2502.11371
- Małe modele a mylący kontekst: aclanthology.org/2026.aacl-long.153
- Parsowanie dokumentów: github.com/opendatalab/OmniDocBench, arxiv.org/html/2607.02956 (MORE, polski)

Liczby oznaczone w researchu jako pomiar własny dostawcy (Anthropic, Jina) nie były
niezależnie potwierdzone. Nie zweryfikowano: licencji PolDense-150M, wyników polskich dla
modeli OCR z 2026 r. i dla Nemotrona, formatów GGUF/MLX dla OvisOCR3, poprawności wektorów
Nemotrona w llama.cpp.
- Embeddingi NVIDIA: huggingface.co/nvidia/Nemotron-3.5-Embed-1B-BF16,
  huggingface.co/nvidia/Nemotron-3-Embed-1B-BF16
