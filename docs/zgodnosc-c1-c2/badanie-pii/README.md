# Jak czytać wyniki PII

[Raport](../research-pii.md) · [Przeglądarka wyników](../../../output/html/tentaflow-pii.html) · [Pakiet z kodem, danymi i instrukcją](../../../output/research/tentaflow-pii-benchmark.zip)

Wszystkie teksty użyte do pomiarów są syntetyczne. Pliki CSV są zapisane w UTF-8 z przecinkiem jako separatorem. Pozycje w przykładach są liczone od zera w znakach Unicode. Koniec przedziału jest wyłączny.

| Plik | Zakres |
| --- | --- |
| [porownanie.csv](porownanie.csv) | Główna tabela pominięć i zmian poza PII, obejmuje oryginalny OpenAI Privacy Filter, wersję ONNX INT8, dostrojenie i odrębne detektory. |
| [granite.csv](granite.csv) | Odrębny test IBM na 572 wejściach. `tp` i `tn` to trafne rozpoznania obecności i braku PII. `fn` to przeoczenia, `fp` to fałszywe alarmy. |
| [pisma.csv](pisma.csv) | Różne sposoby łączenia detektorów, w tym odczyt pomocniczy i ochrona układu dokumentu. |
| [formularze.csv](formularze.csv) i [pola.csv](pola.csv) | 1000 dalszych formularzy z 6837 wartościami i 100 kontrolnych. Rozbicie na typy danych oraz efekty łączenia detektorów. |
| [reguly-pol.csv](reguly-pol.csv) | Dodatkowe reguły pól. `bind` to próba rozwojowa. `reserve` to kolejne 900 formularzy i 62 kontrolne o innych identyfikatorach, ale z tych samych rodzin szablonów. |
| [schemat.csv](schemat.csv) | Stały schemat JSON, bez swobodnego opisu. Liczba zastąpień, zgodność bajtów i powrót danych w osobnych kolumnach. |
| [wiadomosci.csv](wiadomosci.csv) | Miara całych tekstów w pierwszych zbiorach oraz w próbie zagranicznych nazwisk. Końcówka `_people` zawęża zakres etykiet do osób i kontaktu. |
| [wyniki.csv](wyniki.csv) | Początkowa miara liter i cyfr na 963 tekstach, rozkład klas oraz czasy. `full` oznacza wszystkie litery i cyfry danego wystąpienia. |
| [identyfikatory.csv](identyfikatory.csv) i [znaczniki.csv](znaczniki.csv) | Pięć zapisów identyfikatorów w 100 odpowiedziach oraz osobna próba wstępna 40 odpowiedzi. `once_each_no_extra` sprawdza dokładne polecenie, `all_present` obecność wszystkich wymaganych znaczników. |
| [przyklady.tsv](przyklady.tsv), [nazwiska.jsonl](nazwiska.jsonl) i [pisma.jsonl](pisma.jsonl) | Własne syntetyczne wejścia TentaFlow, krótkie wiadomości, odmiana, drugi zestaw pism i próby kontrolne. |
| [manifest.json](manifest.json) | Rewizje i sumy kontrolne plików zewnętrznych. Bez wag modeli i bez dokumentów klientów. |
| [acceptance.py](acceptance.py) | Samodzielny lokalny test na wzorcowej treści i rzeczywistym wyniku. Sposób użycia opisuje [instrukcja](instrukcja.md). |

## Miary

`n` to liczba wiadomości. W `missed` jest co najmniej jeden niezakryty znak PII poza białymi znakami, w `outside` co najmniej jeden znak zastąpiony poza adnotacjami, również spacja lub interpunkcja. `bad_both` to część wspólna tych grup. `pass_both = n − missed − outside + bad_both`. Na próbach kontrolnych `pass_both` oznacza nienaruszoną treść. `person_missed` dotyczy tylko adnotacji osoby. `only_extra_city` liczy wiadomości, w których wszystkie dodatkowe zmiany znalazły się w obrębie pola miejscowości za kodem pocztowym według zastosowanej reguły. Wyniki pozostają zgodne z oryginalnymi adnotacjami.

## Słownik

- `short` lub `polish_foreign` oznacza 1000 krótkich polskich wiadomości z zagranicznymi nazwiskami. `mixed` w grupie pliku porownanie.csv oznacza 500 innych układów. `inflected` to 100 przykładów odmiany, `other_language` to pomocnicza próba 30 zdań obcojęzycznych. `control` i `negative` to osobne kontrole. W formularze.csv grupa `mixed` oznacza jeden z siedmiu szablonów zewnętrznego zbioru.
- `bards2` to BardsAI v2, `bards` to v3, `bards1` to v1, `eupl` to polska kopia wjarka. `pl` oznacza GLiNER2 PL privacy, `pc` to HerBERT pczarnik, `watt` to PII Guard NER, `tab` to Tabularis, `mat` to AnonBert. `reference` to OPF z oryginalnego kodu OpenAI, `opf` to OpenAI INT8, `opfpl` to niezależna wersja emiemimi. `legal` to wielojęzyczny mBERT Lexedit, `law_pl` i `law_ocr` to polskie HerBERT Lexedit. `rad` to radlab, `nask` to BANonymizer-PL, `bastion` to Project Bastion. Warianty `_recall` dodają próg 0,2 dla osoby.
- `forms_pl` łączy BardsAI v2, GLiNER2 PL, HerBERT i reguły. `forms_wide` używa PII Guard w miejsce HerBERT-a. `selective` uruchamia dodatkowe sprawdzenie osoby przy jej braku w pierwszym wyniku. `layout` chroni też formatowanie oraz sprawdza wersaliki, zawsze w ograniczonym zakresie osób, telefonu i e-maila. `field_rules` używa BardsAI v2 oraz reguł podpisanych pól. Komplet kombinacji i kod algorytmów są w pakiecie.
- `with_reference` i `with_opfpl` łączą zakresy BardsAI v2 z zakresami oryginału OpenAI lub adaptacji emiemimi. Każdy model analizuje oryginalną wiadomość.
- Dla pomiaru odpowiedzi `short` oznacza znacznik z liczbą, `guid` sam GUID, `typed` znacznik z pełnym GUID-em i typem, `ascii` typ z czteroznakowym kodem, `unicode` wariant z nawiasami matematycznymi. `small` i `medium` odpowiadają modelom Bielik 1,5B oraz Minitron 7B.
