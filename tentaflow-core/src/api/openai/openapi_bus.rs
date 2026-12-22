// =============================================================================
// Plik: api/openai/openapi_bus.rs
// Opis: Część specyfikacji OpenAPI opisujaca REST TentaBus (`/v1/bus/...`):
//       trasy rekordów (`api/bus_rest.rs`) i rejestru schematów
//       (`api/bus_schema_rest.rs`). Źródłem prawdy są handlery - każdy kod
//       błędu, nagłówek i limit tutaj wynika z ich kodu, a testy na dole pilnują
//       zgodności (trasy, $ref, kody błędów per operacja, nagłówki).
// =============================================================================

use serde_json::{json, Map, Value};

use crate::api::bus_rest::{
    CONSUME_RECORD_BYTE_ESTIMATE, DEFAULT_CONSUME_RECORDS, DEFAULT_CONSUME_WAIT_MS,
    MAX_COMMIT_BODY_BYTES, MAX_CONSUME_RECORDS, MAX_CONSUME_WAIT_MS, MAX_PUBLISH_RECORDS,
    MIN_CONSUME_BYTES,
};
use crate::api::bus_schema_rest::MAX_SCHEMA_REGISTER_BODY_BYTES;
use crate::api::openai::server::MAX_JSON_BODY_BYTES;
use crate::bus::replication::commit_forward::MAX_COMMIT_OFFSETS;
use crate::bus::schema_registry::registry::MAX_SUBJECT_NAME_LEN;
use crate::bus::schema_registry::{SchemaType, MAX_SCHEMA_TEXT_BYTES};
use crate::bus::topics::{MAX_ORG_ID_LEN, MAX_TOPIC_NAME_LEN};

/// Name of the OpenAPI tag every bus operation carries.
pub(super) const BUS_TAG: &str = "TentaBus";

/// Codes that arrive in the flat `{"error": "<code>"}` body of instance
/// resolution (`bus_rest::instance_error_response`), not in the nested
/// `{"error": {"type", "message", "code"}}` body.
const FLAT_CODES: [&str; 2] = ["bus_instance_not_found", "bus_instance_ambiguous"];

/// `error.code` values whose response carries `Retry-After` (checked against
/// `map_bus_error` and the `/v1` gate by the tests).
const RETRY_AFTER_CODES: [&str; 5] = [
    "rate_limit_exceeded",
    "rate_limit_error",
    "bus_not_leader",
    "bus_not_enough_replicas",
    "bus_partition_unavailable",
];

/// Codes of the `/v1` gate (401 and per-key rate limit), common to all operations.
const GATE_ROW_401_CODES: [&str; 3] = [
    "missing_api_key",
    "invalid_api_key",
    "api_key_verification_unavailable",
];

const TOPIC_PATTERN: &str = "^[a-z0-9][a-z0-9.-]{1,126}$";
const GROUP_PATTERN: &str = "^(k:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(\\.[a-z0-9][a-z0-9.-]{1,126})?|[a-z0-9][a-z0-9.-]{1,126})$";

/// Tag entry for the top-level `tags` array.
pub(super) fn bus_tag() -> Value {
    json!({
        "name": BUS_TAG,
        "description": "REST magistrali TentaBus: publikacja i odbiór rekordów (long-poll) oraz \
            rejestr schematów. Klucz użytkownika działa jako ten użytkownik (wymaga członkostwa w \
            organizacji `org_id`, uprawnień i ACL tematu). Klucz ogólny (general) działa jako \
            on sam: ma tylko prawa `read`/`write` nadane mu w ACL tematu (domyślnie brak dostępu, \
            nigdy `admin`, nigdy tematy zarezerwowane, nigdy auto-tworzenie) oraz - dla rejestru \
            schematów - zakres `bus_schema_registry` `read`/`write` nadany na parę \
            (instancja, organizacja). Uid klucza ogólnego (potrzebny w nazwie grupy konsumentów \
            `k:<uid>`) to `key_id` zwracane przy tworzeniu klucza; widać go też na liście kluczy \
            i w oknie wydania klucza TentaBus. Klucz grupowy (group) jest odrzucany: 400 przy \
            rekordach, 403 przy rejestrze. Polityki pól są dostępne tylko z panelu - nie mają REST."
    })
}

fn param(name: &str) -> Value {
    json!({ "$ref": format!("#/components/parameters/{name}") })
}

fn int32() -> Value {
    json!({ "type": "integer", "format": "int32" })
}

fn int64() -> Value {
    json!({ "type": "integer", "format": "int64" })
}

/// A `u32` on the wire: wider than int32, so `int64` with the real range.
fn uint32_as_int64() -> Value {
    json!({ "type": "integer", "format": "int64", "minimum": 0, "maximum": 4294967295u64 })
}

/// Reusable parameters (`components.parameters`).
pub(super) fn bus_parameters() -> Value {
    json!({
        "BusInstanceId": {
            "name": "instance_id", "in": "path", "required": true,
            "description": "Identyfikator instancji TentaBus, kształt `tentabus-<8 znaków hex>`. \
                Niepoprawny kształt -> 400; instancja wyłączona i nigdy niezainstalowana \
                odpowiadają tak samo (404 `bus_instance_not_found`).",
            "schema": { "type": "string", "pattern": "^tentabus-[0-9a-f]{8}$", "example": "tentabus-0a1b2c3d" }
        },
        "BusTopic": {
            "name": "topic", "in": "path", "required": true,
            "description": format!(
                "Nazwa tematu: `{TOPIC_PATTERN}` (2-{MAX_TOPIC_NAME_LEN} znaków), bez prefiksu `__`."),
            "schema": { "type": "string", "minLength": 2, "maxLength": MAX_TOPIC_NAME_LEN,
                "pattern": TOPIC_PATTERN, "example": "orders.created" }
        },
        "BusOrgId": {
            "name": "org_id", "in": "query", "required": true,
            "description": format!(
                "Organizacja, w której wykonywane jest wywołanie. Dla klucza ogólnego: 1-{MAX_ORG_ID_LEN} \
                 znaków `[a-z0-9.-]`, bez początkowego `_` i bez `..`; organizacja, w której klucz nie \
                 ma uprawnień, daje 403. Brak lub pusty -> 400."),
            "schema": { "type": "string", "minLength": 1, "example": "acme" }
        },
        "BusSchemaId": {
            "name": "schema_id", "in": "path", "required": true,
            "description": "Identyfikator schematu z pola `schema_id` odczytanego rekordu. Wartość nie \
                będąca liczbą bez znaku nie pasuje do trasy: 404 `endpoint_not_found`.",
            "schema": uint32_as_int64()
        },
        "BusSubject": {
            "name": "subject", "in": "path", "required": true,
            "description": format!("Nazwa subjectu rejestru: 1-{MAX_SUBJECT_NAME_LEN} znaków `[A-Za-z0-9._-]`."),
            "schema": { "type": "string", "minLength": 1, "maxLength": MAX_SUBJECT_NAME_LEN,
                "pattern": "^[A-Za-z0-9._-]+$", "example": "orders-value" }
        },
        "BusSchemaVersion": {
            "name": "version", "in": "path", "required": true,
            "description": "Numer wersji (dodatnia liczba całkowita, wersje zaczynają się od 1) albo `latest` \
                (najwyższa wersja niewycofana; gdy wycofany jest cały subject albo każda wersja - najnowsza). \
                Inna wartość -> 400.",
            "schema": { "type": "string", "pattern": "^(latest|[1-9][0-9]*)$", "example": "latest" }
        }
    })
}

fn nonneg_count(description: &str) -> Value {
    json!({ "type": "integer", "format": "int32", "minimum": 0, "description": description })
}

