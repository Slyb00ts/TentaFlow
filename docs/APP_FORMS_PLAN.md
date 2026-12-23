# Formatki aplikacji sterowane procesem - plan i kontrakt

Decyzje właściciela (2026-12-23): proces steruje całą formatką aplikacji, a nie tylko zgodą na plik. Musi to
działać dla dowolnego addonu. Kto co zatwierdza, ustawia się wyłącznie w zadaniu procesu. Osoba zakładająca sprawę
może dalej zmieniać wybrane pola i dopisywać komentarze. Wzór wyglądu: `mockups/projekty-cykl-20261203/`
(`b01-procesy.html` sceny `bezzadania`, `formatka`, `warsztaty`; `s01-kwalifikacja.html`; `b02-polaczenia.html`).

## 1. Podział

- **Addon ogłasza formatkę** w manifeście (`[[process_form]]`): sekcje, pola, etapy, przyciski. Nie zna procesów.
- **Rdzeń trzyma rekordy formatek** (`processes/app_forms/`, tabele `app_form_*`): wartości pól, autora, komentarze,
  pliki, etap i dziennik. Tylko rdzeń decyduje, co kto widzi i zmienia, więc addon nie może tego obejść ani zepsuć.
- **Proces** ma ustawienie `application` (addon, formatka, reguły dla osób bez zadania, etapy). Pola formatki są
  kopiowane do `ProcessModel.fields` z `section`, wartość żyje w zmiennej procesu, jak każde pole.
- **Jeden komponent ekranu** (`www/js/modules/process-records/`) rysuje listę, tablicę i kartę rekordu. Addon wstawia go
  komponentem `ProcessRecords`, „Moja praca” otwiera tę samą kartę w oknie, więc osoba bez dostępu do addonu też działa.
- **Powiązanie** formatki z procesem ustawia administrator (tabela `app_form_bindings`, addon → Procesy).
  Proces powiązany może uruchomić każdy, kto może założyć rekord. Niepowiązany nadal tylko właściciel.
- Bez powiązania rekord działa jako zwykła karta: autor zmienia wszystko, pozostali czytają.

## 2. Manifest

```toml
[[process_form]]
id = "lead"
name = "Lead"
plural = "Leady"
icon = "trending-up"
title_field = "temat"
subtitle_field = "firma"
amount_field = "wartosc"
visibility = "author"        # author: autor, jego przełożeni, administrator; everyone: każdy z dostępem do addonu
start = "create"             # create: proces rusza razem z rekordem; manual: przycisk na karcie
columns = ["firma", "wartosc", "termin"]
create = ["temat", "firma"]

[[process_form.section]]
id = "biezaca"
name = "Bieżąca praca"
icon = "activity"
comments = true
[[process_form.section.field]]
id = "krok"
name = "Następny krok"
kind = "text"                # text long_text number amount date choice yes_no people unit files
[[process_form.stage]]
id = "kwalifikacja"
name = "Kwalifikacja"
tone = "info"                # muted info ok warn bad accent pink
[[process_form.action]]
id = "stop"
name = "Zakończ bez oferty"
icon = "x-circle"            # przycisk zawsze kończy sprawę przed czasem
stage = "bez_oferty"         # opcjonalnie: etap z closed = true, w którym zostaje rekord
```
`lookup = "contacts.suggest_companies"` przy polu tekstowym podpowiada wartości z narzędzia innego addonu (gdy jest
zainstalowany, osoba go widzi i ma w nim uprawnienie `llm`, czyli prawo do narzędzi). Narzędzie dostaje `{query, limit}` i zwraca `{"suggestions":[{"value","hint"}]}`.
`create_label` to napis na przycisku dodawania. Nazwy tłumaczy `i18n/<locale>.json` pod kluczami
`process_form.<form>.{name,plural,create,section.<id>,field.<id>,field.<id>.<nr opcji>,stage.<id>,action.<id>}`;
w sprawie zostaje zapisana wartość z manifestu, a ekran pokazuje jej tłumaczenie (`option_names`).

## 3. Model procesu (dopisane, pomijane gdy puste)

```rust
ProcessModel.application: Option<ProcessApplication>
ProcessApplication { addon_id, form_id, author: ProcessBystander, others: ProcessBystander, stages: Vec<ProcessStageAt { node_id, stage }> }
ProcessBystander { hidden: Vec<section>, when: Vec<ProcessSectionWhen { section, when }>, edit: Vec<ProcessFieldGrant { field_id, when: Option }>,
                   actions_off: Vec<action>, actions_when: Vec<ProcessActionWhen { action, when }> }
enum ProcessCaseCondition { Field { field_id, equals, negate }, Step { node_id, done } }
ProcessFieldSpec.section: Option<String>; ProcessFieldKind::Files   // [{ id, name, size }]
ProcessTaskWork.sections: Vec<ProcessTaskSection { section, when: Option<ProcessCaseCondition> }>
```
„Krok już był” = sprawa weszła w krok i nic na nim już nie czeka. Krok powtarzany przestaje być za nami.
Strzałka może wracać do wcześniejszego kroku („Do poprawy”), a do kroku może prowadzić kilka strzałek. Osoba, która dostaje
krok ponownie, widzi nad formularzem, kto go odesłał i z jaką uwagą (`ProcessUserTaskWork.before`); osoby bez tego zadania tego nie widzą. Niedokończony warunek wolno zapisać w szkicu, blokuje publikację.

## 4. Kto co widzi

| Osoba | Widzi | Zmienia |
|---|---|---|
| ma zadanie | `sees` + `sections` zadania (warunki) + formularz; pełny czytelnik dodatkowo to, co bez zadania | pola formularza |
| autor bez zadania | wszystko poza `author.hidden` i niespełnionymi `author.when` | `author.edit`, poza polami, które właśnie wypełnia czyjeś zadanie |
| pozostali z prawem do rekordu | jak wyżej z `others` | `others.edit` |
| tylko zadanie, bez addonu | tylko swoje zadanie, do jego końca | formularz |

Komentarz dopisze każdy, kto widzi sekcję z `comments`; usunie autor komentarza. Po końcu sprawy warunki `when` przestają
ukrywać, `hidden` ukrywa dalej. Zapis wykonuje serwer z bieżącego stanu, nigdy z tego, co wysłał ekran.

## 5. Dostawa do addonu

Zmiana rekordu trafia do `app_form_outbox` w tej samej transakcji. Pracownik procesów woła eksport addonu
`on_process_record` (rekord z wartościami); odmowa albo brak instancji = ponowienie z odstępem. Funkcje hosta:
`process_record_put_v1` (otwórz albo oddaj otwarty rekord obiektu), `process_record_get_v1`; tylko własne formatki.
Przypomnienie o zadaniu wyśle autor albo przełożony najwyżej raz na godzinę dla jednego zadania.

## 6. Etapy

1. Rdzeń: protokół, model, rekordy, dispatch, testy. 2. Komponent ekranu i SDK. 3. Flow Builder. 4. Kontakty.
5. Sprzedaż (leady). 6. „Moja praca” w menu, powiązania. 7. Filmy: addon, BPMN, leady, całość.

Poza zakresem tego etapu: czat z dokumentami sprawy, przekazanie wygranej do Projektów, replikacja spraw między węzłami
(sprawy BPMN są dziś lokalne dla węzła).
