# Zadanie człowieka w procesie BPMN - plan i kontrakt

Wzór funkcji i wyglądu: `mockups/projekty-cykl-20261203/b01-procesy.html` (sceny `kto`, `widzi`, `formularz`,
`termin`, `progi`), model referencyjny `shared/bpm-model.js`. Zasada: kto co zatwierdza i do jakiej kwoty,
ustawia się WYŁĄCZNIE w zadaniu procesu; struktura organizacyjna odpowiada tylko na pytanie „kto to dziś jest”.

## 1. Zasada budowy

Silnik (`runtime.rs`, dowody zdarzeń w `repository.rs`) nie zmienia znaczenia: jedno `bpmn_user_tasks` na token.
Nowa warstwa ludzi leży OBOK silnika w `processes/human_tasks/` i tabelach pobocznych:

- zadanie z ustawieniami `work` ma w wierszu silnika nadal `assignee_user_id` = inicjator (jak dziś przy braku
  wskazanej osoby), a prawo działania i wglądu wynika z tabeli ludzi zadania,
- przy otwarciu zadania (ta sama transakcja, która wstawia wiersz) warstwa rozwiązuje regułę i zapisuje ludzi i terminy,
- zakończenie: warstwa sprawdza formularz i prawo osoby, zapisuje jej odpowiedź; gdy komplet, silnik dostaje JEDEN
  wynik `outputs` i idzie dalej istniejącą drogą `complete_user_task`,
- zamknięcie, anulowanie i przerwanie zadania zamyka też ludzi i terminy,
- zadanie bez `work` działa dokładnie jak dotąd (te same bajty modelu, ten sam SHA-256).

## 2. Kontrakt (tentaflow-protocol/src/processes.rs, dopisywane, `#[serde(default, skip_serializing_if)]`)

`ProcessModel.fields: Vec<ProcessFieldSpec>` - pola własne procesu, wartość żyje w zmiennej `vars.<id>`:

```rust
ProcessFieldSpec { id: String, name: String, kind: ProcessFieldKind, options: Vec<String>, unit: Option<String>, group: Option<String> }
enum ProcessFieldKind { Text, LongText, Number, Amount, Date, Choice, YesNo, People, Unit }
```
Date = `YYYY-MM-DD`, People = lista `user_id`, Unit = `unit_id`, Amount/Number = liczba, YesNo = bool. `id` to litera,
potem litery, cyfry i `_`, najwyżej 64 znaki (węziej niż nazwa zmiennej, bo `vars.a-b` byłoby odejmowaniem); `outcome` i `note`
są zajęte. Tę samą regułę ma `outcome_variable`, która nie może też nazywać się jak pole. `group` to nagłówek, pod którym pole widać (dowolny tekst).

`ProcessNodeKind::UserTask.work: Option<ProcessTaskWork>`:

```rust
ProcessTaskWork { instructions: String, who: ProcessTaskWho, sees: Vec<String>, form: Vec<ProcessTaskFormField>,
                  outcomes: Vec<ProcessTaskOutcome>, outcome_variable: String, due: Option<ProcessTaskDue> }
ProcessTaskWho { rule: ProcessPeopleRule, amount: Option<ProcessTaskAmount>, many: ProcessTaskMany, agree: ProcessTaskAgree, not_starter: bool }
ProcessTaskAmount { field_id: String, steps: Vec<ProcessTaskAmountStep { up_to: Option<f64>, rule: ProcessPeopleRule }> } // rosnąco, ostatni up_to=None
enum ProcessPeopleRule { UnitHead { unit: ProcessUnitSource }, RoleInUnit { role_id: String, unit: ProcessUnitSource },
                         StarterManager, Starter, PeopleField { field_id: String }, Person { user_id: String } }
enum ProcessUnitSource { Fixed { unit_id: String }, Field { field_id: String }, StarterUnit { type_id: Option<String> } }
enum ProcessTaskMany { First, Everyone, HeadAssigns }     // default First
enum ProcessTaskAgree { StrictestWins, Majority }         // default StrictestWins
ProcessTaskFormField { field_id: String, mode: ProcessTaskFieldMode, when: Option<ProcessTaskFieldWhen { field_id, equals: String, negate: bool }> }
enum ProcessTaskFieldMode { Required, Optional, RequiredWhen, ReadOnly }
ProcessTaskOutcome { id: String, label: String, tone: ProcessTaskTone { Ok, Warn, Bad }, requires_note: bool }
ProcessTaskDue { basis: ProcessTaskDueBasis, remind_days_before: u32, escalate_after_days: Option<u32>, escalate_to: ProcessTaskEscalateTo { Manager, ProcessOwner } }
enum ProcessTaskDueBasis { AfterStart { amount: u32, unit: ProcessTaskDueUnit { WorkingDays, WorkingHours } }, BeforeField { field_id: String, working_days: u32 } }
```