/// Reusable schemas (`components.schemas`).
pub(super) fn bus_schemas() -> Value {
    let schema_types: Vec<&str> = SchemaType::ALL.iter().map(|t| t.as_str()).collect();
    let compat = json!({ "type": "string", "enum": ["none", "backward", "forward", "full"] });
    json!({
        "BusError": {
            "description": "Standardowy błąd (schemat `Error`); przy `bus_partially_published` także `error.cause`, \
                `error.cause_status`, `error.acked`, `error.uncertain`, `error.record_partitions` i \
                `error.record_states`. `type` i `code` są \
                równe dla błędów handlera; brama /v1 (401/429) ma własne `code` (`missing_api_key`, \
                `invalid_api_key`, `api_key_verification_unavailable`, `rate_limit_exceeded`). Klient \
                powinien rozgałęzić się po `error.code`.",
            "allOf": [
                { "$ref": "#/components/schemas/Error" },
                { "type": "object", "properties": { "error": { "type": "object", "properties": {
                    "cause": {
                        "type": "string",
                        "description": "Tylko przy `bus_partially_published`: kod błędu kroku, który \
                            zawiódł (np. `bus_not_leader`, `rate_limit_error`, `bus_ack_timeout`, \
                            `internal_error`). Odpowiedź ma zawsze status 500 bez `Retry-After`."
                    },
                    "cause_status": {
                        "type": "integer",
                        "format": "int32",
                        "description": "Tylko przy `bus_partially_published`: status, jaki dostałby sam krok, \
                            który zawiódł (np. 503, 429, 504, 500). Przy 429 i 503 rekordy o stanie \
                            `not_stored` można wysłać ponownie po odczekaniu."
                    },
                    "acked": {
                        "type": "array",
                        "description": "Tylko przy `bus_partially_published`: partycje tematu, których rekordy \
                            są zapisane i potwierdzone tak, jak wymaga temat (`acks`). Nigdy partycje tematu \
                            DLQ. Tych rekordów nie wysyła się ponownie: powtórzenie całej paczki zapisze je \
                            drugi raz, chyba że temat odrzuca powtórzenia po kluczu idempotencji.",
                        "items": { "type": "object",
                            "properties": {
                                "partition": int32(),
                                "base_offset": int64(),
                                "accepted": int32()
                            },
                            "required": ["partition", "base_offset", "accepted"] }
                    },
                    "uncertain": {
                        "type": "array",
                        "items": int32(),
                        "description": "Tylko przy `bus_partially_published`: partycje tematu o nieznanym \
                            wyniku (lider mógł zapisać rekordy bez potwierdzenia replik, albo węzeł starszej \
                            wersji podał partycję jako zapisaną obok błędu). Nigdy partycje tematu DLQ. \
                            Decyzja o ponowieniu należy do wywołującego. Klucz idempotencji tematu nie \
                            chroni ponowienia: wpis deduplikacji powstaje dopiero po potwierdzeniu, więc może \
                            go jeszcze nie być."
                    },
                    "record_partitions": {
                        "type": "array",
                        "items": { "type": ["integer", "null"], "format": "int32" },
                        "description": "Tylko przy `bus_partially_published`: partycja tematu, do której \
                            trafił każdy rekord żądania, w kolejności linii NDJSON. `null`: rekord nie \
                            trafił do żadnej partycji tematu albo nie wiadomo, czy trafił (odrzucony przez \
                            schemat albo pominięty jako powtórzenie, zob. `record_states`)."
                    },
                    "record_states": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["stored", "not_stored", "uncertain", "dlq", "duplicate"] },
                        "description": "Tylko przy `bus_partially_published`: los każdego rekordu żądania, \
                            w kolejności linii NDJSON. `stored`: zapisany w temacie i potwierdzony, nie \
                            wysyłać ponownie. `not_stored`: żaden węzeł go nie zapisał (także rekord \
                            odrzucony przez schemat, którego kopii w DLQ nie udało się zapisać), można \
                            wysłać ponownie, gdy `cause_status` to 429 lub 503. `uncertain`: mógł zostać \
                            zapisany w temacie albo w DLQ, ponowienie może go powielić, decyzja należy do \
                            wywołującego. `dlq`: odrzucony przez schemat, jego kopia jest w \
                            `__dlq.<temat>`; ponowne wysłanie zapisze drugą kopię. `duplicate`: pominięty \
                            przez klucz idempotencji tematu, bo ten klucz jest już zapisany albo niesie go \
                            wcześniejszy rekord tego żądania (ma on własny stan); nie wysyłać ponownie, bo \
                            inny lider partycji może go nie znać i zapisać drugą kopię."
                    }
                } } } }
            ],
            "example": { "error": {
                "type": "permission_error",
                "message": "this API key may not write messages of this topic for organisation 'acme'",
                "code": "permission_error"
            } }
        },
        "BusInstanceError": {
            "type": "object",
            "description": "Płaski błąd rozstrzygania instancji (`error` jest napisem, nie obiektem): \
                `bus_instance_not_found` (404) i `bus_instance_ambiguous` (409, tylko ścieżka \
                bez instancji - z listą `instances` i `message`).",
            "properties": {
                "error": { "type": "string", "enum": FLAT_CODES },
                "instances": { "type": "array", "items": { "type": "string" } },
                "message": { "type": "string" }
            },
            "required": ["error"],
            "example": {
                "error": "bus_instance_ambiguous",
                "instances": ["tentabus-0a1b2c3d", "tentabus-9f8e7d6c"],
                "message": "more than one TentaBus instance is enabled - address one explicitly: \
                    POST|GET /v1/bus/instances/{instance_id}/topics/{topic}/records"
            }
        },
        "BusPublishResult": {
            "type": "object",
            "properties": {
                "published": nonneg_count("Rekordy dopisane do logu (suma po partycjach)."),
                "schema_rejected": nonneg_count("Rekordy odłożone do DLQ (`validation = dlq`)."),
                "schema_dropped": nonneg_count("Rekordy odrzucone przez walidacje, których kopii w DLQ nie udało się zapisać - utracone."),
                "correlation_id": { "type": ["string", "null"], "description": "Identyfikator z nagłówka `X-Correlation-Id` albo null." },
                "correlation_ids": { "type": "array", "items": { "type": "string" }, "description": "Identyfikator korelacji każdego rekordu, w kolejności wysłania." }
            },
            "required": ["published", "schema_rejected", "schema_dropped", "correlation_id", "correlation_ids"],
            "example": {
                "published": 2, "schema_rejected": 0, "schema_dropped": 0, "correlation_id": null,
                "correlation_ids": ["0198f0aa-7c1e-7a55-9d3b-2f1c4a6b8e90", "0198f0aa-7c1e-7a55-9d3b-2f1c4a6b8e91"]
            }
        },
        "BusRecord": {
            "type": "object",
            "description": "Rekord odczytany z tematu. Bajty (`key`, wartości nagłówków, `payload`) są w base64 \
                (standard, z paddingiem). `headers` jest mapą: nagłówki o tej samej nazwie zlewają się w jeden.",
            "properties": {
                "topic": { "type": "string" },
                "partition": int32(),
                "offset": int64(),
                "timestamp_ms": { "type": "integer", "format": "int64", "description": "Czas rekordu, ms od epoki Unix." },
                "key": { "type": ["string", "null"], "description": "Klucz w base64 albo null." },
                "headers": { "type": "object", "additionalProperties": { "type": "string", "description": "Wartość w base64." } },
                "payload": { "type": "string", "description": "Treść w base64." },
                "schema_id": {
                    "type": "integer", "format": "int64", "minimum": 0, "maximum": 4294967295u64,
                    "description": "Id schematu, pod którym zapisano treść (0 = brak). Przy temacie binarnym z regułą ukrywającą pola - id podschematu czytelnika (`.../schemas/{schema_id}`); 0 przy pustej treści = rekord wstrzymany."
                }
            },
            "required": ["topic", "partition", "offset", "timestamp_ms", "key", "headers", "payload", "schema_id"]
        },
        "BusConsumeResult": {
            "type": "object",
            "properties": { "records": { "type": "array", "items": { "$ref": "#/components/schemas/BusRecord" } } },
            "required": ["records"],
            "example": { "records": [ {
                "topic": "orders.created", "partition": 0, "offset": 41, "timestamp_ms": 1764500000000_i64,
                "key": "b3JkLTE=", "headers": { "source": "ZXJw" }, "payload": "eyJpZCI6MX0=", "schema_id": 0
            } ] }
        },
        "BusRecordSchema": {
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "schema_type": { "type": "string", "enum": schema_types },
                "version": int32(),
                "schema_id": { "allOf": [uint32_as_int64()], "description": "`schema_ref_id` - to samo co w rekordzie." },
                "derived": { "type": "boolean", "description": "true, gdy to podschemat wyprowadzony z reguły ukrywającej pola czytelnika." },
                "schema": { "type": "string", "description": "Tekst schematu." }
            },
            "required": ["subject", "schema_type", "version", "schema_id", "derived", "schema"]
        },
        "BusSchemaRegisterRequest": {
            "type": "object",
            "description": "Nieznane pola są odrzucane (400).",
            "properties": {
                "schema_type": { "type": "string", "enum": schema_types },
                "schema_text": { "type": "string", "description": format!("Tekst schematu, najwyżej {MAX_SCHEMA_TEXT_BYTES} bajtów.") },
                "compatibility": {
                    "allOf": [compat.clone()],
                    "description": "Tylko przy pierwszej rejestracji subjectu (domyślnie `backward`); dla istniejącego subjectu musi być równe zapisanemu trybowi, inaczej 400 - zmiana przez PUT .../compatibility."
                }
            },
            "required": ["schema_type", "schema_text"],
            "additionalProperties": false
        },
        "BusSchemaRegisterResult": {
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "version": int32(),
                "schema_ref_id": uint32_as_int64(),
                "deduplicated": { "type": "boolean", "description": "true - identyczna treść jest już zarejestrowana, zwrócono istniejąca wersje (200 zamiast 201)." },
                "old_spelling_kept": { "type": "array", "items": { "type": "string" }, "description": "Obecne tylko, gdy niepuste: pisownie z zabronionymi znakami, które poprzednia wersja i zapisane rekordy nadal mają." },
                "old_spelling_kept_total": int32()
            },
            "required": ["subject", "version", "schema_ref_id", "deduplicated"]
        },
        "BusSchemaSubject": {
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "schema_type": { "type": "string", "enum": schema_types },
                "compatibility": compat,
                "deprecated_at_ms": { "type": ["integer", "null"], "format": "int64" },
                "latest_version": { "type": ["integer", "null"], "format": "int32", "description": "Najwyższa wersja w ogóle (także wycofana); `latest` w ścieżkach to najwyższa niewycofana." },
                "created_at_ms": int64(),
                "updated_at_ms": int64()
            },
            "required": ["subject", "schema_type", "compatibility", "deprecated_at_ms", "latest_version", "created_at_ms", "updated_at_ms"]
        },
        "BusSchemaVersionInfo": {
            "type": "object",
            "properties": {
                "version": int32(),
                "schema_ref_id": uint32_as_int64(),
                "content_hash": { "type": "string" },
                "created_at_ms": int64(),
                "deprecated_at_ms": { "type": ["integer", "null"], "format": "int64" }
            },
            "required": ["version", "schema_ref_id", "content_hash", "created_at_ms", "deprecated_at_ms"]
        },
        "BusSchemaVersionBody": {
            "type": "object",
            "properties": {
                "subject": { "type": "string" },
                "version": int32(),
                "schema_ref_id": uint32_as_int64(),
                "content_hash": { "type": "string" },
                "created_at_ms": int64(),
                "schema_text": { "type": "string" }
            },
            "required": ["subject", "version", "schema_ref_id", "content_hash", "created_at_ms", "schema_text"]
        },
        "BusCommitRequest": {
            "type": "object",
            "description": "Offsety do zatwierdzenia po odczycie z `commit=manual`. Nieznane pola są odrzucane (400).",
            "properties": {
                "offsets": {
                    "type": "array", "minItems": 1, "maxItems": MAX_COMMIT_OFFSETS,
                    "description": "Co najwyżej raz każda partycja.",
                    "items": { "$ref": "#/components/schemas/BusCommitOffset" }
                }
            },
            "required": ["offsets"],
            "additionalProperties": false,
            "example": { "offsets": [ { "partition": 0, "offset": 42 }, { "partition": 1, "offset": 7 } ] }
        },
        "BusCommitOffset": {
            "type": "object",
            "properties": {
                "partition": { "type": "integer", "format": "int32", "minimum": 0 },
                "offset": {
                    "type": "integer", "format": "int64", "minimum": 0,
                    "description": "Następny offset do odczytu, czyli offset ostatnio przetworzonego rekordu + 1. \
                        Nie może być większy niż koniec, który konsument może odczytać (high watermark partycji)."
                }
            },
            "required": ["partition", "offset"],
            "additionalProperties": false
        },
        "BusCommitResult": {
            "type": "object",
            "properties": {
                "committed": {
                    "type": "array",
                    "description": "Offset grupy PO wywołaniu, dla każdej wskazanej partycji, w kolejności partycji. \
                        Przy offsecie niższym lub równym zatwierdzonemu nic się nie zmienia i widać to tutaj.",
                    "items": { "$ref": "#/components/schemas/BusCommitOffset" }
                }
            },
            "required": ["committed"],
            "example": { "committed": [ { "partition": 0, "offset": 42 }, { "partition": 1, "offset": 7 } ] }
        },
        "BusCborPublishInput": {
            "type": "object",
            "description": "Treść `application/cbor`: mapa CBOR o kluczach całkowitych. Poziom główny: \
                0 = `topic` (tekst, wymagany, ale ignorowany - liczy się temat ze ścieżki), \
                1 = `records` (tablica, wymagana), \
                2 = `create_if_missing` (bool lub null, opcjonalny; w CBOR liczy się to pole, nie parametr zapytania), \
                3 = identyfikator instancji (opcjonalny, ignorowany - liczy się instancja ze ścieżki). \
                Rekord: 0 = klucz (bajty lub null, opcjonalny), \
                1 = nagłówki (tablica, wymagana, może być pusta; element to mapa 0 = nazwa tekst, 1 = wartość bajty), \
                2 = treść (bajty, wymagana). \
                Ten schemat jest opisem dla człowieka; bajty CBOR nie są JSON-em.",
            "additionalProperties": true
        }
    })
}

