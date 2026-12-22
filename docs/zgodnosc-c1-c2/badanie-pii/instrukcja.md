# Badanie PII dla TentaFlow

Pakiet zawiera kod pomiaru dla Python 3.12, syntetyczne przykłady własne, wyniki lokalnej detekcji i odpowiedzi modeli. Nie zawiera danych klientów ani wag. Nie używać filtrów badawczych jako bramki wydającej zgody na wysyłkę. Są dopasowane do ćwiczeń. Skrypty nie uruchamiają TentaFlow.

## Powtórzenie obliczeń bez pobierania modeli

Pracuj w rozpakowanej kopii. Uruchomione ponownie skrypty zapisują tabele pod tymi samymi nazwami. Wymagane są Python 3.12 i curl. Do odtworzenia klasyfikacji IBM, testów identyfikatorów oraz syntetycznej próby schematu wystarczy Python. Inne skrypty korzystają również z dwóch zbiorów publicznych, które `prepare.py` pobiera z przypiętych źródeł i weryfikuje sumami kontrolnymi. Programy sprawdzające oczekują aktywnych asercji. Uruchamiaj je bez `-O`.

```bash
python3.12 prepare.py
python3.12 prepare.py --verify-only
python3.12 foreign.py
python3.12 mixed.py
python3.12 score.py
python3.12 audit.py
python3.12 fidelity.py
python3.12 shadow.py
python3.12 compare.py
python3.12 transfer.py
python3.12 field_rules.py
python3.12 structured.py
python3.12 marker_scores.py
python3.12 ibm.py
python3.12 crosscheck.py
```

`runs` zawiera wyniki rzeczywistych przebiegów, aby ponowne liczenie nie wymagało GPU. Współrzędne oznaczają półotwarte zakresy znaków Unicode `[start, end)` liczone od zera, bez normalizacji tekstu źródłowego. W typowych plikach detektorów każdy wiersz to identyfikator syntetycznego tekstu, czas w ms i zakresy według modelu. Pliki z wynikami porównania identyfikatorów, dodatkowymi odczytami, przeniesieniem na inne szablony i Granite mają odrębne formaty opisane przez odpowiednie skrypty. Kolejność i tożsamość spraw są sprawdzane. Identyfikator jest lokalny dla zbioru.

## Kontrola na własnym oznaczonym materiale

`acceptance.py` czyta lokalny plik JSONL, porównuje gotową treść z dozwolonymi podmianami i drukuje tylko liczby zbiorcze. Nie uruchamia żadnego detektora. Nie podawaj mu ścieżki zawierającej dane osobowe i nie dołączaj prywatnych dokumentów do repozytorium. Przetwarzaj wyłącznie w zatwierdzonej strefie. Do testu potrzebny jest tekst przed wysyłką, wzorcowe oznaczenia z niezależnego przeglądu, zgłoszone przez filtr podmiany i rzeczywisty wynik przesyłany w danym polu tekstowym. Nie eksportuj mapy do przywracania.

```json
{"state":"auto","original":"Wniosek O’Neill.","expected":[[8,15]],"replacements":[[8,15,"[[OSOBA_1]]"]],"actual":"Wniosek [[OSOBA_1]]."}
{"state":"auto","original":"Część 902 345 678.","expected":[],"replacements":[],"actual":"Część 902 345 678."}
{"state":"review","original":"Wniosek O’Neill.","expected":[[8,15]]}
```

```bash
python3.12 acceptance.py lokalny-test.jsonl
```

- Każdy rekord to jedna wiadomość. Dla całego żądania wieloczęściowego trzeba wcześniej zestawić wszystkie pola w uzgodnionym porządku z zachowaniem separatorów i odpowiednio przeliczyć indeksy. Skrypt nie bada ukrytych warstw plików, odbiorcy, uprawnień, kontekstu wtórnej identyfikacji ani ruchu sieciowego.
- W `expected` podaje się niezależnie zweryfikowane zakresy danych, w `replacements` podmiany na znacznik tekstowy, `[ukryto]` lub pustą treść. Obie listy są uporządkowane, bez nakładających się przedziałów. Narzędzie porównuje także bajty zrekonstruowanego wyniku z `actual`. Sprawdza dozwoloną postać znacznika. Nie wykryje ukrytej treści skopiowanej do jego identyfikatora. Znaczniki mają być techniczne i wygenerowane lokalnie.
- W stanie `review` lub `blocked` nie ma wyniku wysłanego dalej. Takie przypadki są liczone osobno i nie podnoszą skuteczności automatu. W przykładowym pliku powyżej skuteczność wynosi 1/2, zatem kod wyjścia 1 jest oczekiwany.
- `complete_auto_positive` liczy wiadomości z PII bez braków i bez rozbieżności wyniku z podmianami. `outside_pii` wykazuje błędy zakresów niezależnie. `actual_mismatch` wskazuje, że gotowy tekst nie zgadza się z deklarowanymi zmianami. `correct_auto` zalicza jedynie automatyczne wyniki bez któregokolwiek z tych błędów.
- Kod 0 oznacza oba warunki w próbie, kod 1 oznacza ich niespełnienie lub brak dodatnich przykładów, kod 2 oznacza niepoprawne wejście. `evidence_95_if_independent` jest dodatkową jednostronną próbą dwumianową przy p = 0,995. Wymaga reprezentatywnych niezależnych wiadomości i zamrożonej konfiguracji. Nie dowodzi zerowego prawdopodobieństwa nadmiarowych zmian.

