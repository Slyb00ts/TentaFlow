# W1 Kontrakt drutu - wynik

Pakiet W1 specyfikacji `SPEC.md` (rev 27): same typy, numery, kodeki, lustro C# i wektory złote.
Żadna funkcja serwera ani klienta nie jest jeszcze obsługiwana (W2+); wszystko, co nowe, Core
odrzuca jawnie. Bez commita.

## Co dodano

| Pozycja | Numer | Plik |
|---|---|---|
| `CollabFrame::Open {request_id, addon_id, panel_id, panel_epoch, doc_id, want}` | 35, pola 1-6 | `tentaflow-sdk-spec/src/protocol/collab.rs` |
| `CollabFrame::Opened {request_id, handle, access}` | 36, pola 1-3 | jw. |
| `CollabFrame::OpenRefused {request_id, reason}` | 37, pola 1-2 | jw. |
| `CollabOpenRefusal` (`Unavailable`, `RateLimited`, `HandleLimit`, `Busy`, `Cancelled`) | 0-4 | jw.; `Open` w `from_client()` |
| `RichEditor`: `doc_id`, `writable`, `handles_path`, `version_map_path`, `pending_title`, `access_path`, `reissue_action_id`, `creating_path`, `create_action_id` | klucze 16-24 | `protocol/ui/specialized/text_io.rs` (+ reguły `validate`) |
| `DocHistory`: `doc_id`, `handles_path`, `version_map_path` | klucze 2-4 | jw. (nowe `DocHistory::validate`) |
| `StateCondition::EqualsPath` / `NotEqualsPath {path, other}` | 4 / 5, pola 1-2 | `protocol/ui/validation.rs`, walker w `walk.rs` |
| `Handler::Client {handler, params, include_state}` | 3, pola 1-3 | `protocol/ui/handler.rs` (gramatyka nazwy `[a-z0-9_]{1,64}`) |
| `SlotDecl.owner` + `SlotOwner` (`Server`, `Client`) | klucz 6; 0 / 1 | `protocol/ui/slot.rs` |
| `PanelShell.client` (`ClientModuleRef` 0-7, `ServerFnInfo` 0-4) | klucz 13 | `protocol/ui/panel.rs` |
| `PanelShell.client_unavailable` + `ClientUnavailable::NotAdmitted` | klucz 14; 0 | jw.; 13 i 14 wykluczają się (`walk.rs`, `check_client_declarations`) |
| `UiDecl.persist_shapes` + `PersistShape` (unia 0-7) + `PersistField` (0-2), gramatyka `Id` | klucz 2 | `protocol/ui/panel.rs` |
| `PanelClose.open_intent` | klucz 4 | jw. |
| `UiTag::ServerCall` / `ServerReply` + struktury `ServerCall`, `ServerReply` | 0x0132 / 0x0133 | `protocol/ui/ui_payload.rs`, `protocol/ui/action.rs` |
| `IdempotencyKey` (bstr 16) | - | `protocol/ids.rs` |
| `ErrorCode::CallInProgress` / `StaleIdempotencyKey` / `QueueWaitExpired` | 0x1208 / 0x1209 / 0x120A | `protocol/ui/error_code.rs` |
| ABI klienta: `CallContext` (0-4) + `CallContextKind` (0-5), `ClientInit` (0-3), `ClientEvent` (0-2), `ServerReplyBody` (0-3), `ServerOutcome` (0-11), `ClientWake` (0-3) + `ClientWakeKind` (0-2) | jw. | nowy `protocol/ui/client_abi.rs` |
| `UnionReader::begin_struct` (ścisły odczyt map struktur od klucza 0) | - | `protocol/wire_union.rs` |
| `MessageBody::AddonClientModuleRequest {addon_id, sha256}` / `AddonClientModuleChunk {sha256, offset, total, data, last}` + `ADDON_CLIENT_MODULE_CHUNK_MAX` = 512 KiB | na końcu enum (tag po nazwie) | `tentaflow-protocol/src/message_body.rs` |
| `ADDON_WIRE_REV` = 3 (C# `AddonWire.Rev` = 3 z generatora) | 3 | `tentaflow-sdk-spec/src/lib.rs`, `Components.g.cs` |

Rejestry: `ALL_WIRE_ENUMS` w `schema/data.rs` wygenerowane (`python3 scripts/gen_schema.py` + `rustfmt
--edition 2021`), `PersistShape::META` w `ALL_WIRE_UNIONS`, `PersistField::META` w `ALL_MESSAGE_STRUCTS`
(`schema/data_unions.rs`). `wire-numbers.lock`: 70 nowych linii dopisanych na końcu pliku (wydruk
`TENTAFLOW_PRINT_WIRE_NUMBERS=1`), nic nie przenumerowane.

Codegen: `scripts/gen-rust.sh` (re-eksport `PersistShape`, `PersistField`, `ClientModuleRef`,
`ClientUnavailable`, `ServerFnInfo`, `SlotOwner` dopisany do listy w
`tentaflow-sdk-gen/src/gen_rust.rs`) i `scripts/gen-csharp.sh`. Oba pliki wynikowe były nieaktualne
względem drzewa także w pozycjach innych pakietów (np. `Icon`, `TextStyle.BodySm`); regeneracja je
objęła, bo plik jest w całości generowany.

Codec wasm (`tentaflow-protocol-wasm/src/lib.rs`): `handler_to_js` zna `client` (`handler`, `params`,
`include_state`), `state_condition_to_js` zna `equals_path` / `not_equals_path` z `other`, slot ma
`owner`, `ui.persistShapes` (`{kind, ...}` camelCase), `client` (deskryptor, `sha256` jako `Uint8Array`,
`generation` jak inne u64) albo `null`, `clientUnavailable` tylko gdy obecne, `PanelError.code`
(liczba), `PanelReset.reason`, `ActionAck.retryAfterMs` przy `rate_limited`, nowe ramienia
`ServerCall` / `ServerReply` (`status`, `result` jako `Uint8Array`); wspólny `action_status_name`.
`encodeUiPanelClose(addonId, panelId, epoch, openIntent)` koduje `open_intent` pod kluczem 4, gdy czwarty argument jest podany (undefined/null = brak). Ramki
collab są projektowane generycznie z `CollabFrame::META`. Glue wasm-bindgen wygenerowane lokalnie przez
build `tentaflow-core`, nie dodane do Git.

Lustro C# (`tentaflow-sdk-dotnet/TentaFlow.Sdk/Ui/Messages.cs`): `UiTag.ServerCall/ServerReply`,
`SlotOwner` + `SlotDecl.Owner` (klucz 6), `UiDecl.PersistShapes` (klucz 2) z `PersistShape` /
`PersistField`; `Handler`, `StateCondition`, `RichEditor`, `DocHistory` z generatora. Klucze 13/14
`PanelShell` pisze tylko Core (komentarz w nagłówku pliku).

## Miejsca konstrukcji i `match`

- `PanelShell` (`client`, `client_unavailable`): `addon-sdk/sdk/tests/ui_v1_roundtrip.rs`,
  `addons/contacts/src/lib.rs`, `addons/tentavision/src/lib.rs`, `addons/rag/src/ui.rs`,
  `addons/sdk-showcase/src/{lib.rs,n2.rs}`, `addons/notes/src/ui_workspace.rs`,
  `src/addon/background/jobs.rs`, `src/addon/host_functions/ui.rs`, testy spec (`panel.rs`, `walk.rs`,
  `ui_payload.rs`), `tests/dotnet_golden.rs`.
- `SlotDecl.owner`: te same addony (tentavision 4, rag 2, notes 4, sdk-showcase 2), Core `jobs.rs`,
  `host_functions/ui.rs`, `ui_v1_roundtrip.rs`, spec `slot.rs`, `dotnet_golden.rs`.
- `UiDecl.persist_shapes` z prawdziwymi kształtami:
  - Notatki (`ui_workspace.rs`, nowa `persisted_ui()`: ścieżka i kształt w jednej parze, więc listy nie
    mogą się rozjechać): `side_open`, `ctx_open`, `side_beside`, `__focus_mode`, `focus_side`,
    `focus_ctx` = `Bool`; `side_width` / `ctx_width` = `Record{kind: Enum[px], value: Int{0, 10000}}`;
    `tree_expanded` = `List{max_len 256, element Id}`; `sort` = `Enum[updated, created, title]`;
    `tabs` = `Records{max_len MAX_TABS (20), id: OneOf[Id, Enum[search, graph]], kind: Enum[note,
    draft, search, graph]}`; `active_tab` i `list_selected` = `OneOf[Id, Enum[search, graph]]`;
    `ed_mode` = `Enum[visual, source, reading]`; `ctx_tab` = `Enum[links, toc, graph, info, history]`
    (`ui_links::ctx_tab_shape`); `ph` = `Record{side?, main?, editor?, ctx?: Bool}`.
  - sdk-showcase `n2.rs`: `n2_tab` = `Enum[layout, rows, limits]`, `split_size` = `Record{kind:
    Enum[px], value: Int{0, 10000}}`, `tree_expanded` = `List{max_len 64, element Enum[id drzewa]}`,
    `tree_selected` = `Enum[id drzewa]`; lista id czytana z `tree_nodes()` (`tree_node_ids`), nie
    przepisywana. `lib.rs`: pusta lista (brak ścieżek utrwalanych).
  - Core test `host_functions/ui.rs` (`__ui.tab` = `Enum[notes]`), `dotnet_golden.rs`, testy `panel.rs`.
- `RichEditor` / `DocHistory`: `notes/src/ui_workspace.rs`, `notes/src/ui_links.rs`, `dotnet_golden.rs`.
- `PanelClose.open_intent`: Core `dispatch/ui_channel.rs` (test), codec wasm.
- `match`: `dispatch/mod.rs::variant_name_of` (nowe `MessageBody`), `dispatch/ui_channel.rs` (ramię
  `ServerCall`), codec wasm (`UiPayload`, `Handler`, `StateCondition`), `gen_csharp.rs` (test listy
  `Option<Array<...>>` zna `HandlerClient.include_state`). Pozostałe `match` w Core mają gałąź `_`.

## Odrzucanie w Core do czasu kolejnych pakietów

- Powłoka addonu z `client` lub `client_unavailable` = `client_module_host_only`
  (`host_functions/ui.rs::inspect_member`).
- `Handler::Client`, którego żaden dopuszczony moduł nie eksportuje (także powłoka bez modułu), to nowy
  `TreeError::UnknownClientHandler` z `validate_shell`; Core mapuje go na `unknown_action`. Fragment
  `SlotContent` z handlerem klienta (także w `Batch`) Core odrzuca tym samym `unknown_action` na
  podstawie `TreeReport.client_handlers` z `validate_tree` (test `client_handlers_are_unknown_actions`).
- `ServerCall` z przeglądarki = `bad_request` z nazwą funkcji i addonu (`dispatch/ui_channel.rs`).
- `ServerCall` / `ServerReply` od addonu = `host_only_tag` (`addon_may_send` bez zmian).
- `CollabFrame::Open` dekoduje się z przeglądarki, a `CollabManager::on_frame` odpowiada na nie jak na
  każdą nieobsługiwaną ramkę (`Refusal::Malformed`) do W2.
- `AddonClientModuleRequest` nie ma handlera: dispatch odpowiada `NotImplemented`
  (`no handler registered for AddonClientModuleRequest`) do W4; nazwa jest wpisana do
  `UNIMPLEMENTED_ON_THE_WIRE` (`dispatch/mod.rs`), więc test
  `every_request_name_this_node_can_utter_resolves_to_a_handler` przechodzi.

## Wektory złote

Nowe linie (`TENTAFLOW_PRINT_DOTNET_GOLDEN=1`, dopisane na końcu `vectors.txt`): `handler_client`,
`state_condition_equals_path`, `panel_shell_client_slot` (slot klienta + kształty wszystkich
dyskryminatorów), `panel_shell_client` (deskryptor + skrót z `Conditional{NotEqualsPath}` →
`Handler::Client`), `panel_shell_client_unavailable`, `rich_editor_doc_component`,
`doc_history_doc_component`, `collab_frame_open`, `collab_frame_opened`, `collab_frame_open_refused`,
`server_reply_payload`, `client_wake_reply`, oraz po przeglądzie: `server_call_payload`,
`server_reply_queue_expired`, `server_reply_rate_limited`, `panel_close_open_intent`, `call_context`,
`client_init`, `client_event` i dwie celowo błędne powłoki `invalid_shell_unshaped_persist`,
`invalid_shell_client_both`. Kodeki pisane ręcznie czytają swoje bajty z powrotem
(`client_module_vectors_decode_back`). Zmieniona: `panel_shell_n2_payload` (kształt `Record`
dla `__ui.split`). C# odbudowuje `handler_client`, `state_condition_equals_path`,
`panel_shell_client_slot`, `rich_editor_doc_component`, `doc_history_doc_component`,
`panel_shell_n2_payload`; JS (`ui-golden-vectors.test.js`) dekoduje deskryptor, handler klienta,
warunek ścieżek, kształty, `ServerReply` (także `errorCode` 0x120A i `retryAfterMs`), ramki open i
nowe klucze edytora, koduje `Open` do bajtów Rust, odmawia kodowania `Opened` (ramka Core) i odmawia
obu błędnych powłok.

## Testy

| Polecenie | Wynik |
|---|---|
| `./scripts/build.sh test -p tentaflow-sdk-spec -j 4` | 718 + 7 + 0, wszystkie zielone (w tym `wire_numbers_are_append_only`, rejestry, `dotnet_golden`) |
| `./scripts/build.sh test -p tentaflow-protocol -p tentaflow-codec-core -j 4 --lib --tests` | 20 + 39 + 13, zielone (test różnicowy schematu obejmuje nowe `MessageBody`) |
| `./scripts/build.sh test -p tentaflow-addon-sdk -p tentaflow-sdk-gen -j 4` | 8 + 10 + 58, zielone |
| `dotnet test` w `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests` | 109/109 |
| `node --test tentaflow-core/www/js/protocol/ui-golden-vectors.test.js` | 20/20; wszystkie `js/protocol/*.test.js` 219/219, `js/sdk-runtime` + `js/lib/collab` 214/214 |
| `node --test tentaflow-core/www/js/modules/addon-app.test.js` | 74/74 |
| `bash scripts/check-wasm-size.sh` | 1476 KB (budżet 1536), gzip 406 KB (budżet 420) |
| `cargo check -p tentaflow-core --tests -j 4` | zielone; build.rs przebudował codec wasm i addony WASM `contacts`, `tentavision`, `rag`, `sdk-showcase`, `notes` (oraz `eureka`, `company-lookup`, `deep-research`, `mcp`); `hello-dotnet` i `translator` pominięte (brak demona Dockera na macOS) |
| `./scripts/build.sh test -p tentaflow-core --lib -j 4 -- addon::host_functions::ui dispatch:: addon::ui_session collab:: wire_rev addon::bundled` | 286 zielonych, 1 czerwony, 1 ignorowany; zielone m.in. `every_request_name_this_node_can_utter_resolves_to_a_handler`, `client_handlers_are_unknown_actions`, `an_addon_of_another_wire_revision_is_refused`, testy `addon::bundled`. Czerwony `host_functions::ui::a_refused_open_batch_rolls_its_shell_back` to nowy test W2 (luka kolekcji w `Batch`), niezwiązany ze zmianami W1 |
| `./scripts/build.sh check -p tentaflow-core -j 4` | zielone, bez ostrzeżeń w plikach W1 |

Doctesty `tentaflow-protocol/src/types.rs` (przykłady bez importów) nie kompilują się niezależnie od
W1; poza zakresem.

Test `persist_shapes_validate_and_decode_strictly` złapał błąd długości długiego id (59 zamiast 58
znaków po prefiksie, czyli 63 z `note_`); poprawione w `is_persist_id`.

## Poprawki po przeglądzie (7 blokerów)

1. `AddonClientModuleRequest` w `UNIMPLEMENTED_ON_THE_WIRE` (wyżej).
2. Codec wasm: `ServerReply` niesie `errorCode` odmowy / błędu i `retryAfterMs` limitu, przez jeden
   `set_action_status` wspólny z `ActionAck` (§4.2, §5.1, K14).
3. Codec wasm woła `UiDecl::validate()` i odrzuca powłokę z `client` i `client_unavailable` naraz
   (§4.6); `ClientModuleRef` sprawdza swoje reguły już przy dekodowaniu.
4. `ClientModuleRef` i `ServerFnInfo` mają ręczne, ścisłe dekodery (`UnionReader::begin_struct`: klucze
   rosnące, bez nieznanych i powtórzonych, bez null, limity list w trakcie czytania, gramatyka nazw).
   Opcjonalne `PanelShell.client`, `client_unavailable` i `SlotDecl.owner` odrzucają jawny null
   (`wire_union::decode_present` + `absent` jako `decode_with` / `nil` derive). Test
   `client_module_descriptor_decodes_strictly`.
5. `Handler::Client` w fragmencie i w powłoce bez modułu = `unknown_action` (wyżej). Zmiana w
   `host_functions/ui.rs` ograniczona do ścieżki walidacji (`inspect_member`, `tree_refusal`) i testu.
6. `ServerReply` i `ServerReplyBody` używają jednej reguły `action::check_reply_result`: sukces niesie
   wynik (najwyżej 64 KiB), każdy inny wynik żadnego.
7. `RichEditor::validate` odrzuca pusty `reissue_action_id` i `create_action_id` (§2.1); test
   `empty_document_action_ids_are_refused`.
8. (zgłoszone przez W7) `encodeUiPanelClose(addonId, panelId, epoch, openIntent)` przyjmuje czwarty
   argument `Option<u64>` (undefined/null = brak) i koduje go pod kluczem 4; tak już woła `addon-app.js`.
   Test JS sprawdza, że ramka z tego kodera kończy się bajtami wektora `panel_close_open_intent`.

Dodatkowo `CollabOpenRefusal` jest reeksportowany z korzenia `tentaflow-sdk-spec`, jak pozostałe typy
collab (W2 importuje go stamtąd).

## Uwaga do wydania

`ADDON_WIRE_REV` = 3 sprawia, że addony C# zbudowane w rewizji 2 przestają się ładować
(`AddonWireRevRefused`, `addon_wire_rev.mismatch`). To zamierzona konsekwencja ABI: `hello-dotnet` i
`translator` trzeba przebudować (na macOS w kontenerze Docker) razem z binarką; tutaj nie zostały
przebudowane, bo demon Dockera nie działał.

## Odstępstwa i interpretacje

`CallContextKind` (0-5) pochodzi z §3.1 rev 27, nie jest własną decyzją tego pakietu.

1. **`PersistField` zamiast `RecordField`.** Spec nazywa pole kształtu `RecordField {0: key, 1: shape,
   2: optional}`, ale nazwa `RecordField` jest już zajęta w rejestrze katalogu
   (`protocol::ui::inline::RecordField`, test unikalności nazw inline). Drut jest identyczny.
2. **`ServerFnInfo.lane`** to `ActionLane` (`wire_enum`, uint), spec pisze `u8`; bajty te same.
3. **`clientUnavailable` w JS** to nazwa enum (`not_admitted`) i klucz pojawia się tylko, gdy jest na
   drucie; `client` zawsze obecny (`null` gdy brak), jak `palette`.
4. **Brak kodera `ServerCall` w wasm** - przeglądarka zacznie go wysyłać w W8; W1 dodaje tylko
   dekodowanie odpowiedzi. Typ elementu `server_fns.cbor` (deskryptor pakietu) też nie jest częścią W1
   (W4/W6); `ClientModuleRef` niesie już jego rzut.
5. **`requests.js`** bez wpisu dla `AddonClientModuleRequest` - pierwsze użycie w W4.
6. Notatki: wartości `Enum` trybów, sortowania i zakładki kontekstu wzięte z kodu
   (`MenuButton` sortowania, `tf-rich-editor.js` `MODES`, stałe `CTX_TAB_*`); przypięcie testem
   należy do W9. `max_len` dla `tree_expanded` (256 Notatki, 64 sdk-showcase) wybrane w granicy
   schematu, spec go nie podaje.

## Druga runda przeglądu (5 blokerów)

1. `PanelClose.open_intent` odrzuca jawny null (`decode_present` / `absent`), test
   `panel_close_refuses_a_null_open_intent`. C# nie modeluje `PanelClose` (nie wysyła go addon).
2. Codec wasm sprawdza deklaracje klienta regułami Rust: handlery `Handler::Client` są zbierane podczas
   projekcji powłoki (`handler_to_js` i unie `Handler` w polach), każdy przechodzi `Handler::validate`,
   a zbiór idzie do publicznego `walk::check_client_declarations` (tej samej funkcji, której używa
   `validate_shell`). Pełne `validate_shell` w wasm przekraczało budżet rozmiaru (1650 KB / 463 KB
   gzip), osobny przebieg walkera także (1582 / 442), dlatego zbieranie odbywa się w istniejącej
   projekcji. Nowe złote powłoki `invalid_shell_client_no_module`, `invalid_shell_client_not_exported`,
   `invalid_shell_client_bad_name`; test JS odrzuca wszystkie pięć błędnych powłok.
3. Granice §3.1/§3.3 w `ClientModuleRef::validate` / `ServerFnInfo::validate`, wołanych przez dekoder:
   `max_memory_mb` 1-64, `max_arg_bytes` <= `SERVER_CALL_MAX_ARG_BYTES` (512 KiB), `max_reply_bytes`
   <= `SERVER_REPLY_MAX_RESULT_BYTES` (64 KiB); test `client_module_bounds_are_refused_at_decode`.
   C# nie ma tych typów (strona klienta C# nie istnieje, Q6).
4. `UiDecl.persist_shapes` zawsze na drucie i wymagany przy dekodowaniu (Rust bez `skip_if`, C#
   `ToValue` zawsze pisze klucz 2); prawdziwa powłoka sdk-showcase (`lib.rs`, pusta lista) ma teraz
   `2: []`. Testy `ui_decl_requires_persist_shapes` (Rust) i `UiDeclAlwaysWritesPersistShapes` (C#).
   Wektor `invalid_shell_unshaped_persist` zregenerowany (pusty `persist_shapes` jest teraz na drucie).
5. `ServerReplyBody` wiąże kod z wynikiem: wyniki z własnym kodem (`Superseded`/`ActionSuperseded`,
   `RateLimited`, `AddonUnloaded`, `QueueOverflowed`, `StaleKey`/`StaleIdempotencyKey`,
   `QueueExpired`/`QueueWaitExpired`) nie przyjmują innego, taki kod nie stoi przy innym wyniku, `Ok`
   bez kodu, `retry_after_ms` tylko przy `RateLimited`; test
   `reply_error_code_and_retry_hint_follow_the_outcome`. Wektor `client_wake_reply` zregenerowany
   (`RateLimited` + `retry_after_ms`, bez kodu).

Poza blokerami: `AddonClientModuleRequest` / `AddonClientModuleChunk` odrzucają przy dekodowaniu SHA-256
innej długości niż 32 B i porcję ponad 512 KiB (`deserialize_with`; `codec-core/build.rs` traktuje
`serialize_with = "serde_bytes::serialize"` jako bstr), test `client_module_frames_refuse_bad_sizes`;
poprawiony komentarz `set_action_status` (`ActionSuperseded` nie jest ponawiany);
`docs/ADDON_BINARY_PROTOCOL_v1.md` opisuje rewizję 3 i nowe pola.


Po równoległej edycji `tentaflow-protocol-wasm/src/lib.rs` przez W7 (`atomic_batch_check`) sprawdzono, że
zmiany W1 są na miejscu: zbieranie i sprawdzanie `Handler::Client`, `ServerReply` z `set_action_status`,
`encodeUiPanelClose` z `open_intent`; `atomic_batch_check` W7 pozostał nietknięty.

## Trzecia runda przeglądu (2 blokery)

1. Zebrany w wasm `Handler::Client` przechodzi `validate()` i `validate_paths()` (te same dwie kontrole,
   co w przejściu Core), więc `include_state` spoza `__ui` jest odrzucany. Wektor
   `invalid_shell_client_include_state` (`data.tree_expanded`) w teście JS i w `client_module_vectors_decode_back`.
2. Projekcja wasm odrzuca jawny null w każdym polu, którego typ w schemacie nie jest `Value`: nowy
   `WireTy::Value` (plan z drutu `"Value"`) jest jedynym, przy którym null zostaje wartością; dotyczy pól
   komponentów, struktur inline i unii, także nieznanych kluczy. Wektor `invalid_rich_editor_null_path`
   (`version_map_path: null`) odrzucony przez `decodeComponentCbor`; istniejące wektory i testy
   `addon-app`, `js/protocol`, `js/sdk-runtime` zielone.

Poza blokerami: granice ramek modułu klienta są w jednym miejscu, `message_body::check_client_module_sha256`
i `check_client_module_chunk_data`, używanym przez typowany dekoder serde i przez `decodeMessageBody` w wasm
(`body.rs::check_client_module_frame`); test JS odrzuca SHA-256 31 B i porcję 512 KiB + 1.


Po odbiorze (runda 4): `body.rs::check_client_module_frame` wymaga, by `sha256` i `data` były obecne i
były bstr; `null`, tekst albo brak klucza są odrzucane, a nie czytane jako pusty bufor (test JS w
`ui-golden-vectors.test.js`, 20/20; wasm 1476 / 406 KB).