/// One documented error response: status, prose, and the `error.code` values
/// the handlers can put there. `x-error-codes` is what the coverage tests read.
type ErrorRow = (u16, &'static str, &'static [&'static str]);

fn errors_object(rows: &[ErrorRow], echo_correlation_id: bool) -> Map<String, Value> {
    let mut out = Map::new();
    for (status, description, codes) in rows {
        let has_flat = codes.iter().any(|c| FLAT_CODES.contains(c));
        let has_nested = codes.iter().any(|c| !FLAT_CODES.contains(c));
        let schema = match (has_nested, has_flat) {
            (true, true) => json!({ "oneOf": [
                { "$ref": "#/components/schemas/BusError" },
                { "$ref": "#/components/schemas/BusInstanceError" }
            ] }),
            (false, true) => json!({ "$ref": "#/components/schemas/BusInstanceError" }),
            _ => json!({ "$ref": "#/components/schemas/BusError" }),
        };
        let mut response = json!({
            "description": description,
            "content": { "application/json": { "schema": schema } },
            "x-error-codes": codes
        });
        let mut headers = Map::new();
        if codes.iter().any(|c| RETRY_AFTER_CODES.contains(c)) {
            headers.insert(
                "Retry-After".to_string(),
                json!({
                    "description": format!(
                        "Sekundy do ponowienia; wysyłany tylko z kodami: {}. Inne kody tego statusu go \
                         nie mają (także `bus_partially_published`).",
                        RETRY_AFTER_CODES.join(", ")),
                    "schema": { "type": "integer", "format": "int32", "minimum": 1 }
                }),
            );
        }
        if echo_correlation_id {
            headers.insert("X-Correlation-Id".to_string(), correlation_id_header());
        }
        if !headers.is_empty() {
            response["headers"] = Value::Object(headers);
        }
        out.insert(status.to_string(), response);
    }
    out
}

fn correlation_id_header() -> Value {
    json!({
        "description": "Odbicie poprawnego nagłówka `X-Correlation-Id` żądania, także w odpowiedzi z błędem \
            (brak, gdy go nie wysłano lub był niepoprawny).",
        "schema": { "type": "string" }
    })
}

const R_401: ErrorRow = (
    401,
    "Brak lub niepoprawny klucz API (brama /v1). `authentication_error` to zabezpieczenie handlera \
     przy braku podmiotu uwierzytelnienia.",
    &[
        GATE_ROW_401_CODES[0],
        GATE_ROW_401_CODES[1],
        GATE_ROW_401_CODES[2],
        "authentication_error",
    ],
);

const R_403: ErrorRow = (
    403,
    "Brak uprawnień: klucz ogólny bez prawa `read`/`write` do tematu w tej organizacji (albo grupa \
     konsumenta nie należy do klucza), użytkownik spoza organizacji, odmowa autoryzatora, \
     wyłączone auto-tworzenie tematów w organizacji, reguła ukrywania pól bez reguły ogólnotematowej \
     dla klucza.",
    &["permission_error"],
);

const R_REGISTRY_403: ErrorRow = (
    403,
    "Brak uprawnień: klucz inny niż ogólny (użytkownika lub grupowy) albo klucz ogólny bez zakresu \
     `bus_schema_registry` odpowiedniego rodzaju (`read`/`write`) dla pary instancja+organizacja; \
     odczyt tekstu schematu Avro/Protobuf/Thrift, który reguła odczytu ukrywa w jakimś temacie.",
    &["permission_error"],
);

const R_411: ErrorRow = (
    411,
    "Brak `Content-Length`: treść żądania musi go deklarować (treść chunked jest odrzucana).",
    &["length_required"],
);

const R_429_REGISTRY: ErrorRow = (
    429,
    "Limit żądań klucza (brama /v1).",
    &["rate_limit_exceeded"],
);

fn with_errors(mut op: Value, rows: &[ErrorRow], echo_correlation_id: bool) -> Value {
    let responses = op["responses"].as_object_mut().expect("responses object");
    responses.extend(errors_object(rows, echo_correlation_id));
    op
}

fn too_large_row_text() -> String {
    format!(
        "`request_too_large`: deklarowany `Content-Length` przekracza {MAX_JSON_BODY_BYTES} bajtów."
    )
}

/// The 409 row of the instance-less shortcut, which adds the ambiguity error.
fn legacy_409(base: &str, codes: &'static [&'static str]) -> Vec<ErrorRow> {
    vec![(
        409,
        Box::leak(
            format!(
                "{base} `bus_instance_ambiguous`: włączonych instancji TentaBus jest więcej niż jedna \
                 (płaski błąd z listą `instances`)."
            )
            .into_boxed_str(),
        ),
        codes,
    )]
}

fn records_publish_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Złe żądanie: nieznany lub zdublowany parametr zapytania, brak `org_id`, niepoprawny \
             `X-Correlation-Id`, treść nie jest poprawnym NDJSON/CBOR/base64, pusta paczka, paczka \
             ponad limit rekordów, klucz grupowy, niepoprawna nazwa tematu lub instancji, naruszenie \
             schematu lub polityki pól, brak klucza deduplikacji tam, gdzie jest wymagany.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje (bez `create_if_missing`) albo instancja nie istnieje/jest wyłączona \
             (płaski błąd `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`conflict_error`: temat powstał równolegle przy `create_if_missing` (temat już istnieje). \
             `bus_environment_mismatch`: temat należy do innego środowiska niż ten węzeł, nic nie \
             zapisano. `bus_replication_needs_mesh`: temat potwierdza zapis dopiero na co najmniej dwóch \
             kopiach, a ten węzeł działa bez mesh i trzyma jedną, nic nie zapisano. Bez `Retry-After`: \
             ponowienie na tym węźle da tę samą odmowę.",
            &[
                "conflict_error",
                "bus_environment_mismatch",
                "bus_replication_needs_mesh",
            ],
        ),
        R_411,
        (
            413,
            "`payload_too_large`: rekord przekracza dozwolony rozmiar. `request_too_large`: deklarowany \
             `Content-Length` przekracza limit żądania.",
            &["payload_too_large", "request_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit żądań klucza (brama /v1). `rate_limit_error`: throttling lub \
             limit busa. `quota_exceeded`: kwota organizacji (rozmiar żądania, liczba tematów/partycji, \
             łącznie bajtów) - bez `Retry-After`.",
            &["rate_limit_exceeded", "rate_limit_error", "quota_exceeded"],
        ),
        (
            500,
            "Błąd wewnętrzny. `bus_partially_published` (bez `Retry-After`, jakakolwiek przyczyna): część \
             paczki jest zapisana (`error.acked`), część ma nieznany wynik (`error.uncertain`) albo \
             rekordy odrzucone przez schemat trafiły do DLQ, także gdy w temacie nic nie zapisano, albo \
             klucz idempotencji pominął rekord jako powtórzenie. Krok, \
             który zawiódł, ma kod `error.cause` i status `error.cause_status`, a los każdego rekordu \
             podaje `error.record_states`. Całej paczki nie ponawia się: przy `cause_status` 429 lub 503 \
             wysyła się ponownie tylko rekordy o stanie `not_stored`; rekordów `duplicate` nigdy.",
            &["internal_error", "bus_partially_published"],
        ),
        (
            502,
            "Lider partycji zawiódł po swojej stronie (bez `Retry-After`).",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Nic nie zapisano, ponowienie za chwilę jest bezpieczne (`Retry-After: 1`): brak lidera, za mało \
             replik w sync, partycja niedostępna. Ten sam stan po zapisie części paczki albo kopii \
             rekordu w DLQ to 500 `bus_partially_published`. `internal_error` (bez `Retry-After`): baza niedostępna albo \
             instancja nie działa na tym węźle.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Wynik nie jest znany, zapis mógł dojść do skutku (brak `Retry-After`). Ponowienie może zapisać \
             rekordy drugi raz, także przy kluczu idempotencji: wpis deduplikacji powstaje dopiero po \
             potwierdzeniu zapisu. Ten sam stan po zapisie części paczki to 500 `bus_partially_published`.",
            &["bus_forward_outcome_unknown", "bus_ack_timeout"],
        ),
    ]
}

fn records_commit_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Złe żądanie: nieznany lub zdublowany parametr, brak `org_id` lub `group`, niepoprawny JSON lub \
             nieznane pole treści, pusta lista offsetów lub ponad limit, partycja wymieniona dwa razy lub \
             nieistniejąca w temacie, offset za końcem logu partycji (nic nie zapisano), klucz grupowy, \
             niepoprawna nazwa tematu, instancji lub grupy.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje albo instancja nie istnieje/jest wyłączona (płaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`bus_group_paused`: grupa jest wstrzymana przez operatora; zatwierdzenie jest odrzucone, a rekordy \
             zostana odczytane ponownie po wznowieniu. `bus_environment_mismatch`: temat należy do innego \
             środowiska niż ten węzeł, nic nie zatwierdzono. Bez `Retry-After`: ponowienie na tym węźle da \
             tę samą odmowę.",
            &["bus_group_paused", "bus_environment_mismatch"],
        ),
        R_411,
        (
            413,
            "`payload_too_large`: treść przekracza limit zatwierdzenia. `request_too_large`: deklarowany \
             `Content-Length` przekracza limit żądania.",
            &["payload_too_large", "request_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit żądań klucza (brama /v1). `rate_limit_error`: throttling busa.",
            &["rate_limit_exceeded", "rate_limit_error"],
        ),
        (500, "Błąd wewnętrzny.", &["internal_error"]),
        (
            502,
            "Lider partycji zawiódł po swojej stronie.",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Ponowienie tego samego wywołania jest bezpieczne (`Retry-After: 1`; przy temacie z wieloma liderami \
             część partycji mogła już zostać zatwierdzona): brak lidera, za mało replik, partycja niedostępna \
             (także offset zapisany, ale jeszcze niewidoczny dla konsumentów) albo - w trakcie aktualizacji klastra - lider w starszej wersji bez obsługi \
             trybu `manual` (`bus_not_leader`, do czasu aktualizacji wszystkich węzłów). `internal_error` \
             (bez `Retry-After`): baza niedostępna albo instancja nie działa na tym węźle.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Zatwierdzenie przekazane liderowi na innym węźle, odpowiedź nie wróciła: mogło zostać wykonane. \
             Zatwierdzenie jest idempotentne - powtórz je z tymi samymi offsetami (część partycji mogła zostać \
             zatwierdzona).",
            &["bus_forward_outcome_unknown"],
        ),
    ]
}

fn records_consume_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Złe żądanie: nieznany lub zdublowany parametr, brak `org_id` lub `group`, `max_records`/`wait_ms` \
             nie są liczbami, klucz grupowy, niepoprawna nazwa tematu, instancji lub grupy.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje albo instancja nie istnieje/jest wyłączona (płaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`bus_group_paused`: grupa jest wstrzymana przez operatora do wznowienia. `conflict_error`: \
             konflikt offsetu. `bus_environment_mismatch`: temat należy do innego środowiska niż ten węzeł, \
             nic nie odczytano. Bez `Retry-After`: ponowienie na tym węźle da tę samą odmowę.",
            &[
                "bus_group_paused",
                "conflict_error",
                "bus_environment_mismatch",
            ],
        ),
        (
            413,
            "`payload_too_large`: odczyt przekazany do lidera na innym węźle, a pierwszy rekord nie mieści się \
             w jednej odpowiedzi między węzłami.",
            &["payload_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit żądań klucza (brama /v1). `rate_limit_error`: throttling busa.",
            &["rate_limit_exceeded", "rate_limit_error"],
        ),
        (500, "Błąd wewnętrzny.", &["internal_error"]),
        (
            502,
            "Lider partycji zawiódł po swojej stronie.",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Brak lidera / za mało replik / partycja niedostępna (`Retry-After: 1`, nic nie odczytano) albo \
             `internal_error` (baza niedostępna, instancja nie działa na tym węźle; bez `Retry-After`). \
             Przy `commit=manual` w trakcie aktualizacji klastra: lider w starszej wersji nie obsługuje trybu \
             `manual` i odpowiada `bus_not_leader`, dopóki wszystkie węzły nie zostana zaktualizowane.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Odczyt przekazany do lidera na innym węźle, odpowiedź nie wróciła. Przy `commit=auto` odczyt mógł \
             pobrać i zatwierdzić rekordy, których wywołujący nie zobaczył (sprawdź offsety grupy przed dalszym \
             czytaniem). Przy `commit=manual` nic nie zatwierdzono - powtórz odczyt.",
            &["bus_forward_outcome_unknown"],
        ),
    ]
}

fn record_schema_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Złe żądanie: nieznany lub zdublowany parametr, brak `org_id`, klucz grupowy, niepoprawna nazwa \
             tematu lub instancji.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "`not_found_error`: temat lub schemat nie istnieje. `bus_instance_not_found`: instancja nie \
             istnieje/jest wyłączona (płaski błąd). `endpoint_not_found`: `schema_id` nie jest liczbą bez znaku, \
             więc ścieżka nie pasuje do żadnej trasy.",
            &["not_found_error", "bus_instance_not_found", "endpoint_not_found"],
        ),
        R_429_REGISTRY,
        (500, "Błąd wewnętrzny.", &["internal_error"]),
        (
            503,
            "Baza niedostępna albo instancja nie działa na tym węźle.",
            &["internal_error"],
        ),
    ]
}

fn registry_rows(row_400: &'static str, body_route: bool) -> Vec<ErrorRow> {
    let mut rows: Vec<ErrorRow> = vec![
        (400, row_400, &["invalid_request_error"]),
        R_401,
        R_REGISTRY_403,
        (
            404,
            "Subject lub wersja nie istnieje albo instancja nie istnieje/jest wyłączona (płaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
    ];
    if body_route {
        rows.push(R_411);
        rows.push((
            413,
            "`payload_too_large`: treść przekracza limit rejestru (liczony po `Content-Length` i po faktycznie \
             odczytanych bajtach). `request_too_large`: deklarowany `Content-Length` przekracza limit żądania.",
            &["payload_too_large", "request_too_large"],
        ));
    }
    rows.extend([
        R_429_REGISTRY,
        (500, "Błąd wewnętrzny.", &["internal_error"] as &[&str]),
        (
            503,
            "Baza niedostępna albo instancja nie działa na tym węźle.",
            &["internal_error"],
        ),
    ]);
    rows
}

fn registry_scope_note() -> String {
    "Wymaga klucza ogólnego z zakresem `bus_schema_registry` \
     (zasób = para instancja+organizacja), prawo `read` lub `write` - osobne, żadne nie wynika z drugiego. \
     Klucz użytkownika lub grupowy -> 403. Zakres jest sprawdzany przed wyszukaniem instancji."
        .to_string()
}

fn records_ops() -> Value {
    let create_param = json!({
        "name": "create_if_missing", "in": "query", "required": false,
        "description": "`true` lub `1` = utwórz temat, jeśli nie istnieje; każda inna wartość = nie. \
            Dla treści CBOR liczy się pole 2 treści, nie ten parametr.",
        "schema": { "type": "string", "enum": ["true", "1", "false", "0"] }
    });
    let correlation_param = json!({
        "name": "X-Correlation-Id", "in": "header", "required": false,
        "description": format!(
            "1-{} znaków ASCII `[A-Za-z0-9._:-]`, zaczyna się od litery lub cyfry; nadawany rekordom bez \
             własnego nagłówka `correlation-id`. Niepoprawny -> 400.",
            tentaflow_protocol::bus::CORRELATION_ID_MAX_LEN),
        "schema": { "type": "string", "maxLength": tentaflow_protocol::bus::CORRELATION_ID_MAX_LEN }
    });
    let commit_mode_param = json!({
        "name": "commit", "in": "query", "required": false,
        "description": "`auto` (domyślnie): odczyt zatwierdza zwrócone rekordy zanim odpowie (najwyżej raz). \
            `manual`: odczyt niczego nie zatwierdza; pozycja grupy to jej zatwierdzony offset, który zmienia \
            wyłącznie `busCommitOffsets`, więc kolejny odczyt bez zatwierdzenia zwraca te same rekordy \
            (co najmniej raz). Inna wartość -> 400.",
        "schema": { "type": "string", "enum": ["auto", "manual"], "default": "auto" }
    });
    let group_param = json!({
        "name": "group", "in": "query", "required": true,
        "description": "Grupa konsumentów (wymagana, niepusta). Grupa użytkownika: nazwa jak nazwa tematu. \
            Klucz ogólny czyta i zatwierdza wyłącznie w grupach `k:<uid klucza>` lub `k:<uid klucza>.<nazwa>`; \
            uid to `key_id` zwracane przy tworzeniu klucza (widoczne też na liście kluczy i w oknie wydania \
            klucza TentaBus). Cudza grupa -> 403, niepoprawna nazwa -> 400.",
        "schema": { "type": "string", "pattern": GROUP_PATTERN,
            "example": "k:7c9e6679-7425-40de-944b-e07fc1f90ae7.workers" }
    });
    let max_records_param = json!({
        "name": "max_records", "in": "query", "required": false,
        "description": format!(
            "Najwyżej tyle rekordów. Domyślnie {DEFAULT_CONSUME_RECORDS}; wartość spoza 1..{MAX_CONSUME_RECORDS} \
             jest przycinana do tego zakresu (0 daje 1). Nie liczba -> 400."),
        "schema": { "type": "integer", "format": "int32", "default": DEFAULT_CONSUME_RECORDS,
            "minimum": 1, "maximum": MAX_CONSUME_RECORDS }
    });
    let wait_param = json!({
        "name": "wait_ms", "in": "query", "required": false,
        "description": format!(
            "Jak długo czekać na rekordy (ms). Domyślnie {DEFAULT_CONSUME_WAIT_MS}; wartość powyżej \
             {MAX_CONSUME_WAIT_MS} jest przycinana do {MAX_CONSUME_WAIT_MS}; 0 = bez czekania. Nie liczba -> 400."),
        "schema": { "type": "integer", "format": "int32", "default": DEFAULT_CONSUME_WAIT_MS,
            "minimum": 0, "maximum": MAX_CONSUME_WAIT_MS }
    });

    let publish_description = format!(
        "Dopisuje paczkę rekordów do tematu. Treść: `application/x-ndjson` (domyślnie - każdy \
         Content-Type inny niż `application/cbor*` jest czytany jako NDJSON) albo `application/cbor`. \
         Jedna linia NDJSON = jeden rekord: `{{\"key\": <base64, opcjonalny>, \"headers\": {{\"nazwa\": \
         \"<base64>\"}}, \"payload_b64\": \"<base64>\"}}` (wymagane tylko `payload_b64`; puste linie są \
         pomijane; `headers` to obiekt JSON, więc dwóch nagłówków o tej samej nazwie nie da się wysłać). \
         Paczka: 1-{MAX_PUBLISH_RECORDS} rekordów. Żądanie musi deklarować `Content-Length` (najwyżej \
         {MAX_JSON_BODY_BYTES} bajtów). Temat musi istnieć, chyba że `create_if_missing` \
         (auto-tworzenie to akcja administracyjna - klucz ogólny jej nie ma i dostanie 403). \
         Uprawnienie klucza ogólnego (`write` w ACL tematu) jest sprawdzane przed wyszukaniem instancji, \
         więc klucz bez prawa dostaje to samo 403 niezależnie od ścieżki. W klastrze dowolny węzeł \
         przekazuje żądanie liderowi partycji. Nagłówek `X-Correlation-Id` jest odbijany w odpowiedzi, \
         także w błędach."
    );
    let publish = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Publikacja paczki rekordów",
            "description": publish_description,
            "operationId": "busPublishRecords",
            "parameters": [
                param("BusInstanceId"), param("BusTopic"), param("BusOrgId"),
                create_param.clone(), correlation_param.clone()
            ],
            "requestBody": { "required": true, "content": {
                "application/x-ndjson": {
                    "schema": { "type": "string" },
                    "example": "{\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload_b64\":\"eyJpZCI6MX0=\"}\n{\"payload_b64\":\"eyJpZCI6Mn0=\"}\n"
                },
                "application/cbor": { "schema": { "$ref": "#/components/schemas/BusCborPublishInput" } }
            } },
            "responses": {
                "200": {
                    "description": "Paczka przyjęta. `published` może być mniejsze od liczby rekordów przy deduplikacji lub odrzuceniu przez schemat.",
                    "headers": { "X-Correlation-Id": correlation_id_header() },
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BusPublishResult" } } }
                }
            }
        }),
        &records_publish_rows(),
        true,
    );

    let consume_description = format!(
        "Jednorazowy odczyt tematu dla grupy konsumentów: serwer czeka do `wait_ms` na rekordy i zwraca do \
         `max_records`. Odczyt jest bezstanowy - zaczyna od zatwierdzonego offsetu grupy; nowa grupa zaczyna \
         od najwcześniejszego rekordu. **`commit=auto` (domyślnie): offsety zwróconych rekordów są \
         zatwierdzane, zanim odpowiedź zostanie wysłana.** Odpowiedź, która nie dotrze do klienta (zerwane \
         połączenie, przekroczony czas), oznacza utratę tych rekordów dla grupy na każdym węźle - semantyka \
         najwyżej raz. **`commit=manual`: nic nie jest zatwierdzane** - klient przetwarza rekordy i \
         zatwierdza je przez `busCommitOffsets` (offset ostatniego przetworzonego rekordu + 1 dla każdej \
         partycji); niezatwierdzony odczyt zwraca te same rekordy, więc zgubiona odpowiedź nic nie kosztuje \
         (semantyka co najmniej raz: duplikaty są możliwe po zgubionej odpowiedzi, po zgubionym \
         zatwierdzeniu i po zmianie lidera, która cofa ostatnie, jeszcze nie zreplikowane zatwierdzenia). \
         Bez potokowania w jednej grupie: zatwierdź to, co przetworzono, przed kolejnym odczytem, inaczej \
         odczytasz te same rekordy; dwa procesy czytające równolegle jedna grupę mogą dostać te same rekordy. \
         Limit czasu odczytu po stronie klienta musi być większy niż `wait_ms` plus ok. 5 s zapasu na \
         przekazanie żądania do lidera w klastrze. Pusta tablica `records` po upływie `wait_ms` to normalny \
         wynik. Kolejność między partycjami nie jest gwarantowana. Budżet bajtów jednego odczytu to \
         max(`max_records` x {CONSUME_RECORD_BYTE_ESTIMATE} B, {MIN_CONSUME_BYTES} B); gdy rekordy się nie \
         mieszczą, zwracane są tylko te, które się zmieściły (zawsze co najmniej jeden), a resztę dostarcza \
         kolejny odczyt. Rekordy są przefiltrowane regułami ukrywania pól wywołującego (dla klucza ogólnego - \
         reguła ogólnotematowa). Wymaga prawa `read` w ACL tematu. Semantyka co najmniej raz po awarii \
         lidera wymaga tematu z `acks=quorum` lub `acks=all`; przy `acks=leader` rekordy mogą zostać \
         pominięte po przejęciu przez inny węzeł (dotyczy też `commit=auto`). Tryb `manual` w klastrze w trakcie \
         aktualizacji wersji: lider bez obsługi tego trybu nie dostaje takiego odczytu (503 `bus_not_leader`, \
         powtórz później)."
    );
    let consume = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Odbiór rekordów (long-poll)",
            "description": consume_description,
            "operationId": "busConsumeRecords",
            "parameters": [
                param("BusInstanceId"), param("BusTopic"), param("BusOrgId"),
                group_param.clone(), max_records_param.clone(), wait_param.clone(),
                commit_mode_param.clone()
            ],
            "responses": {
                "200": {
                    "description": "Rekordy (może być pusta tablica).",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BusConsumeResult" } } }
                }
            }
        }),
        &records_consume_rows(),
        false,
    );

    let legacy_note = "Skrót bez segmentu instancji: instancja jest rozstrzygana jako jedyna włączona instancja \
        TentaBus (zero -> 404 `bus_instance_not_found`, wiele -> 409 `bus_instance_ambiguous` z listą \
        kandydatów). Dla klucza ogólnego instancja jest szukana dopiero, gdy klucz ma prawo do tematu \
        w którejkolwiek instancji.";
    let mut legacy_publish = publish.clone();
    legacy_publish = with_errors(
        legacy_publish,
        &legacy_409(
            "`conflict_error`: temat powstał równolegle przy `create_if_missing`. \
             `bus_environment_mismatch`: temat należy do innego środowiska niż ten węzeł. \
             `bus_replication_needs_mesh`: temat wymaga co najmniej dwóch kopii, a ten węzeł działa bez mesh.",
            &[
                "conflict_error",
                "bus_environment_mismatch",
                "bus_replication_needs_mesh",
                "bus_instance_ambiguous",
            ],
        ),
        true,
    );
    legacy_publish["operationId"] = json!("busPublishRecordsLegacy");
    legacy_publish["summary"] = json!("Publikacja paczki (skrót bez instancji)");
    legacy_publish["description"] = json!(format!("To samo co `busPublishRecords`. {legacy_note}"));
    legacy_publish["parameters"] = json!([
        param("BusTopic"),
        param("BusOrgId"),
        create_param,
        correlation_param
    ]);
    let mut legacy_consume = consume.clone();
    legacy_consume = with_errors(
        legacy_consume,
        &legacy_409(
            "`bus_group_paused`: grupa wstrzymana przez operatora. `conflict_error`: konflikt offsetu. \
             `bus_environment_mismatch`: temat należy do innego środowiska niż ten węzeł.",
            &[
                "bus_group_paused",
                "conflict_error",
                "bus_environment_mismatch",
                "bus_instance_ambiguous",
            ],
        ),
        false,
    );
    legacy_consume["operationId"] = json!("busConsumeRecordsLegacy");
    legacy_consume["summary"] = json!("Odbiór rekordów (skrót bez instancji)");
    legacy_consume["description"] = json!(format!(
        "To samo co `busConsumeRecords`, z tymi samymi gwarancjami dostarczenia. {legacy_note}"
    ));
    legacy_consume["parameters"] = json!([
        param("BusTopic"),
        param("BusOrgId"),
        group_param.clone(),
        max_records_param,
        wait_param,
        commit_mode_param
    ]);

    let commit_description = format!(
        "Zatwierdza offsety grupy po odczycie z `commit=manual`. `offset` to NASTĘPNY offset do odczytu \
         (offset ostatnio przetworzonego rekordu + 1); 1-{MAX_COMMIT_OFFSETS} partycji, każda co najwyżej raz. \
         Zatwierdzenie jest idempotentne: offset niższy lub równy zatwierdzonemu niczego nie zmienia i nie \
         jest błędem (odpowiedź podaje faktyczny zatwierdzony offset), więc zatwierdzenie można powtórzyć po \
         503 i po 504 z tymi samymi offsetami. Offset większy niż koniec, który konsument może odczytać \
         (high watermark partycji): gdy leży jeszcze w logu, ale nie jest widoczny dla konsumentów \
         (nie zreplikowany), odpowiedź to 503 z `Retry-After` (powtórz), a gdy jest za końcem logu - 400, \
         i nic nie jest zapisywane. Offset niższy lub równy zatwierdzonemu jest zawsze bez zmian, \
         niezależnie od końca. Dla tematu, którego partycje mają różnych liderów, każdy lider sprawdza i \
         zatwierdza swoje partycje osobno, po kolei: **503 i 504 mogą oznaczać, ze część partycji została \
         już zatwierdzona** - powtórzenie całego tego samego wywołania jest bezpieczne. Żądanie przyjmuje \
         tylko parametry `org_id` i `group` (inne -> 400) i musi \
         deklarować `Content-Length` (treść do {MAX_COMMIT_BODY_BYTES} bajtów). Wymaga prawa `read` w ACL \
         tematu i grupy jak odczyt (klucz ogólny: `k:<uid>[.nazwa]`); wstrzymana grupa daje 409. W klastrze \
         zatwierdzenie trafia do lidera każdej partycji; w trakcie aktualizacji wersji lider bez obsługi \
         trybu `manual` odpowiada 503 `bus_not_leader` (do czasu aktualizacji wszystkich węzłów). Po zmianie \
         lidera ostatnie zatwierdzenia, które nie zdążyły się zreplikować, mogą zniknąć - grupa odczyta te \
         rekordy ponownie. Przed administracyjnym resetem offsetu grupy wstrzymaj grupę: zatwierdzenie z \
         działającego konsumenta REST może nadpisać reset, a wstrzymana grupa odrzuca zatwierdzenia (409)."
    );
    let commit = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Zatwierdzenie offsetów po odczycie z commit=manual",
            "description": commit_description,
            "operationId": "busCommitOffsets",
            "parameters": [
                param("BusInstanceId"), param("BusTopic"), param("BusOrgId"), group_param.clone()
            ],
            "requestBody": { "required": true, "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/BusCommitRequest" }
            } } },
            "responses": {
                "200": {
                    "description": "Offsety grupy po wywołaniu.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BusCommitResult" } } }
                }
            }
        }),
        &records_commit_rows(),
        false,
    );
    let mut legacy_commit = with_errors(
        commit.clone(),
        &legacy_409(
            "`bus_group_paused`: grupa wstrzymana przez operatora. `bus_environment_mismatch`: temat należy \
             do innego środowiska niż ten węzeł.",
            &[
                "bus_group_paused",
                "bus_environment_mismatch",
                "bus_instance_ambiguous",
            ],
        ),
        false,
    );
    legacy_commit["operationId"] = json!("busCommitOffsetsLegacy");
    legacy_commit["summary"] = json!("Zatwierdzenie offsetów (skrót bez instancji)");
    legacy_commit["description"] = json!(format!("To samo co `busCommitOffsets`. {legacy_note}"));
    legacy_commit["parameters"] = json!([param("BusTopic"), param("BusOrgId"), group_param]);

    let record_schema = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Schemat rekordu tematu",
            "description": "Schemat, według którego czytelnik dekoduje rekord tematu binarnego: `schema_id` to pole \
                `schema_id` odczytanego rekordu. Gdy reguła wywołującego ukrywa pola, jest to podschemat tego, \
                co reguła pokazuje (`derived: true`), inaczej zarejestrowana wersja. Prawo: prawo do odczytu \
                tematu (`read` w ACL dla klucza ogólnego, sprawdzane przed wyszukaniem instancji). \
                Nie ma wariantu bez instancji.",
            "operationId": "busGetRecordSchema",
            "parameters": [param("BusInstanceId"), param("BusTopic"), param("BusSchemaId"), param("BusOrgId")],
            "responses": {
                "200": { "description": "Schemat.", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/BusRecordSchema" } } } }
            }
        }),
        &record_schema_rows(),
        false,
    );

    json!({
        "/v1/bus/instances/{instance_id}/topics/{topic}/records": { "post": publish, "get": consume },
        "/v1/bus/topics/{topic}/records": { "post": legacy_publish, "get": legacy_consume },
        "/v1/bus/instances/{instance_id}/topics/{topic}/commit": { "post": commit },
        "/v1/bus/topics/{topic}/commit": { "post": legacy_commit },
        "/v1/bus/instances/{instance_id}/topics/{topic}/schemas/{schema_id}": { "get": record_schema }
    })
}