Wynik zadania (`outputs` w `UserTaskCompleteRequest`): `{ "<field_id>": wartość..., "outcome": "<outcome id>", "note": "..." }`.
Edytor utrzymuje w `output_mapping` wpis `"<field_id>": "outputs.<field_id>"` dla każdego pola edytowalnego oraz
`"<outcome_variable>": "outputs.outcome"`. Walidacja publikacji wymaga tych wpisów. Decyzja po zadaniu to zwykła bramka
z warunkiem `vars.<outcome_variable> == "<id>"`.

Zadanie widziane przez osobę: `ProcessUserTask.work: Option<ProcessUserTaskWork>`:

```rust
ProcessUserTaskWork { instructions, sees: Vec<ProcessTaskFieldValue { field: ProcessFieldSpec, value: Value }>,
  form: Vec<ProcessTaskFormValue { field: ProcessFieldSpec, mode, when, value: Value }>, outcomes: Vec<ProcessTaskOutcome>,
  many, people: Vec<ProcessTaskPerson { user_id, name, state: ProcessTaskPersonState { Offered, Working, Done, Released }, covering_user_id: Option<String>, outcome: Option<String>, answered_at_ms: Option<i64>, escalated: bool }>,
  can_take: bool, can_release: bool, can_assign: bool, assignable: Vec<ProcessOptionUser>, unassigned: bool,
  due_at_ms, remind_at_ms, escalate_at_ms: Option<i64>, log: Vec<ProcessTaskLogEntry { at_ms, code: String, user_id: Option<String>, data: Value }> }
```
`ProcessUserTaskSummary` dostaje `due_at_ms: Option<i64>`, `unassigned: bool`.

Nowe żądania (`ProcessPayload`, dopisane na końcu):

- `PeopleOptionsRequest {}` → `PeopleOptionsResponse { units: Vec<ProcessOrgUnitOption { unit_id, name, parent_unit_id: Option, type_id: Option, head_name: Option<String> }>, roles: Vec<ProcessOrgRoleOption { role_id, name }>, unit_types: Vec<ProcessOrgUnitTypeOption { type_id, name }>, users: Vec<ProcessOptionUser> }`
- `TaskPeoplePreviewRequest { work: ProcessTaskWork, fields: Vec<ProcessFieldSpec>, variables: Value, starter_user_id: Option<String>, away_user_ids: Vec<String>, calendar: Option<ProcessWorkCalendar>, timezone: Option<String> }`
  → `TaskPeoplePreviewResponse { people: Vec<ProcessPreviewPerson { user_id, name, position: Option<String>, covering_name: Option<String> }>, chooser: Option<ProcessPreviewPerson>, next: Option<ProcessPreviewPerson>, matched_step: Option<u32>, trace: Vec<ProcessPreviewReason { ok: bool, code: String, params: BTreeMap<String,String> }>, due_at_ms, remind_at_ms, escalate_at_ms: Option<i64>, escalate_to: Option<ProcessPreviewPerson> }`
  (`trace` niesie kody, zdania buduje interfejs z i18n).
- `TaskListRequest { scope: ProcessTaskListScope { Mine, Unassigned }, offset, limit }` → `TaskListResponse { tasks: Vec<ProcessTaskRow { instance_id, instance_revision, user_task_id, node_id, name, kind, definition_id, definition_name, starter_name, created_at_ms, due_at_ms, overdue: bool, unassigned: bool, taken_by: Option<String> }>, total, has_more }`.
  `Unassigned` widzi właściciel definicji i administrator organizacji.
- `TaskTakeRequest { command_id, instance_id, user_task_id }`, `TaskReleaseRequest {..}`, `TaskAssignRequest { .., user_id }` → odpowiedź `TaskPeopleResponse { task: ProcessUserTask }`.

## 3. Zachowanie