## Odtworzenie prób 16 i 17

Folder „Pomiary” zawiera 15 własnych zbiorów syntetycznych. Próby 16 i 17 korzystają też z tekstów PL-PII-Synthetic-v1, udostępnionych przez autora wyłącznie do pomiarów, dlatego nie dołączamy ani tego zbioru, ani obu prób. Kto ma własną kopię zbioru, może odtworzyć je lokalnie skryptem `odtworz_proby.py`. Skrypt wymaga Python 3.12 bez dodatkowych bibliotek, niczego nie pobiera i czyta tylko dwa wskazane pliki.

1. Pobierz samodzielnie `data/pl_pii_v1.jsonl` z rewizji podanej w sekcji [Pochodzenie](#pochodzenie).
2. Przygotuj `14-wlasne.jsonl` z folderu „Pomiary”. Nie zapisuj żadnego z plików ponownie w edytorze, bo zmieni to sumę kontrolną.
3. Podaj pełne ścieżki obu plików i nowego katalogu na wyniki. Katalog nadrzędny musi już istnieć.

```bash
python3.12 odtworz_proby.py /sciezka/pl_pii_v1.jsonl /sciezka/Pomiary/14-wlasne.jsonl /sciezka/nowy-katalog
```

| Plik | Wiersze | Zawartość | SHA-256 |
| --- | --- | --- | --- |
| `pl_pii_v1.jsonl` | 3000 | Wejście od autora zbioru | `dc58778a7200d7fbc2be0440d1fd93b8bbdd9cb81e7e4a2f653ca37340c55a25` |
| `14-wlasne.jsonl` | 5031 | Wejście z folderu „Pomiary” | `d7f0a19695871d73c008308d5572617c682e8999ca2b29781cef32d676976520` |
| `16-rozszerzony.jsonl` | 5993 | Zbiór 14 i wstawione po wierszu 1830 teksty zewnętrzne, 900 z podmienioną osobą i 62 bez danych | `75385f1b05fc5e4d84d4554e9ae013605c3c892879a659f23cd139b60b3e7799` |
| `17-publiczny.jsonl` | 2875 | Wszystkie polskie teksty zbioru zewnętrznego w oryginalnej kolejności | `6bc76487e184ca266be92eaf1c4a742f91f71130e93d6ce83d201604a80bfdd5` |

Skrypt najpierw sprawdza sumy wejść, potem buduje oba wyniki w pamięci i porównuje ich sumy z tabelą. Dopiero przy pełnej zgodności tworzy katalog i zapisuje pliki. Istniejącego katalogu nie nadpisuje. Kod 0 oznacza komplet, kod 1 odmowę lub błąd zapisu z podanym powodem, a kod 2 złą liczbę argumentów. Po błędzie zapisu podaj inny nowy katalog.

Osoby w próbie 16 pochodzą z kombinacji imion i nazwisk z pierwszych 1000 wierszy zbioru 14. Miejscowość po kodzie pocztowym jest tam zawsze oznaczona, także gdy autor zbioru ją pominął. Próba 17 zachowuje oznaczenia autora. Pozycje są liczone w znakach Unicode, a poza podmianą osób teksty pozostają bez zmian, razem z końcami linii.

Oba pliki można podać programowi z sekcji [Pomiar na własnym zbiorze](../wdrozenie.md#pomiar-na-własnym-zbiorze). Służą wyłącznie do pomiaru. Nie używaj ich do treningu i nie dodawaj do repozytorium.

## Ponowne uruchomienie lokalnej inferencji

Pełny wariant pobiera około 25,25 GB plików modeli i tokenizerów, bez środowisk Python i modeli Bielik. Do pobrania tylko wybranych modeli zamiast `all` podaj rozdzielone odstępami klucze z `manifest.json`. Weryfikacja dotyczy rewizji, rozmiarów i sum plików. Przygotuj osobne środowiska, ponieważ używane biblioteki mają różne wymagania. W pomiarze użyto macOS, Apple M1, Python 3.12.16 oraz CPU z czterema wątkami dla większości detektorów. Czasy zmienią się między urządzeniami i przy innym obciążeniu.

```bash
python3.12 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
.venv/bin/python prepare.py --models all
.venv/bin/python prepare.py --models all --verify-only
for model in pl eupl bards2 bards piitier opf bards1 tab mat pc watt
do
  for part in tf public external foreign
  do
    .venv/bin/python measure.py "$model" "$part"
  done
done
for model in bardsfp piifp
do
  .venv/bin/python measure.py "$model" tf
done
for model in bards2 bards pc watt tab pl opf
do
  .venv/bin/python measure.py "$model" mixed
done
for model in nask rad bastion legal law_pl law_ocr
do
  for part in tf foreign mixed
  do
    .venv/bin/python measure.py "$model" "$part"
  done
done
.venv/bin/python shadow.py --infer
.venv/bin/python transfer.py --infer
.venv/bin/python field_rules.py --infer
for model in fast_pl forms forms_watt forms_pl combined watt_combined forms_wide
do
  .venv/bin/python latency.py "$model"
done
```

Do oryginalnego OpenAI Privacy Filter użyto biblioteki [OpenAI OPF](https://github.com/openai/privacy-filter/tree/f7f00ca7fb869683eb732c010299d901457f19c3) i katalogu `original` z repozytorium wag. Zweryfikowany plik źródłowy `opf.tar.gz` pochodzi z `prepare.py --models reference`. Pierwsze otwarcie tiktoken pobiera słownik o200k_base. Nie przekazuj żadnych prywatnych dokumentów. Kod działa na załączonych danych syntetycznych.

```bash
.venv/bin/python -m pip install --no-deps ./opf.tar.gz
.venv/bin/python -c 'import tiktoken; tiktoken.get_encoding("o200k_base")'
for part in tf foreign mixed
do
  .venv/bin/python measure.py reference "$part"
done
python3.12 -m venv .plopf
.plopf/bin/python -m pip install -r requirements-polish-opf.txt
.plopf/bin/python polish_opf.py
```

Skrypt adaptacji społecznościowej grupuje teksty według tej samej długości w tokenach bez dopełniania. Zapisywany czas jest ilorazem czasu partii i liczby tekstów. Nie wolno go traktować jak opóźnienie pojedynczego żądania. W obu pomiarach stosujemy dozwolone przejścia BIOES. Skrypty nie uruchamiają kodu z repozytoriów wag.

**Testy językowe na Apple Silicon.** Granite używa konwersji MLX 4-bit, adaptera i tokenizera z IBM. Adaptację macierzy PEFT do konwencji MLX weryfikuje skrypt. Odpowiedź jest pojedynczym tokenem. Użyj `prepare.py --models ibm_adapter ibm_base granite_tokenizer`, jeśli pominąłeś opcję `all`. Dwa lokalne modele Bielik wykonują inną próbę. Ich rewizje podano w `identifiers.py` i wynikach. Do powtórzenia tej próby wymagane są dwie istniejące migawki w pamięci podręcznej Hugging Face wskazanej przez `HF_HUB_CACHE` albo w domyślnej lokalizacji biblioteki. Nie ma potrzeby pobierania ich do ponownego zliczenia odpowiedzi.

```bash
python3.12 -m venv .lm
.lm/bin/python -m pip install -r requirements-mlx.txt
.lm/bin/python ibm.py --infer
for size in small medium
do
  .lm/bin/python roundtrip.py "$size"
  .lm/bin/python identifiers.py "$size"
done
```

Po przeliczeniu uruchom ponownie polecenia z pierwszej sekcji. Na innych urządzeniach dopuszczalne są różnice w obliczeniach zmiennoprzecinkowych i odpowiedziach. Do zbudowania widoku HTML potrzebne są oryginalne komponenty z `mockups/ochrona-danych-20261221` w checkoutcie TentaFlow. Funkcje pomiarowe nie wymagają tego katalogu.

```bash
python3.12 render.py /sciezka/do/TentaFlow ./tentaflow-pii.html
python3.12 chart.py ./porownanie-pii.html
python3.12 messages_chart.py ./skutecznosc-pii.html
```

## Pochodzenie

- [pl-pii-bench](https://github.com/pl-pii-bench/pl-pii-bench/tree/ddd2a8148d1b4b45789bf4d016cf286aced8f984), © 2026 Anonimator, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Do testu zmieniono format indeksowania i zagregowano wyniki detekcji.
- [PL-PII-Synthetic-v1](https://huggingface.co/datasets/rafalrudol/pl-pii-synthetic-v1/tree/f454cb5f86c5fddf4ad31f56b126102d4eed94c9), Thinking Typewriters, synthetic-eval-only. Wyłącznie pomiary. W oddzielnym teście wybrano inne identyfikatory źródłowe i lokalnie podmieniono oznaczone osoby na zagraniczne imiona i nazwiska.
- [HerBERT](https://huggingface.co/ArkadiuszPawlak/pczarnik-herbert-ner-polish-pii) ArkadiuszPawlak / pczarnik, [Lexedit](https://huggingface.co/lexedit), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Wykorzystano m.in. modele powstałe na [CLARIN-PL / KPWr](https://huggingface.co/datasets/clarin-pl/kpwr-ner). NASK-PIB BANonymizer-PL opisano z odniesieniem do pracy [BAN-PL](https://arxiv.org/abs/2308.10592).
- Pełne identyfikatory i rewizje znajdują się w `manifest.json`. Podane licencje są deklaracjami autorów. Przed włączeniem wag do produktu trzeba sprawdzić właściwe warunki dystrybucji. Archiwum nie dostarcza modeli, zewnętrznych korpusów ani kodu źródłowego OPF.