fn registry_get(
    summary: &str,
    description: &str,
    op_id: &str,
    params: Vec<Value>,
    ok: Value,
    rows: &[ErrorRow],
) -> Value {
    with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": summary,
            "description": format!("{description} {}", registry_scope_note()),
            "operationId": op_id,
            "parameters": params,
            "responses": { "200": { "description": "OK", "content": { "application/json": { "schema": ok } } } }
        }),
        rows,
        false,
    )
}

fn registry_ops() -> Value {
    let read_rows = registry_rows(
        "Złe żądanie: nieznany lub zdublowany parametr zapytania, brak `org_id`, niepoprawny kształt instancji, \
         `version` nie jest `latest` ani dodatnią liczbą.",
        false,
    );
    let list_subjects = registry_get(
        "Lista subjectów rejestru",
        "Subjecty organizacji w instancji.",
        "busListSchemaSubjects",
        vec![param("BusInstanceId"), param("BusOrgId")],
        json!({ "type": "object", "properties": { "subjects": {
            "type": "array", "items": { "$ref": "#/components/schemas/BusSchemaSubject" } } },
            "required": ["subjects"] }),
        &read_rows,
    );
    let list_versions = registry_get(
        "Lista wersji subjectu",
        "Wersje zarejestrowane pod subjectem.",
        "busListSchemaVersions",
        vec![
            param("BusInstanceId"),
            param("BusSubject"),
            param("BusOrgId"),
        ],
        json!({ "type": "object", "properties": {
            "subject": { "type": "string" },
            "versions": { "type": "array", "items": { "$ref": "#/components/schemas/BusSchemaVersionInfo" } } },
            "required": ["subject", "versions"] }),
        &read_rows,
    );
    let get_version = registry_get(
        "Tekst schematu wersji",
        "Zwraca tekst schematu (`latest` = najwyższa wersja niewycofana; gdy wycofany jest cały subject albo \
         każda wersja - najnowsza). Schemat Avro/Protobuf/Thrift, który reguła odczytu klucza ukrywa w jakimś \
         temacie, nie jest wydawany w całości - 403 (czytaj go przez rekordy).",
        "busGetSchemaVersion",
        vec![param("BusInstanceId"), param("BusSubject"), param("BusSchemaVersion"), param("BusOrgId")],
        json!({ "$ref": "#/components/schemas/BusSchemaVersionBody" }),
        &read_rows,
    );
    let get_id = registry_get(
        "Identyfikator schematu wersji",
        "Zwraca `schema_ref_id` (to samo co `schema_id` w rekordach) bez tekstu schematu; `latest` jak wyżej.",
        "busGetSchemaRefId",
        vec![param("BusInstanceId"), param("BusSubject"), param("BusSchemaVersion"), param("BusOrgId")],
        json!({ "type": "object", "properties": {
            "subject": { "type": "string" }, "version": int32(), "schema_ref_id": uint32_as_int64() },
            "required": ["subject", "version", "schema_ref_id"] }),
        &read_rows,
    );

    let register = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Rejestracja schematu (nowa wersja)",
            "description": format!(
                "Rejestruje schemat pod subjectem (tworzy subject przy pierwszej rejestracji). 201 - powstała \
                 nowa wersja; 200 z `deduplicated: true` - identyczna treść jest już zarejestrowana. Odrzucane \
                 (400): zły `schema_type`/`compatibility`, nieznane pola, niezgodność z poprzednia wersja \
                 według trybu zgodności, inny typ niż subjectu, subject wycofany, tekst powyżej {MAX_SCHEMA_TEXT_BYTES} bajtów. \
                 Żądanie musi deklarować `Content-Length`; limit treści: {MAX_SCHEMA_REGISTER_BODY_BYTES} bajtów (413). {}",
                registry_scope_note()),
            "operationId": "busRegisterSchema",
            "parameters": [param("BusInstanceId"), param("BusSubject"), param("BusOrgId")],
            "requestBody": { "required": true, "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/BusSchemaRegisterRequest" },
                "example": { "schema_type": "json_schema", "schema_text": "{\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"integer\"}},\"required\":[\"id\"]}", "compatibility": "backward" }
            } } },
            "responses": {
                "200": { "description": "Identyczny schemat już istnieje (`deduplicated: true`).", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/BusSchemaRegisterResult" } } } },
                "201": { "description": "Utworzono nowa wersje.", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/BusSchemaRegisterResult" } } } }
            }
        }),
        &registry_rows(
            "Złe żądanie: niepoprawny JSON lub nieznane pole treści, zły `schema_type` lub `compatibility`, \
             schemat niezgodny z poprzednia wersja, złożoność porównania ponad limit, tekst schematu odrzucony.",
            true,
        ),
        false,
    );

    let set_compat = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Ustawienie trybu zgodności subjectu",
            "description": format!(
                "Zmienia tryb zgodności subjectu. Żądanie musi deklarować `Content-Length`; limit treści: \
                 {MAX_SCHEMA_REGISTER_BODY_BYTES} bajtów. {}", registry_scope_note()),
            "operationId": "busSetSchemaCompatibility",
            "parameters": [param("BusInstanceId"), param("BusSubject"), param("BusOrgId")],
            "requestBody": { "required": true, "content": { "application/json": {
                "schema": { "type": "object", "properties": { "compatibility": { "type": "string", "enum": ["none", "backward", "forward", "full"] } },
                    "required": ["compatibility"], "additionalProperties": false },
                "example": { "compatibility": "full" }
            } } },
            "responses": { "200": { "description": "Zapisano.", "content": { "application/json": { "schema": {
                "type": "object", "properties": { "subject": { "type": "string" }, "compatibility": { "type": "string" } },
                "required": ["subject", "compatibility"] } } } } }
        }),
        &registry_rows(
            "Złe żądanie: niepoprawny JSON, nieznane pole lub `compatibility` spoza none|backward|forward|full, \
             subject wycofany.",
            true,
        ),
        false,
    );

    let delete = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Usunięcie lub wycofanie subjectu / wersji",
            "description": format!(
                "Bez `version` usuwa (lub wycofuje) cały subject, z `version` - jedna wersje. `deprecate_only=true` \
                 tylko oznacza jako wycofane (subject nadal waliduje powiązane tematy, ale nie da się go \
                 powiązać z nowym tematem ani zarejestrować nowej wersji). `version=latest` nie jest dozwolone \
                 przy usuwaniu. Parametry `version` i `deprecate_only` istnieją tylko tutaj. {}",
                registry_scope_note()),
            "operationId": "busDeleteSchemaSubject",
            "parameters": [
                param("BusInstanceId"), param("BusSubject"), param("BusOrgId"),
                { "name": "version", "in": "query", "required": false,
                  "description": "Dodatni numer wersji. Brak = cały subject. `latest` -> 400.",
                  "schema": { "type": "integer", "format": "int32", "minimum": 1 } },
                { "name": "deprecate_only", "in": "query", "required": false,
                  "description": "`true`/`1` = tylko wycofaj; `false`/`0` = usuń. Inna wartość -> 400.",
                  "schema": { "type": "string", "enum": ["true", "1", "false", "0"], "default": "false" } }
            ],
            "responses": { "200": { "description": "Wykonano.", "content": { "application/json": { "schema": {
                "type": "object", "properties": {
                    "subject": { "type": "string" },
                    "removed_versions": { "type": "array", "items": int32() },
                    "deprecated": { "type": "boolean" } },
                "required": ["subject", "removed_versions", "deprecated"] } } } } }
        }),
        &registry_rows(
            "Złe żądanie: nieznany lub zdublowany parametr, brak `org_id`, `version` równe `latest` lub niepoprawne, \
             `deprecate_only` spoza true|false|1|0, twarde usunięcie subjectu nadal powiązanego z tematem (użyj `deprecate_only`).",
            false,
        ),
        false,
    );

    json!({
        "/v1/bus/instances/{instance_id}/schemas/subjects": { "get": list_subjects },
        "/v1/bus/instances/{instance_id}/schemas/subjects/{subject}": { "delete": delete },
        "/v1/bus/instances/{instance_id}/schemas/subjects/{subject}/versions": { "get": list_versions, "post": register },
        "/v1/bus/instances/{instance_id}/schemas/subjects/{subject}/versions/{version}": { "get": get_version },
        "/v1/bus/instances/{instance_id}/schemas/subjects/{subject}/versions/{version}/id": { "get": get_id },
        "/v1/bus/instances/{instance_id}/schemas/subjects/{subject}/compatibility": { "put": set_compat }
    })
}

