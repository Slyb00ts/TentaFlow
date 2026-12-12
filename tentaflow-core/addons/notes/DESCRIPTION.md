# Notatki

Notatki to addon do szybkiego notowania z lokalna analiza tresci. Obszar
roboczy na pelnym ekranie: pasek boczny z widokami, folderami, tagami
i lista notatek, karty notatek w srodku, panel kontekstu po prawej. Tresc
to markdown w polu tekstowym z autozapisem. Cala tresc zostaje na wlasnej
infrastrukturze.

## Obszar roboczy

- **Karty** - kazda otwarta notatka ma karte; obok stale sa karty Szukaj
  i Graf. Karty, aktywna karta, szerokosci i stan paneli zapamietuje
  przegladarka (bez tresci notatek), wiec przeladowanie wraca do tej samej
  notatki. Klawisze strzalek, Home/End i Enter przelaczaja karty.
- **Pasek boczny** - widoki Wszystkie / Przypiete / Moje / Udostepnione mi /
  Kosz z licznikami, drzewo folderow, lista tagow i lista notatek z filtrem
  i sortowaniem (ostatnio zmienione, utworzone, tytul). Lista moze stac pod
  nawigacja albo obok niej. Wybor widoku, folderu, tagu, filtr i sortowanie
  dzialaja lokalnie w przegladarce, bez zapytania do serwera.
- **Lista per uzytkownik** - kazdy widzi notatki, ktore moze czytac, plus
  wlasne notatki w koszu. Zmiany (wlasne, innych osob, z innych wezlow)
  dochodza do otwartych kart bez przeladowania; ponowne otwarcie dostaje
  tylko brakujace zmiany. Notatka, do ktorej odebrano dostep, znika z listy.
- **Panel kontekstu** - powiazania wychodzace i przychodzace (wiki-linki),
  spis tresci z naglowkow markdownu, wlasciwosci (wlasciciel, zakres,
  folder, tagi) oraz automatyczne powiazania z analizy.
- **Zapis** - autozapis 300 ms po ostatnim znaku i przy utracie fokusu;
  `Ctrl/Cmd+S` zapisuje od razu. Oczekujacy zapis wychodzi przed kazdym
  przelaczeniem notatki, przy zamknieciu panelu i ukryciu strony. Jesli ktos
  inny zapisal notatke od jej otwarcia, edytor pyta: nadpisz, wczytaj albo
  zachowaj moja wersje jako kopie.
- **Tryby** - karta Szukaj (Slowa albo Znaczenie), karta Graf, tryb skupienia
  (chowa panele, Escape wraca). Skroty: `Ctrl/Cmd+\` pasek boczny,
  `Ctrl/Cmd+Shift+\` panel kontekstu.

## Foldery i kosz

- Drzewo folderow per wlasciciel; w folderze leza tylko jego notatki
  (cudze sa w widoku Udostepnione mi). Nowy folder, podfolder, zmiana nazwy,
  przeniesienie (odmowa, gdy cel lezy wewnatrz przenoszonego folderu),
  przeniesienie notatki. Usuniecie folderu przenosi go razem z podfolderami
  i notatkami do kosza.
- Do kosza przenosi tylko wlasciciel, po potwierdzeniu. Notatka w koszu
  znika u odbiorcow udostepnienia. Przywrocenie przywraca tez foldery na jej
  sciezce. Kosz czysci sie sam po 30 dniach; "Usun trwale" i "Oproznij kosz"
  (zadanie w tle z postepem) zostawiaja pusty nagrobek notatki zamiast
  tresci.

## Tagi

Tag to `#tag` w tresci albo tag jawny dodany przyciskiem (`props_json`).
Lista tagow i liczniki liczy przegladarka z listy notatek; tag bez notatek
znika. Zmiana nazwy (do istniejacego tagu = scalenie) i usuniecie tagu to
zadania w tle z postepem: przepisuja `#tag` w tresci i tagi jawne notatek
uzytkownika jako wlasciciela.

## Wiki-linki

`[[Tytul]]`, `[[Tytul#Naglowek]]`, `[[Tytul|etykieta]]` (poza blokami kodu).
Cel jest rozwiazywany osobno dla kazdego czytelnika: tylko notatki, ktore
moze czytac, najpierw wlasne, potem najnowsze. Link do notatki niewidocznej
wyglada jak link do nieistniejacej; klikniecie takiego linku tworzy nowa
notatke z tym tytulem. Dawny tytul zostaje aliasem, wiec stare linki dzialaja
po zmianie tytulu. W polu tekstowym linki nie sa klikalne - otwiera sie je
z panelu kontekstu, w nowej karcie.

## Wyszukiwanie

- **Slowa (pelnotekstowe)** - SQLite FTS5 po tytule, tresci i tagach; dopasowanie
  po poczatku slowa ("umow" znajduje "umowa", "umowy"), bez znakow
  diakrytycznych, takze `l` dla `ł` ("lodz" znajduje "Łódź"). Do 50 wynikow
  z wyroznionym fragmentem, tylko notatki z prawem odczytu, bez kosza.