- **Kto**: reguła czytana z migawki struktury na dziś (`org_structure::query::Snapshot`, `Availability`, strefa organizacji),
  nieobecny kierownik → zastępcy kierownika → zastępstwo (zakres `approvals`), kolejność jak w `escalation::resolve_level`.
  `not_starter` wyklucza inicjatora sprawy, także jako zastępcę. Progi: pierwszy próg, w którym kwota się mieści;
  brak kwoty nie wybiera najniższego progu, tylko daje zadanie bez wykonawcy.
- **Nikt nie pasuje**: zadanie jest `unassigned`, widzą je w kolejce właściciel definicji i administratorzy, mogą wskazać osobę.
- **First**: widzą wszyscy, wykonuje ten, kto wziął (`TaskTake`); zakończenie bez wzięcia bierze zadanie samo.
- **HeadAssigns**: pierwsza osoba z łańcucha kierownika wskazuje wykonawcę; do tego czasu nikt inny nie kończy.
- **Everyone**: zespół ustalony przy otwarciu; każda osoba ma własną odpowiedź. Scalanie na końcu: liczby się sumują, teksty łączą
  („Imię: treść”), z listy wygrywa opcja najdalsza na liście, daty najpóźniejsza, tak/nie = tak gdy ktokolwiek, osoby = suma zbiorów.
  Decyzja: `StrictestWins` = najostrzejszy ton (Bad > Warn > Ok), `Majority` = najwięcej głosów, remis → ostrzejsza. Kolejność odpowiedzi bez znaczenia.
- **Formularz**: serwer sprawdza wymagane, warunkowo wymagane, typ i zakres wartości, uzasadnienie; pole `ReadOnly` albo spoza formularza
  w odpowiedzi to odmowa z kodem i `field_id`.
- **Wgląd**: osoba widzi tylko pola `sees` i pola formularza, tylko dopóki zadanie jest otwarte albo sama w nim odpowiedziała (wtedy własną odpowiedź).
- **Termin**: czas roboczy z kalendarza procesu (`calendar.rs`), bez niego pn-pt 8-16 i święta PL. Przypomnienie i przekazanie wyżej są
  zapisanymi terminami, wykonywanymi w istniejącym takcie pracownika procesów, dokładnie raz, także po restarcie. Przekazanie wyżej DODAJE
  przełożonego (albo właściciela procesu); poprzednia osoba nadal może skończyć. Gdy nad nią nikogo nie ma, nikt nie jest dodawany:
  dowiaduje się tylko kolejka (`escalation_nobody`), bo decyzji nie przejmuje osoba bez uprawnienia. Powiadomienia idą istniejącym kanałem `notices.rs`:
  nowe zadanie, przypomnienie, przekazanie, wskazanie wykonawcy, brak wykonawcy.
- **Symulacja** pozostaje bez warstwy ludzi: zadanie z `work` otwiera się i kończy wynikiem w tym samym kształcie, walidacja formularza ta sama.
  Osobę pokazuje interfejs przez `TaskPeoplePreview`.
- **XML**: `work` i `fields` zapisane w rozszerzeniach `tentaflow:` i odczytywane bez strat; plik z innego programu bez nich wchodzi jak dotąd.

## Doprecyzowania po stronie rdzenia

- Krok z `work` nie może mieć równocześnie `assignee_user_id` ani `activity_io`. Niedokończone ustawienia wolno zapisać
  w szkicu, importować i eksportować; odmowa zapada przy publikacji.
- `HeadAssigns` przed wyborem: `people` jest puste, a wybierający jest w dzienniku pod kodem `chooser`.
- Osoba zadania dostaje sprawę z dostępem `Assignee`, `variables_redacted = true` i `can_send_message = false`.
  Właściciel i administrator czytający z kolejki nie dostają wartości pól. W zamkniętym zadaniu `sees` jest puste.
- `taken_by` to nazwa do wyświetlenia. Lista `Mine` zawiera także zwykłe zadania silnika bez `work`.
- Teksty i uwagi zespołu są podpisane `Nazwa: tekst`, po jednym w wierszu, także gdy napisała tylko jedna osoba.
- Przypomnienie wypadające przed otwarciem zadania przepada. Eskalacja liczy się od późniejszej z chwil: termin albo otwarcie.
- `<tentaflow:fields>` należy tylko do pierwszego procesu dokumentu. Powtarzany krok nie udostępnia formularzowi zmiennej elementu.