/// All `/v1/bus` paths.
pub(super) fn bus_paths() -> Value {
    let mut paths = Map::new();
    for part in [records_ops(), registry_ops()] {
        if let Value::Object(map) = part {
            paths.extend(map);
        }
    }
    Value::Object(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::bus_schema_rest::SchemaRoute;
    use crate::api::openai::openapi::build_spec;
    use crate::api::openai::server::{bus_route, BusRoute};
    use std::collections::BTreeSet;

    const SAMPLE_INSTANCE: &str = "tentabus-0a1b2c3d";
    const HTTP_METHODS: [&str; 5] = ["get", "post", "put", "delete", "patch"];

    /// Every `/v1/bus` operation of the spec as `(METHOD, template, operation)`.
    fn bus_operations(spec: &Value) -> Vec<(String, String, Value)> {
        let mut out = Vec::new();
        for (template, item) in spec["paths"].as_object().unwrap() {
            if !template.starts_with("/v1/bus/") {
                continue;
            }
            for method in HTTP_METHODS {
                if let Some(op) = item.get(method) {
                    out.push((method.to_uppercase(), template.clone(), op.clone()));
                }
            }
        }
        out
    }

    /// Fills `{placeholders}` of a template with values that satisfy the
    /// parsers (`schema_id` numeric, `version` numeric).
    fn fill(template: &str) -> String {
        template
            .replace("{instance_id}", SAMPLE_INSTANCE)
            .replace("{topic}", "orders.created")
            .replace("{schema_id}", "7")
            .replace("{subject}", "orders-value")
            .replace("{version}", "3")
    }

    /// The operationId of a route. Exhaustive on purpose (no `_` arm): a new
    /// `BusRoute` or `SchemaRoute` variant does not compile until the spec
    /// has an operation for it and this table names it.
    fn operation_id(route: &BusRoute) -> &'static str {
        match route {
            BusRoute::Publish {
                instance: Some(_), ..
            } => "busPublishRecords",
            BusRoute::Publish { instance: None, .. } => "busPublishRecordsLegacy",
            BusRoute::Consume {
                instance: Some(_), ..
            } => "busConsumeRecords",
            BusRoute::Consume { instance: None, .. } => "busConsumeRecordsLegacy",
            BusRoute::Commit {
                instance: Some(_), ..
            } => "busCommitOffsets",
            BusRoute::Commit { instance: None, .. } => "busCommitOffsetsLegacy",
            BusRoute::RecordSchema { .. } => "busGetRecordSchema",
            BusRoute::Schema { route, .. } => match route {
                SchemaRoute::ListSubjects => "busListSchemaSubjects",
                SchemaRoute::ListVersions { .. } => "busListSchemaVersions",
                SchemaRoute::GetVersion { .. } => "busGetSchemaVersion",
                SchemaRoute::GetRefId { .. } => "busGetSchemaRefId",
                SchemaRoute::Register { .. } => "busRegisterSchema",
                SchemaRoute::SetCompatibility { .. } => "busSetSchemaCompatibility",
                SchemaRoute::Delete { .. } => "busDeleteSchemaSubject",
            },
        }
    }

    #[test]
    fn every_spec_operation_dispatches_to_its_own_route() {
        let spec = build_spec();
        let ops = bus_operations(&spec);
        assert_eq!(ops.len(), 14, "the bus surface is 14 operations");
        let mut seen_ids = BTreeSet::new();
        for (method, template, op) in &ops {
            let id = op["operationId"].as_str().expect("operationId");
            assert!(
                seen_ids.insert(id.to_string()),
                "duplicate operationId {id}"
            );
            let route = bus_route(method, &fill(template))
                .unwrap_or_else(|| panic!("{method} {template} reaches no bus route"));
            assert_eq!(operation_id(&route), id, "{method} {template}");
        }
    }

    // ---- error codes ------------------------------------------------------
}