- **Znaczenie** - wyszukiwanie hybrydowe: embeddingi zapytania (k-NN po
  chunkach) + wedrowka po grafie encji, fuzja RRF, kazdy kandydat przechodzi
  ACL przed rankingiem. Nad wynikami streamowana synteza LLM (alias
  `notes-llm`) z chipami zrodel; bez podpietych aliasow - fallback tekstowy.
- **Paleta** `Ctrl/Cmd+K` - notatki, foldery i tagi z lokalnej listy od razu,
  komendy (nowa notatka, Szukaj, Graf, panele, tryb skupienia), a nizej
  wyniki wyszukiwania pelnotekstowego z serwera.

## Dane

- `notes` - notatka (markdown, pochodzenie `typed` / `dictated`), folder,
  przypiecie, tagi jawne, kosz (`deleted_at`) i nagrobek (`purged_at`).
  Kazde pole ma stempel ostatniego zapisu (czas + wezel), wiec wezly
  zbiegaja sie niezaleznie od kolejnosci zapisow.
- `folders`, `note_title_aliases`, `note_purges` - drzewo folderow, dawne
  tytuly, zadania trwalego usuniecia.
- `note_shares` - zakresy dostepu: prywatna, udostepniona uzytkownikowi,
  grupie albo calej organizacji (odczyt / edycja). Kazda sciezka odczytu
  i zapisu przechodzi przez ten ACL.
- Tabele lokalne wezla (`[[local_table]]`, nie replikowane, kazdy wezel
  liczy je sam): indeks tagow `note_tags`, `note_wikilinks`, FTS
  (`note_fts`, `note_fts_keys`), zegar i dziennik rozsylki zmian do list,
  szkice nowych notatek, id wezla.
- `entities`, `note_entities`, `note_links`, `entity_merge_log` - auto-graf
  powiazan; `analysis_queue`, `merge_suggestions`, `note_chunks`,
  `vector_outbox` - stan pipeline'u analizy.

## Auto-graf powiazan

Po zapisie notatka trafia do `analysis_queue` (debounce 3 s - pisanie nigdy
nie czeka na model). Kolejke oproznia wylacznie tick uslugi addonu; klikniecie
w panelu nigdy nie uruchamia analizy:

- tnie tresc na chunki (~512 tokenow, overlap) i embeduje je do przestrzeni
  wektorowej `notes` (alias `notes-embeddings`),
- ekstrahuje encje (person / company / project / topic) LLM-em przez alias
  `notes-llm` (wymuszony JSON, grounding w tekscie zrodlowym),
- laczy notatki: `similar` (k-NN po chunkach, prog 0.55) i `entity`
  (wspolne encje kanoniczne) w `note_links`,
- usuwa nieaktualne wektory przez trwaly `vector_outbox` (takze dla notatek
  w koszu),
- scala duplikaty encji: podobienstwo nazw >= 0.95 przy tym samym typie
  auto-merge (odwracalny przez `entity_merge_log`), pasmo 0.80-0.95 to otwarta
  sugestia w `merge_suggestions` (Scal / Odrzuc, scalenie mozna cofnac).

Karta Graf rysuje interaktywny graf notatek i encji z filtrami zakresu,
typow, progu wagi i glebokosci; "Otworz notatke" otwiera ja w karcie.

## Dyktowanie

Mikrofon w edytorze wlacza dyktowanie aktywnej notatki (licznik czasu,
Pauza / Wznow, "Zakoncz i zapisz"). Kazda wypowiedz (VAD) trafia do
`stt_transcribe` z modelem z aliasu `notes-stt` (walidacja przed kazdym
wywolaniem). Najnowszy segment wisi jako linia "partial", poprzedni jest
dopisywany do tresci (pochodzenie `dictated`). Komendy glosowe na koncu
segmentu: "nowa linia", "nowy akapit", "zakoncz dyktowanie". Bez aliasu
przycisk jest wylaczony; przejscie do innej notatki lub karty konczy
dyktowanie jak "Zakoncz i zapisz".

## Udostepnianie

Okno "Udostepnij notatke" (tylko wlasciciel): wyszukiwarka osob i grup,
poziom dostepu Odczyt / Edycja per wpis, przelacznik "cala organizacja -
tylko odczyt". Podmioty sa sprawdzane w katalogu; kazdy udzial zapisuje sie
jako stemplowany wpis, a cofniecie jako nagrobek, wiec rownolegla zmiana na
innym wezle nie wskrzesza cofnietego dostepu. Odbiorca widzi notatke od razu,
bez przyjmowania.

## Bloki flow i narzedzia LLM

`blocks.json` rejestruje bloki `notes.search`, `notes.create`, `notes.append`
i `notes.get_related` (FlowEnvelope, payload Json). Te same handlery sa
narzedziami LLM: `search_notes` (wyniki znaczeniowe i slowne laczone RRF,
zakresy all / mine / shared / group / org), `create_note` (tagi
jawne, notatka w katalogu glownym), `append_note` (dopisanie do najnowszej
tresci, nigdy nie nadpisuje cudzego zapisu), `get_related_notes`. Kazda
sciezka dziala w kontekscie uzytkownika wykonujacego flow i przechodzi przez
ACL.
