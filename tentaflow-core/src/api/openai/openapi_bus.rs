// =============================================================================
// Plik: api/openai/openapi_bus.rs
// Opis: Czesc specyfikacji OpenAPI opisujaca REST TentaBus (`/v1/bus/...`):
//       trasy rekordow (`api/bus_rest.rs`) i rejestru schematow
//       (`api/bus_schema_rest.rs`). Zrodlem prawdy sa handlery - kazdy kod
//       bledu, naglowek i limit tutaj wynika z ich kodu, a testy na dole pilnuja
//       zgodnosci (trasy, $ref, kody bledow per operacja, naglowki).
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
        "description": "REST magistrali TentaBus: publikacja i odbior rekordow (long-poll) oraz \
            rejestr schematow. Klucz uzytkownika dziala jako ten uzytkownik (wymaga czlonkostwa w \
            organizacji `org_id`, uprawnien i ACL tematu). Klucz ogolny (general) dziala jako \
            on sam: ma tylko prawa `read`/`write` nadane mu w ACL tematu (domyslnie brak dostepu, \
            nigdy `admin`, nigdy tematy zarezerwowane, nigdy auto-tworzenie) oraz - dla rejestru \
            schematow - zakres `bus_schema_registry` `read`/`write` nadany na pare \
            (instancja, organizacja). Uid klucza ogolnego (potrzebny w nazwie grupy konsumentow \
            `k:<uid>`) to `key_id` zwracane przy tworzeniu klucza; widac go tez na liscie kluczy \
            i w oknie wydania klucza TentaBus. Klucz grupowy (group) jest odrzucany: 400 przy \
            rekordach, 403 przy rejestrze. Polityki pol sa dostepne tylko z panelu - nie maja REST."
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
            "description": "Identyfikator instancji TentaBus, ksztalt `tentabus-<8 znakow hex>`. \
                Niepoprawny ksztalt -> 400; instancja wylaczona i nigdy niezainstalowana \
                odpowiadaja tak samo (404 `bus_instance_not_found`).",
            "schema": { "type": "string", "pattern": "^tentabus-[0-9a-f]{8}$", "example": "tentabus-0a1b2c3d" }
        },
        "BusTopic": {
            "name": "topic", "in": "path", "required": true,
            "description": format!(
                "Nazwa tematu: `{TOPIC_PATTERN}` (2-{MAX_TOPIC_NAME_LEN} znakow), bez prefiksu `__`."),
            "schema": { "type": "string", "minLength": 2, "maxLength": MAX_TOPIC_NAME_LEN,
                "pattern": TOPIC_PATTERN, "example": "orders.created" }
        },
        "BusOrgId": {
            "name": "org_id", "in": "query", "required": true,
            "description": format!(
                "Organizacja, w ktorej wykonywane jest wywolanie. Dla klucza ogolnego: 1-{MAX_ORG_ID_LEN} \
                 znakow `[a-z0-9.-]`, bez poczatkowego `_` i bez `..`; organizacja, w ktorej klucz nie \
                 ma uprawnien, daje 403. Brak lub pusty -> 400."),
            "schema": { "type": "string", "minLength": 1, "example": "acme" }
        },
        "BusSchemaId": {
            "name": "schema_id", "in": "path", "required": true,
            "description": "Identyfikator schematu z pola `schema_id` odczytanego rekordu. Wartosc nie \
                bedaca liczba bez znaku nie pasuje do trasy: 404 `endpoint_not_found`.",
            "schema": uint32_as_int64()
        },
        "BusSubject": {
            "name": "subject", "in": "path", "required": true,
            "description": format!("Nazwa subjectu rejestru: 1-{MAX_SUBJECT_NAME_LEN} znakow `[A-Za-z0-9._-]`."),
            "schema": { "type": "string", "minLength": 1, "maxLength": MAX_SUBJECT_NAME_LEN,
                "pattern": "^[A-Za-z0-9._-]+$", "example": "orders-value" }
        },
        "BusSchemaVersion": {
            "name": "version", "in": "path", "required": true,
            "description": "Numer wersji (dodatnia liczba calkowita, wersje zaczynaja sie od 1) albo `latest` \
                (najwyzsza wersja niewycofana; gdy wycofany jest caly subject albo kazda wersja - najnowsza). \
                Inna wartosc -> 400.",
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
            "description": "Standardowy blad (schemat `Error`) z opcjonalnym `error.acked`. `type` i `code` sa \
                rowne dla bledow handlera; brama /v1 (401/429) ma wlasne `code` (`missing_api_key`, \
                `invalid_api_key`, `api_key_verification_unavailable`, `rate_limit_exceeded`). Klient \
                powinien rozgalezic sie po `error.code`.",
            "allOf": [
                { "$ref": "#/components/schemas/Error" },
                { "type": "object", "properties": { "error": { "type": "object", "properties": {
                    "acked": {
                        "type": "array",
                        "description": "Tylko przy 500 `internal_error` po czesciowym zapisie paczki \
                            wielopartycyjnej: partycje, ktore juz sa w logu - nie wysylac ich ponownie.",
                        "items": { "type": "object",
                            "properties": {
                                "partition": int32(),
                                "base_offset": int64(),
                                "accepted": int32()
                            },
                            "required": ["partition", "base_offset", "accepted"] }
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
            "description": "Plaski blad rozstrzygania instancji (`error` jest napisem, nie obiektem): \
                `bus_instance_not_found` (404) i `bus_instance_ambiguous` (409, tylko sciezka \
                bez instancji - z lista `instances` i `message`).",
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
                "schema_rejected": nonneg_count("Rekordy odlozone do DLQ (`validation = dlq`)."),
                "schema_dropped": nonneg_count("Rekordy odrzucone przez walidacje, ktorych kopii w DLQ nie udalo sie zapisac - utracone."),
                "correlation_id": { "type": ["string", "null"], "description": "Identyfikator z naglowka `X-Correlation-Id` albo null." },
                "correlation_ids": { "type": "array", "items": { "type": "string" }, "description": "Identyfikator korelacji kazdego rekordu, w kolejnosci wyslania." }
            },
            "required": ["published", "schema_rejected", "schema_dropped", "correlation_id", "correlation_ids"],
            "example": {
                "published": 2, "schema_rejected": 0, "schema_dropped": 0, "correlation_id": null,
                "correlation_ids": ["0198f0aa-7c1e-7a55-9d3b-2f1c4a6b8e90", "0198f0aa-7c1e-7a55-9d3b-2f1c4a6b8e91"]
            }
        },
        "BusRecord": {
            "type": "object",
            "description": "Rekord odczytany z tematu. Bajty (`key`, wartosci naglowkow, `payload`) sa w base64 \
                (standard, z paddingiem). `headers` jest mapa: naglowki o tej samej nazwie zlewaja sie w jeden.",
            "properties": {
                "topic": { "type": "string" },
                "partition": int32(),
                "offset": int64(),
                "timestamp_ms": { "type": "integer", "format": "int64", "description": "Czas rekordu, ms od epoki Unix." },
                "key": { "type": ["string", "null"], "description": "Klucz w base64 albo null." },
                "headers": { "type": "object", "additionalProperties": { "type": "string", "description": "Wartosc w base64." } },
                "payload": { "type": "string", "description": "Tresc w base64." },
                "schema_id": {
                    "type": "integer", "format": "int64", "minimum": 0, "maximum": 4294967295u64,
                    "description": "Id schematu, pod ktorym zapisano tresc (0 = brak). Przy temacie binarnym z regula ukrywajaca pola - id podschematu czytelnika (`.../schemas/{schema_id}`); 0 przy pustej tresci = rekord wstrzymany."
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
                "derived": { "type": "boolean", "description": "true, gdy to podschemat wyprowadzony z reguly ukrywajacej pola czytelnika." },
                "schema": { "type": "string", "description": "Tekst schematu." }
            },
            "required": ["subject", "schema_type", "version", "schema_id", "derived", "schema"]
        },
        "BusSchemaRegisterRequest": {
            "type": "object",
            "description": "Nieznane pola sa odrzucane (400).",
            "properties": {
                "schema_type": { "type": "string", "enum": schema_types },
                "schema_text": { "type": "string", "description": format!("Tekst schematu, najwyzej {MAX_SCHEMA_TEXT_BYTES} bajtow.") },
                "compatibility": {
                    "allOf": [compat.clone()],
                    "description": "Tylko przy pierwszej rejestracji subjectu (domyslnie `backward`); dla istniejacego subjectu musi byc rowne zapisanemu trybowi, inaczej 400 - zmiana przez PUT .../compatibility."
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
                "deduplicated": { "type": "boolean", "description": "true - identyczna tresc jest juz zarejestrowana, zwrocono istniejaca wersje (200 zamiast 201)." },
                "old_spelling_kept": { "type": "array", "items": { "type": "string" }, "description": "Obecne tylko, gdy niepuste: pisownie z zabronionymi znakami, ktore poprzednia wersja i zapisane rekordy nadal maja." },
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
                "latest_version": { "type": ["integer", "null"], "format": "int32", "description": "Najwyzsza wersja w ogole (takze wycofana); `latest` w sciezkach to najwyzsza niewycofana." },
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
            "description": "Offsety do zatwierdzenia po odczycie z `commit=manual`. Nieznane pola sa odrzucane (400).",
            "properties": {
                "offsets": {
                    "type": "array", "minItems": 1, "maxItems": MAX_COMMIT_OFFSETS,
                    "description": "Co najwyzej raz kazda partycja.",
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
                    "description": "Nastepny offset do odczytu, czyli offset ostatnio przetworzonego rekordu + 1. \
                        Nie moze byc wiekszy niz koniec, ktory konsument moze odczytac (high watermark partycji)."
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
                    "description": "Offset grupy PO wywolaniu, dla kazdej wskazanej partycji, w kolejnosci partycji. \
                        Przy offsecie nizszym lub rownym zatwierdzonemu nic sie nie zmienia i widac to tutaj.",
                    "items": { "$ref": "#/components/schemas/BusCommitOffset" }
                }
            },
            "required": ["committed"],
            "example": { "committed": [ { "partition": 0, "offset": 42 }, { "partition": 1, "offset": 7 } ] }
        },
        "BusCborPublishInput": {
            "type": "object",
            "description": "Tresc `application/cbor`: mapa CBOR o kluczach calkowitych. Poziom glowny: \
                0 = `topic` (tekst, wymagany, ale ignorowany - liczy sie temat ze sciezki), \
                1 = `records` (tablica, wymagana), \
                2 = `create_if_missing` (bool lub null, opcjonalny; w CBOR liczy sie to pole, nie parametr zapytania), \
                3 = identyfikator instancji (opcjonalny, ignorowany - liczy sie instancja ze sciezki). \
                Rekord: 0 = klucz (bajty lub null, opcjonalny), \
                1 = naglowki (tablica, wymagana, moze byc pusta; element to mapa 0 = nazwa tekst, 1 = wartosc bajty), \
                2 = tresc (bajty, wymagana). \
                Ten schemat jest opisem dla czlowieka; bajty CBOR nie sa JSON-em.",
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
                        "Sekundy do ponowienia; wysylany tylko z kodami: {}. Inne kody tego statusu go nie maja.",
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
        "description": "Odbicie poprawnego naglowka `X-Correlation-Id` zadania, takze w odpowiedzi z bledem \
            (brak, gdy go nie wyslano lub byl niepoprawny).",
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
    "Brak uprawnien: klucz ogolny bez prawa `read`/`write` do tematu w tej organizacji (albo grupa \
     konsumenta nie nalezy do klucza), uzytkownik spoza organizacji, odmowa autoryzatora, \
     wylaczone auto-tworzenie tematow w organizacji, regula ukrywania pol bez reguly ogolnotematowej \
     dla klucza.",
    &["permission_error"],
);

const R_REGISTRY_403: ErrorRow = (
    403,
    "Brak uprawnien: klucz inny niz ogolny (uzytkownika lub grupowy) albo klucz ogolny bez zakresu \
     `bus_schema_registry` odpowiedniego rodzaju (`read`/`write`) dla pary instancja+organizacja; \
     odczyt tekstu schematu Avro/Protobuf/Thrift, ktory regula odczytu ukrywa w jakims temacie.",
    &["permission_error"],
);

const R_411: ErrorRow = (
    411,
    "Brak `Content-Length`: tresc zadania musi go deklarowac (tresc chunked jest odrzucana).",
    &["length_required"],
);

const R_429_REGISTRY: ErrorRow = (
    429,
    "Limit zadan klucza (brama /v1).",
    &["rate_limit_exceeded"],
);

fn with_errors(mut op: Value, rows: &[ErrorRow], echo_correlation_id: bool) -> Value {
    let responses = op["responses"].as_object_mut().expect("responses object");
    responses.extend(errors_object(rows, echo_correlation_id));
    op
}

fn too_large_row_text() -> String {
    format!(
        "`request_too_large`: deklarowany `Content-Length` przekracza {MAX_JSON_BODY_BYTES} bajtow."
    )
}

/// The 409 row of the instance-less shortcut, which adds the ambiguity error.
fn legacy_409(base: &str, codes: &'static [&'static str]) -> Vec<ErrorRow> {
    vec![(
        409,
        Box::leak(
            format!(
                "{base} `bus_instance_ambiguous`: wlaczonych instancji TentaBus jest wiecej niz jedna \
                 (plaski blad z lista `instances`)."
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
            "Zle zadanie: nieznany lub zdublowany parametr zapytania, brak `org_id`, niepoprawny \
             `X-Correlation-Id`, tresc nie jest poprawnym NDJSON/CBOR/base64, pusta paczka, paczka \
             ponad limit rekordow, klucz grupowy, niepoprawna nazwa tematu lub instancji, naruszenie \
             schematu lub polityki pol, brak klucza deduplikacji tam, gdzie jest wymagany.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje (bez `create_if_missing`) albo instancja nie istnieje/jest wylaczona \
             (plaski blad `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`conflict_error`: temat powstal rownolegle przy `create_if_missing` (temat juz istnieje).",
            &["conflict_error"],
        ),
        R_411,
        (
            413,
            "`payload_too_large`: rekord przekracza dozwolony rozmiar. `request_too_large`: deklarowany \
             `Content-Length` przekracza limit zadania.",
            &["payload_too_large", "request_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit zadan klucza (brama /v1). `rate_limit_error`: throttling lub \
             limit busa. `quota_exceeded`: kwota organizacji (rozmiar zadania, liczba tematow/partycji, \
             lacznie bajtow) - bez `Retry-After`.",
            &["rate_limit_exceeded", "rate_limit_error", "quota_exceeded"],
        ),
        (
            500,
            "Blad wewnetrzny. Gdy czesc paczki wielopartycyjnej juz trafila do logu, `error.acked` \
             wymienia partycje, ktorych nie wolno wyslac ponownie.",
            &["internal_error"],
        ),
        (
            502,
            "Lider partycji zawiodl po swojej stronie (bez `Retry-After`).",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Nic nie zapisano, ponowienie za chwile jest bezpieczne (`Retry-After: 1`): brak lidera, za malo \
             replik w sync, partycja niedostepna. `internal_error` (bez `Retry-After`): baza niedostepna \
             albo instancja nie dziala na tym wezle.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Zapis mogl dojsc do skutku (brak `Retry-After`): przed ponowieniem uzyj klucza idempotencji \
             lub tozsamosci producenta.",
            &["bus_forward_outcome_unknown", "bus_ack_timeout"],
        ),
    ]
}

fn records_commit_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Zle zadanie: nieznany lub zdublowany parametr, brak `org_id` lub `group`, niepoprawny JSON lub \
             nieznane pole tresci, pusta lista offsetow lub ponad limit, partycja wymieniona dwa razy lub \
             nieistniejaca w temacie, offset za koncem logu partycji (nic nie zapisano), klucz grupowy, \
             niepoprawna nazwa tematu, instancji lub grupy.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje albo instancja nie istnieje/jest wylaczona (plaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`bus_group_paused`: grupa jest wstrzymana przez operatora; zatwierdzenie jest odrzucone, a rekordy \
             zostana odczytane ponownie po wznowieniu.",
            &["bus_group_paused"],
        ),
        R_411,
        (
            413,
            "`payload_too_large`: tresc przekracza limit zatwierdzenia. `request_too_large`: deklarowany \
             `Content-Length` przekracza limit zadania.",
            &["payload_too_large", "request_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit zadan klucza (brama /v1). `rate_limit_error`: throttling busa.",
            &["rate_limit_exceeded", "rate_limit_error"],
        ),
        (500, "Blad wewnetrzny.", &["internal_error"]),
        (
            502,
            "Lider partycji zawiodl po swojej stronie.",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Ponowienie tego samego wywolania jest bezpieczne (`Retry-After: 1`; przy temacie z wieloma liderami \
             czesc partycji mogla juz zostac zatwierdzona): brak lidera, za malo replik, partycja niedostepna \
             (takze offset zapisany, ale jeszcze niewidoczny dla konsumentow) albo - w trakcie aktualizacji klastra - lider w starszej wersji bez obslugi \
             trybu `manual` (`bus_not_leader`, do czasu aktualizacji wszystkich wezlow). `internal_error` \
             (bez `Retry-After`): baza niedostepna albo instancja nie dziala na tym wezle.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Zatwierdzenie przekazane liderowi na innym wezle, odpowiedz nie wrocila: moglo zostac wykonane. \
             Zatwierdzenie jest idempotentne - powtorz je z tymi samymi offsetami (czesc partycji mogla zostac \
             zatwierdzona).",
            &["bus_forward_outcome_unknown"],
        ),
    ]
}

fn records_consume_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Zle zadanie: nieznany lub zdublowany parametr, brak `org_id` lub `group`, `max_records`/`wait_ms` \
             nie sa liczbami, klucz grupowy, niepoprawna nazwa tematu, instancji lub grupy.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "Temat nie istnieje albo instancja nie istnieje/jest wylaczona (plaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
        (
            409,
            "`bus_group_paused`: grupa jest wstrzymana przez operatora do wznowienia. `conflict_error`: \
             konflikt offsetu.",
            &["bus_group_paused", "conflict_error"],
        ),
        (
            413,
            "`payload_too_large`: odczyt przekazany do lidera na innym wezle, a pierwszy rekord nie miesci sie \
             w jednej odpowiedzi miedzy wezlami.",
            &["payload_too_large"],
        ),
        (
            429,
            "`rate_limit_exceeded`: limit zadan klucza (brama /v1). `rate_limit_error`: throttling busa.",
            &["rate_limit_exceeded", "rate_limit_error"],
        ),
        (500, "Blad wewnetrzny.", &["internal_error"]),
        (
            502,
            "Lider partycji zawiodl po swojej stronie.",
            &["bus_leader_failure"],
        ),
        (
            503,
            "Brak lidera / za malo replik / partycja niedostepna (`Retry-After: 1`, nic nie odczytano) albo \
             `internal_error` (baza niedostepna, instancja nie dziala na tym wezle; bez `Retry-After`). \
             Przy `commit=manual` w trakcie aktualizacji klastra: lider w starszej wersji nie obsluguje trybu \
             `manual` i odpowiada `bus_not_leader`, dopoki wszystkie wezly nie zostana zaktualizowane.",
            &[
                "bus_not_leader",
                "bus_not_enough_replicas",
                "bus_partition_unavailable",
                "internal_error",
            ],
        ),
        (
            504,
            "Odczyt przekazany do lidera na innym wezle, odpowiedz nie wrocila. Przy `commit=auto` odczyt mogl \
             pobrac i zatwierdzic rekordy, ktorych wywolujacy nie zobaczyl (sprawdz offsety grupy przed dalszym \
             czytaniem). Przy `commit=manual` nic nie zatwierdzono - powtorz odczyt.",
            &["bus_forward_outcome_unknown"],
        ),
    ]
}

fn record_schema_rows() -> Vec<ErrorRow> {
    vec![
        (
            400,
            "Zle zadanie: nieznany lub zdublowany parametr, brak `org_id`, klucz grupowy, niepoprawna nazwa \
             tematu lub instancji.",
            &["invalid_request_error"],
        ),
        R_401,
        R_403,
        (
            404,
            "`not_found_error`: temat lub schemat nie istnieje. `bus_instance_not_found`: instancja nie \
             istnieje/jest wylaczona (plaski blad). `endpoint_not_found`: `schema_id` nie jest liczba bez znaku, \
             wiec sciezka nie pasuje do zadnej trasy.",
            &["not_found_error", "bus_instance_not_found", "endpoint_not_found"],
        ),
        R_429_REGISTRY,
        (500, "Blad wewnetrzny.", &["internal_error"]),
        (
            503,
            "Baza niedostepna albo instancja nie dziala na tym wezle.",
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
            "Subject lub wersja nie istnieje albo instancja nie istnieje/jest wylaczona (plaski `bus_instance_not_found`).",
            &["not_found_error", "bus_instance_not_found"],
        ),
    ];
    if body_route {
        rows.push(R_411);
        rows.push((
            413,
            "`payload_too_large`: tresc przekracza limit rejestru (liczony po `Content-Length` i po faktycznie \
             odczytanych bajtach). `request_too_large`: deklarowany `Content-Length` przekracza limit zadania.",
            &["payload_too_large", "request_too_large"],
        ));
    }
    rows.extend([
        R_429_REGISTRY,
        (500, "Blad wewnetrzny.", &["internal_error"] as &[&str]),
        (
            503,
            "Baza niedostepna albo instancja nie dziala na tym wezle.",
            &["internal_error"],
        ),
    ]);
    rows
}

fn registry_scope_note() -> String {
    "Wymaga klucza ogolnego z zakresem `bus_schema_registry` \
     (zasob = para instancja+organizacja), prawo `read` lub `write` - osobne, zadne nie wynika z drugiego. \
     Klucz uzytkownika lub grupowy -> 403. Zakres jest sprawdzany przed wyszukaniem instancji."
        .to_string()
}

fn records_ops() -> Value {
    let create_param = json!({
        "name": "create_if_missing", "in": "query", "required": false,
        "description": "`true` lub `1` = utworz temat, jesli nie istnieje; kazda inna wartosc = nie. \
            Dla tresci CBOR liczy sie pole 2 tresci, nie ten parametr.",
        "schema": { "type": "string", "enum": ["true", "1", "false", "0"] }
    });
    let correlation_param = json!({
        "name": "X-Correlation-Id", "in": "header", "required": false,
        "description": format!(
            "1-{} znakow ASCII `[A-Za-z0-9._:-]`, zaczyna sie od litery lub cyfry; nadawany rekordom bez \
             wlasnego naglowka `correlation-id`. Niepoprawny -> 400.",
            tentaflow_protocol::bus::CORRELATION_ID_MAX_LEN),
        "schema": { "type": "string", "maxLength": tentaflow_protocol::bus::CORRELATION_ID_MAX_LEN }
    });
    let commit_mode_param = json!({
        "name": "commit", "in": "query", "required": false,
        "description": "`auto` (domyslnie): odczyt zatwierdza zwrocone rekordy zanim odpowie (najwyzej raz). \
            `manual`: odczyt niczego nie zatwierdza; pozycja grupy to jej zatwierdzony offset, ktory zmienia \
            wylacznie `busCommitOffsets`, wiec kolejny odczyt bez zatwierdzenia zwraca te same rekordy \
            (co najmniej raz). Inna wartosc -> 400.",
        "schema": { "type": "string", "enum": ["auto", "manual"], "default": "auto" }
    });
    let group_param = json!({
        "name": "group", "in": "query", "required": true,
        "description": "Grupa konsumentow (wymagana, niepusta). Grupa uzytkownika: nazwa jak nazwa tematu. \
            Klucz ogolny czyta i zatwierdza wylacznie w grupach `k:<uid klucza>` lub `k:<uid klucza>.<nazwa>`; \
            uid to `key_id` zwracane przy tworzeniu klucza (widoczne tez na liscie kluczy i w oknie wydania \
            klucza TentaBus). Cudza grupa -> 403, niepoprawna nazwa -> 400.",
        "schema": { "type": "string", "pattern": GROUP_PATTERN,
            "example": "k:7c9e6679-7425-40de-944b-e07fc1f90ae7.workers" }
    });
    let max_records_param = json!({
        "name": "max_records", "in": "query", "required": false,
        "description": format!(
            "Najwyzej tyle rekordow. Domyslnie {DEFAULT_CONSUME_RECORDS}; wartosc spoza 1..{MAX_CONSUME_RECORDS} \
             jest przycinana do tego zakresu (0 daje 1). Nie liczba -> 400."),
        "schema": { "type": "integer", "format": "int32", "default": DEFAULT_CONSUME_RECORDS,
            "minimum": 1, "maximum": MAX_CONSUME_RECORDS }
    });
    let wait_param = json!({
        "name": "wait_ms", "in": "query", "required": false,
        "description": format!(
            "Jak dlugo czekac na rekordy (ms). Domyslnie {DEFAULT_CONSUME_WAIT_MS}; wartosc powyzej \
             {MAX_CONSUME_WAIT_MS} jest przycinana do {MAX_CONSUME_WAIT_MS}; 0 = bez czekania. Nie liczba -> 400."),
        "schema": { "type": "integer", "format": "int32", "default": DEFAULT_CONSUME_WAIT_MS,
            "minimum": 0, "maximum": MAX_CONSUME_WAIT_MS }
    });

    let publish_description = format!(
        "Dopisuje paczke rekordow do tematu. Tresc: `application/x-ndjson` (domyslnie - kazdy \
         Content-Type inny niz `application/cbor*` jest czytany jako NDJSON) albo `application/cbor`. \
         Jedna linia NDJSON = jeden rekord: `{{\"key\": <base64, opcjonalny>, \"headers\": {{\"nazwa\": \
         \"<base64>\"}}, \"payload_b64\": \"<base64>\"}}` (wymagane tylko `payload_b64`; puste linie sa \
         pomijane; `headers` to obiekt JSON, wiec dwoch naglowkow o tej samej nazwie nie da sie wyslac). \
         Paczka: 1-{MAX_PUBLISH_RECORDS} rekordow. Zadanie musi deklarowac `Content-Length` (najwyzej \
         {MAX_JSON_BODY_BYTES} bajtow). Temat musi istniec, chyba ze `create_if_missing` \
         (auto-tworzenie to akcja administracyjna - klucz ogolny jej nie ma i dostanie 403). \
         Uprawnienie klucza ogolnego (`write` w ACL tematu) jest sprawdzane przed wyszukaniem instancji, \
         wiec klucz bez prawa dostaje to samo 403 niezaleznie od sciezki. W klastrze dowolny wezel \
         przekazuje zadanie liderowi partycji. Naglowek `X-Correlation-Id` jest odbijany w odpowiedzi, \
         takze w bledach."
    );
    let publish = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Publikacja paczki rekordow",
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
                    "description": "Paczka przyjeta. `published` moze byc mniejsze od liczby rekordow przy deduplikacji lub odrzuceniu przez schemat.",
                    "headers": { "X-Correlation-Id": correlation_id_header() },
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BusPublishResult" } } }
                }
            }
        }),
        &records_publish_rows(),
        true,
    );

    let consume_description = format!(
        "Jednorazowy odczyt tematu dla grupy konsumentow: serwer czeka do `wait_ms` na rekordy i zwraca do \
         `max_records`. Odczyt jest bezstanowy - zaczyna od zatwierdzonego offsetu grupy; nowa grupa zaczyna \
         od najwczesniejszego rekordu. **`commit=auto` (domyslnie): offsety zwroconych rekordow sa \
         zatwierdzane, zanim odpowiedz zostanie wyslana.** Odpowiedz, ktora nie dotrze do klienta (zerwane \
         polaczenie, przekroczony czas), oznacza utrate tych rekordow dla grupy na kazdym wezle - semantyka \
         najwyzej raz. **`commit=manual`: nic nie jest zatwierdzane** - klient przetwarza rekordy i \
         zatwierdza je przez `busCommitOffsets` (offset ostatniego przetworzonego rekordu + 1 dla kazdej \
         partycji); niezatwierdzony odczyt zwraca te same rekordy, wiec zgubiona odpowiedz nic nie kosztuje \
         (semantyka co najmniej raz: duplikaty sa mozliwe po zgubionej odpowiedzi, po zgubionym \
         zatwierdzeniu i po zmianie lidera, ktora cofa ostatnie, jeszcze nie zreplikowane zatwierdzenia). \
         Bez potokowania w jednej grupie: zatwierdz to, co przetworzono, przed kolejnym odczytem, inaczej \
         odczytasz te same rekordy; dwa procesy czytajace rownolegle jedna grupe moga dostac te same rekordy. \
         Limit czasu odczytu po stronie klienta musi byc wiekszy niz `wait_ms` plus ok. 5 s zapasu na \
         przekazanie zadania do lidera w klastrze. Pusta tablica `records` po uplywie `wait_ms` to normalny \
         wynik. Kolejnosc miedzy partycjami nie jest gwarantowana. Budzet bajtow jednego odczytu to \
         max(`max_records` x {CONSUME_RECORD_BYTE_ESTIMATE} B, {MIN_CONSUME_BYTES} B); gdy rekordy sie nie \
         mieszcza, zwracane sa tylko te, ktore sie zmiescily (zawsze co najmniej jeden), a reszte dostarcza \
         kolejny odczyt. Rekordy sa przefiltrowane regulami ukrywania pol wywolujacego (dla klucza ogolnego - \
         regula ogolnotematowa). Wymaga prawa `read` w ACL tematu. Semantyka co najmniej raz po awarii \
         lidera wymaga tematu z `acks=quorum` lub `acks=all`; przy `acks=leader` rekordy moga zostac \
         pominiete po przejeciu przez inny wezel (dotyczy tez `commit=auto`). Tryb `manual` w klastrze w trakcie \
         aktualizacji wersji: lider bez obslugi tego trybu nie dostaje takiego odczytu (503 `bus_not_leader`, \
         powtorz pozniej)."
    );
    let consume = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Odbior rekordow (long-poll)",
            "description": consume_description,
            "operationId": "busConsumeRecords",
            "parameters": [
                param("BusInstanceId"), param("BusTopic"), param("BusOrgId"),
                group_param.clone(), max_records_param.clone(), wait_param.clone(),
                commit_mode_param.clone()
            ],
            "responses": {
                "200": {
                    "description": "Rekordy (moze byc pusta tablica).",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/BusConsumeResult" } } }
                }
            }
        }),
        &records_consume_rows(),
        false,
    );

    let legacy_note = "Skrot bez segmentu instancji: instancja jest rozstrzygana jako jedyna wlaczona instancja \
        TentaBus (zero -> 404 `bus_instance_not_found`, wiele -> 409 `bus_instance_ambiguous` z lista \
        kandydatow). Dla klucza ogolnego instancja jest szukana dopiero, gdy klucz ma prawo do tematu \
        w ktorejkolwiek instancji.";
    let mut legacy_publish = publish.clone();
    legacy_publish = with_errors(
        legacy_publish,
        &legacy_409(
            "`conflict_error`: temat powstal rownolegle przy `create_if_missing`.",
            &["conflict_error", "bus_instance_ambiguous"],
        ),
        true,
    );
    legacy_publish["operationId"] = json!("busPublishRecordsLegacy");
    legacy_publish["summary"] = json!("Publikacja paczki (skrot bez instancji)");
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
            "`bus_group_paused`: grupa wstrzymana przez operatora. `conflict_error`: konflikt offsetu.",
            &["bus_group_paused", "conflict_error", "bus_instance_ambiguous"],
        ),
        false,
    );
    legacy_consume["operationId"] = json!("busConsumeRecordsLegacy");
    legacy_consume["summary"] = json!("Odbior rekordow (skrot bez instancji)");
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
        "Zatwierdza offsety grupy po odczycie z `commit=manual`. `offset` to NASTEPNY offset do odczytu \
         (offset ostatnio przetworzonego rekordu + 1); 1-{MAX_COMMIT_OFFSETS} partycji, kazda co najwyzej raz. \
         Zatwierdzenie jest idempotentne: offset nizszy lub rowny zatwierdzonemu niczego nie zmienia i nie \
         jest bledem (odpowiedz podaje faktyczny zatwierdzony offset), wiec zatwierdzenie mozna powtorzyc po \
         503 i po 504 z tymi samymi offsetami. Offset wiekszy niz koniec, ktory konsument moze odczytac \
         (high watermark partycji): gdy lezy jeszcze w logu, ale nie jest widoczny dla konsumentow \
         (nie zreplikowany), odpowiedz to 503 z `Retry-After` (powtorz), a gdy jest za koncem logu - 400, \
         i nic nie jest zapisywane. Offset nizszy lub rowny zatwierdzonemu jest zawsze bez zmian, \
         niezaleznie od konca. Dla tematu, ktorego partycje maja roznych liderow, kazdy lider sprawdza i \
         zatwierdza swoje partycje osobno, po kolei: **503 i 504 moga oznaczac, ze czesc partycji zostala \
         juz zatwierdzona** - powtorzenie calego tego samego wywolania jest bezpieczne. Zadanie przyjmuje \
         tylko parametry `org_id` i `group` (inne -> 400) i musi \
         deklarowac `Content-Length` (tresc do {MAX_COMMIT_BODY_BYTES} bajtow). Wymaga prawa `read` w ACL \
         tematu i grupy jak odczyt (klucz ogolny: `k:<uid>[.nazwa]`); wstrzymana grupa daje 409. W klastrze \
         zatwierdzenie trafia do lidera kazdej partycji; w trakcie aktualizacji wersji lider bez obslugi \
         trybu `manual` odpowiada 503 `bus_not_leader` (do czasu aktualizacji wszystkich wezlow). Po zmianie \
         lidera ostatnie zatwierdzenia, ktore nie zdazyly sie zreplikowac, moga zniknac - grupa odczyta te \
         rekordy ponownie. Przed administracyjnym resetem offsetu grupy wstrzymaj grupe: zatwierdzenie z \
         dzialajacego konsumenta REST moze nadpisac reset, a wstrzymana grupa odrzuca zatwierdzenia (409)."
    );
    let commit = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Zatwierdzenie offsetow po odczycie z commit=manual",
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
                    "description": "Offsety grupy po wywolaniu.",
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
            "`bus_group_paused`: grupa wstrzymana przez operatora.",
            &["bus_group_paused", "bus_instance_ambiguous"],
        ),
        false,
    );
    legacy_commit["operationId"] = json!("busCommitOffsetsLegacy");
    legacy_commit["summary"] = json!("Zatwierdzenie offsetow (skrot bez instancji)");
    legacy_commit["description"] = json!(format!("To samo co `busCommitOffsets`. {legacy_note}"));
    legacy_commit["parameters"] = json!([param("BusTopic"), param("BusOrgId"), group_param]);

    let record_schema = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Schemat rekordu tematu",
            "description": "Schemat, wedlug ktorego czytelnik dekoduje rekord tematu binarnego: `schema_id` to pole \
                `schema_id` odczytanego rekordu. Gdy regula wywolujacego ukrywa pola, jest to podschemat tego, \
                co regula pokazuje (`derived: true`), inaczej zarejestrowana wersja. Prawo: prawo do odczytu \
                tematu (`read` w ACL dla klucza ogolnego, sprawdzane przed wyszukaniem instancji). \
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
        "Zle zadanie: nieznany lub zdublowany parametr zapytania, brak `org_id`, niepoprawny ksztalt instancji, \
         `version` nie jest `latest` ani dodatnia liczba.",
        false,
    );
    let list_subjects = registry_get(
        "Lista subjectow rejestru",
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
        "Zwraca tekst schematu (`latest` = najwyzsza wersja niewycofana; gdy wycofany jest caly subject albo \
         kazda wersja - najnowsza). Schemat Avro/Protobuf/Thrift, ktory regula odczytu klucza ukrywa w jakims \
         temacie, nie jest wydawany w calosci - 403 (czytaj go przez rekordy).",
        "busGetSchemaVersion",
        vec![param("BusInstanceId"), param("BusSubject"), param("BusSchemaVersion"), param("BusOrgId")],
        json!({ "$ref": "#/components/schemas/BusSchemaVersionBody" }),
        &read_rows,
    );
    let get_id = registry_get(
        "Identyfikator schematu wersji",
        "Zwraca `schema_ref_id` (to samo co `schema_id` w rekordach) bez tekstu schematu; `latest` jak wyzej.",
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
                "Rejestruje schemat pod subjectem (tworzy subject przy pierwszej rejestracji). 201 - powstala \
                 nowa wersja; 200 z `deduplicated: true` - identyczna tresc jest juz zarejestrowana. Odrzucane \
                 (400): zly `schema_type`/`compatibility`, nieznane pola, niezgodnosc z poprzednia wersja \
                 wedlug trybu zgodnosci, inny typ niz subjectu, subject wycofany, tekst powyzej {MAX_SCHEMA_TEXT_BYTES} bajtow. \
                 Zadanie musi deklarowac `Content-Length`; limit tresci: {MAX_SCHEMA_REGISTER_BODY_BYTES} bajtow (413). {}",
                registry_scope_note()),
            "operationId": "busRegisterSchema",
            "parameters": [param("BusInstanceId"), param("BusSubject"), param("BusOrgId")],
            "requestBody": { "required": true, "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/BusSchemaRegisterRequest" },
                "example": { "schema_type": "json_schema", "schema_text": "{\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"integer\"}},\"required\":[\"id\"]}", "compatibility": "backward" }
            } } },
            "responses": {
                "200": { "description": "Identyczny schemat juz istnieje (`deduplicated: true`).", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/BusSchemaRegisterResult" } } } },
                "201": { "description": "Utworzono nowa wersje.", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/BusSchemaRegisterResult" } } } }
            }
        }),
        &registry_rows(
            "Zle zadanie: niepoprawny JSON lub nieznane pole tresci, zly `schema_type` lub `compatibility`, \
             schemat niezgodny z poprzednia wersja, zlozonosc porownania ponad limit, tekst schematu odrzucony.",
            true,
        ),
        false,
    );

    let set_compat = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Ustawienie trybu zgodnosci subjectu",
            "description": format!(
                "Zmienia tryb zgodnosci subjectu. Zadanie musi deklarowac `Content-Length`; limit tresci: \
                 {MAX_SCHEMA_REGISTER_BODY_BYTES} bajtow. {}", registry_scope_note()),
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
            "Zle zadanie: niepoprawny JSON, nieznane pole lub `compatibility` spoza none|backward|forward|full, \
             subject wycofany.",
            true,
        ),
        false,
    );

    let delete = with_errors(
        json!({
            "tags": [BUS_TAG],
            "summary": "Usuniecie lub wycofanie subjectu / wersji",
            "description": format!(
                "Bez `version` usuwa (lub wycofuje) caly subject, z `version` - jedna wersje. `deprecate_only=true` \
                 tylko oznacza jako wycofane (subject nadal waliduje powiazane tematy, ale nie da sie go \
                 powiazac z nowym tematem ani zarejestrowac nowej wersji). `version=latest` nie jest dozwolone \
                 przy usuwaniu. Parametry `version` i `deprecate_only` istnieja tylko tutaj. {}",
                registry_scope_note()),
            "operationId": "busDeleteSchemaSubject",
            "parameters": [
                param("BusInstanceId"), param("BusSubject"), param("BusOrgId"),
                { "name": "version", "in": "query", "required": false,
                  "description": "Dodatni numer wersji. Brak = caly subject. `latest` -> 400.",
                  "schema": { "type": "integer", "format": "int32", "minimum": 1 } },
                { "name": "deprecate_only", "in": "query", "required": false,
                  "description": "`true`/`1` = tylko wycofaj; `false`/`0` = usun. Inna wartosc -> 400.",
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
            "Zle zadanie: nieznany lub zdublowany parametr, brak `org_id`, `version` rowne `latest` lub niepoprawne, \
             `deprecate_only` spoza true|false|1|0, twarde usuniecie subjectu nadal powiazanego z tematem (uzyj `deprecate_only`).",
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
    use crate::api::openai::server::{bus_route, reject_oversized_body, BusRoute};
    use crate::bus::BusServiceError;
    use http_body_util::BodyExt;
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

    /// Every `(method, path)` the dispatch sends to a bus route - found by
    /// brute force over a vocabulary of the path words - has a spec operation
    /// with that operationId, method and a matching template.
    #[test]
    fn every_path_the_dispatch_accepts_is_in_the_spec() {
        let spec = build_spec();
        let ops = bus_operations(&spec);
        let covered = |method: &str, path: &str, id: &str| {
            let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
            ops.iter().any(|(m, template, op)| {
                let tpl: Vec<&str> = template.trim_matches('/').split('/').collect();
                m == method
                    && op["operationId"] == id
                    && tpl.len() == segments.len()
                    && tpl.iter().zip(&segments).all(|(t, s)| {
                        (t.starts_with('{') && t.ends_with('}') && !s.is_empty()) || t == s
                    })
            })
        };

        const WORDS: [&str; 10] = [
            "topics",
            "schemas",
            "subjects",
            "versions",
            "records",
            "commit",
            "id",
            "compatibility",
            "abc",
            "7",
        ];
        const METHODS: [&str; 5] = ["GET", "POST", "PUT", "DELETE", "PATCH"];
        let mut accepted = 0usize;
        let mut check = |path: &str| {
            for method in METHODS {
                if let Some(route) = bus_route(method, path) {
                    accepted += 1;
                    let id = operation_id(&route);
                    assert!(
                        covered(method, path, id),
                        "{method} {path} reaches {id}, which the spec does not describe for that method and path"
                    );
                }
            }
        };
        fn walk(prefix: &str, depth: usize, check: &mut dyn FnMut(&str)) {
            check(prefix);
            if depth == 0 {
                return;
            }
            for word in WORDS {
                walk(&format!("{prefix}/{word}"), depth - 1, check);
            }
        }
        // Deepest route: `instances/<id>/schemas/subjects/{s}/versions/{v}/id`.
        walk(
            &format!("/v1/bus/instances/{SAMPLE_INSTANCE}"),
            6,
            &mut check,
        );
        walk("/v1/bus", 4, &mut check);
        assert!(
            accepted >= 14,
            "the probe found only {accepted} accepted routes"
        );
    }

    fn collect_refs(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, v) in map {
                    if key == "$ref" {
                        if let Some(s) = v.as_str() {
                            out.push(s.to_string());
                        }
                    } else {
                        collect_refs(v, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| collect_refs(v, out)),
            _ => {}
        }
    }

    #[test]
    fn every_ref_in_the_spec_resolves() {
        let spec = build_spec();
        let mut refs = Vec::new();
        collect_refs(&spec, &mut refs);
        assert!(refs.len() > 20, "suspiciously few refs: {}", refs.len());
        let dangling: Vec<&String> = refs
            .iter()
            .filter(|r| {
                r.strip_prefix('#')
                    .and_then(|pointer| spec.pointer(pointer))
                    .is_none()
            })
            .collect();
        assert!(dangling.is_empty(), "unresolved $ref: {dangling:?}");
    }

    // ---- error codes ------------------------------------------------------

    type Pair = (u16, String);

    fn status_number(name: &str) -> u16 {
        match name {
            "BAD_REQUEST" => 400,
            "UNAUTHORIZED" => 401,
            "FORBIDDEN" => 403,
            "NOT_FOUND" => 404,
            "CONFLICT" => 409,
            "LENGTH_REQUIRED" => 411,
            "PAYLOAD_TOO_LARGE" => 413,
            "TOO_MANY_REQUESTS" => 429,
            "INTERNAL_SERVER_ERROR" => 500,
            "BAD_GATEWAY" => 502,
            "SERVICE_UNAVAILABLE" => 503,
            "GATEWAY_TIMEOUT" => 504,
            other => panic!("status {other} is not mapped in the error-code test; add it"),
        }
    }

    fn production_part(source: &str) -> &str {
        source.split("#[cfg(test)]").next().unwrap()
    }

    /// The text between two markers of `source`.
    fn between<'a>(source: &'a str, from: &str, to: &str) -> &'a str {
        let start = source
            .find(from)
            .unwrap_or_else(|| panic!("marker '{from}' not found"));
        let rest = &source[start..];
        let end = rest
            .find(to)
            .unwrap_or_else(|| panic!("marker '{to}' not found"));
        &rest[..end]
    }

    /// `(status, code)` pairs of the `error_response`-style calls in `source`.
    fn scan_pairs(source: &str) -> BTreeSet<Pair> {
        let direct = regex::Regex::new(
            r#"(?:error_response|instance_error_response)\(\s*StatusCode::([A-Z_]+),\s*"([a-z_]+)""#,
        )
        .unwrap();
        let retryable = regex::Regex::new(r#"retryable_unavailable\(\s*"([a-z_]+)""#).unwrap();
        let unknown = regex::Regex::new(r#"outcome_unknown\(\s*"([a-z_]+)""#).unwrap();
        let mut pairs = BTreeSet::new();
        for c in direct.captures_iter(source) {
            pairs.insert((status_number(&c[1]), c[2].to_string()));
        }
        for c in retryable.captures_iter(source) {
            pairs.insert((503, c[1].to_string()));
        }
        for c in unknown.captures_iter(source) {
            pairs.insert((504, c[1].to_string()));
        }
        pairs
    }

    /// The `/v1` gate's pairs (401 for a missing or bad key, per-key 429).
    fn gate_pairs() -> BTreeSet<Pair> {
        let gate = regex::Regex::new(r#""type":"([a-z_]+)","message":"[^"]*","code":"([a-z_]+)""#)
            .unwrap();
        gate.captures_iter(production_part(include_str!("../unified_server.rs")))
            .map(|c| {
                let status = match &c[1] {
                    "authentication_error" => 401,
                    "rate_limit_error" => 429,
                    other => panic!("gate error type {other} is not mapped in the error-code test"),
                };
                (status, c[2].to_string())
            })
            .collect()
    }

    /// What `server.rs` adds in front of the bus handlers: the body-size gate
    /// (POST/PUT/PATCH only) and the unmatched-route 404.
    fn server_pairs() -> (BTreeSet<Pair>, BTreeSet<Pair>) {
        let server = production_part(include_str!("server.rs"));
        let body_gate = scan_pairs(between(
            server,
            "pub(crate) fn reject_oversized_body(",
            "\n}\n",
        ));
        let fallthrough = scan_pairs(between(server, "// 404 Not Found", "response\n}"));
        assert!(body_gate.contains(&(411, "length_required".into())));
        assert!(fallthrough.contains(&(404, "endpoint_not_found".into())));
        (body_gate, fallthrough)
    }

    struct Emitted {
        /// Everything the records handlers can answer with.
        records: BTreeSet<Pair>,
        /// What only the registry handler and the code it shares can answer with.
        registry_own: BTreeSet<Pair>,
        /// The registry may map any `BusServiceError`; this is everything it could draw from.
        registry_allowed: BTreeSet<Pair>,
        body_gate: BTreeSet<Pair>,
        gate: BTreeSet<Pair>,
    }

    fn emitted() -> Emitted {
        let rest = production_part(include_str!("../bus_rest.rs"));
        let schema_rest = production_part(include_str!("../bus_schema_rest.rs"));
        let (body_gate, fallthrough) = server_pairs();
        let gate = gate_pairs();
        let error_mapping = between(
            rest,
            "pub(crate) fn map_bus_error(",
            "// ---- Caller resolution",
        );
        let instance_resolution = between(
            rest,
            "// ---- Instance resolution",
            "// ---- POST /v1/bus/instances",
        );
        let mapped = scan_pairs(error_mapping);
        let mut registry_own = scan_pairs(schema_rest);
        // Registry routes always name the instance, so the ambiguity error of the
        // instance-less shortcut can never reach them.
        registry_own.extend(
            scan_pairs(instance_resolution)
                .into_iter()
                .filter(|pair| pair.1 != "bus_instance_ambiguous"),
        );
        registry_own.extend(gate.iter().cloned());
        registry_own.extend(body_gate.iter().cloned());
        let mut registry_allowed = registry_own.clone();
        registry_allowed.extend(mapped);
        let mut records = scan_pairs(rest);
        records.extend(gate.iter().cloned());
        records.extend(body_gate.iter().cloned());
        records.extend(fallthrough);
        Emitted {
            records,
            registry_own,
            registry_allowed,
            body_gate,
            gate,
        }
    }

    fn documented(op: &Value) -> BTreeSet<Pair> {
        let mut pairs = BTreeSet::new();
        for (status, response) in op["responses"].as_object().unwrap() {
            let Some(codes) = response.get("x-error-codes").and_then(Value::as_array) else {
                continue;
            };
            for code in codes {
                pairs.insert((status.parse().unwrap(), code.as_str().unwrap().to_string()));
            }
        }
        pairs
    }

    fn is_registry(op: &Value) -> bool {
        op["operationId"].as_str().unwrap().contains("Schema")
            && op["operationId"] != "busGetRecordSchema"
    }

    #[test]
    fn error_codes_match_what_the_handlers_emit_per_operation() {
        let e = emitted();
        assert!(e.records.len() >= 20, "scanner found only {:?}", e.records);
        let spec = build_spec();
        let mut records_union = BTreeSet::new();
        let mut registry_union = BTreeSet::new();
        for (method, template, op) in bus_operations(&spec) {
            let id = op["operationId"].as_str().unwrap();
            let docs = documented(&op);
            let (allowed, registry) = if is_registry(&op) {
                (&e.registry_allowed, true)
            } else {
                (&e.records, false)
            };
            let invented: Vec<_> = docs.difference(allowed).collect();
            assert!(
                invented.is_empty(),
                "{id} documents codes its handlers never emit: {invented:?}"
            );
            let gate_missing: Vec<_> = e.gate.difference(&docs).collect();
            assert!(
                gate_missing.is_empty(),
                "{id} omits the /v1 gate codes {gate_missing:?}"
            );
            // The body-size gate answers POST/PUT/PATCH only.
            let has_body = matches!(method.as_str(), "POST" | "PUT" | "PATCH");
            for pair in &e.body_gate {
                assert_eq!(
                    docs.contains(pair),
                    has_body,
                    "{id} ({method} {template}): body-size gate {pair:?}"
                );
            }
            // The instance-less shortcut is the only place an instance can be ambiguous.
            assert_eq!(
                docs.contains(&(409, "bus_instance_ambiguous".into())),
                id.ends_with("Legacy"),
                "{id}: bus_instance_ambiguous belongs to the instance-less paths only"
            );
            if registry {
                registry_union.extend(docs);
            } else {
                records_union.extend(docs);
            }
        }
        let undocumented: Vec<_> = e.records.difference(&records_union).collect();
        assert!(
            undocumented.is_empty(),
            "emitted by the records handlers but documented on no records operation: {undocumented:?}"
        );
        let undocumented: Vec<_> = e.registry_own.difference(&registry_union).collect();
        assert!(
            undocumented.is_empty(),
            "emitted by the registry handler but documented on no registry operation: {undocumented:?}"
        );
    }

    /// The registry never answers 411/413 `request_too_large` on its read routes.
    #[test]
    fn body_size_gate_codes_are_documented_exactly_on_body_routes() {
        let spec = build_spec();
        for (method, _, op) in bus_operations(&spec) {
            let docs = documented(&op);
            let has_body = matches!(method.as_str(), "POST" | "PUT");
            assert_eq!(
                docs.contains(&(411, "length_required".into())),
                has_body,
                "{}",
                op["operationId"]
            );
        }
    }

    #[test]
    fn the_body_size_gate_behaves_as_documented() {
        use hyper::header::{HeaderMap, HeaderValue, CONTENT_LENGTH};
        let status = |method: hyper::Method, length: Option<u64>| {
            let mut headers = HeaderMap::new();
            if let Some(n) = length {
                headers.insert(
                    CONTENT_LENGTH,
                    HeaderValue::from_str(&n.to_string()).unwrap(),
                );
            }
            reject_oversized_body(&method, "/v1/bus/topics/t1/records", &headers)
                .map(|r| r.status().as_u16())
        };
        assert_eq!(status(hyper::Method::POST, None), Some(411));
        assert_eq!(status(hyper::Method::PUT, None), Some(411));
        assert_eq!(
            status(hyper::Method::POST, Some(MAX_JSON_BODY_BYTES + 1)),
            Some(413)
        );
        assert_eq!(status(hyper::Method::POST, Some(MAX_JSON_BODY_BYTES)), None);
        assert_eq!(status(hyper::Method::GET, None), None);
        assert_eq!(status(hyper::Method::DELETE, None), None);
    }

    /// Calls the real error mapping and returns `(status, code, has Retry-After)`.
    async fn mapped(e: BusServiceError) -> (u16, String, bool) {
        let resp = crate::api::bus_rest::map_bus_error(&e);
        let status = resp.status().as_u16();
        let retry = resp.headers().contains_key("Retry-After");
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&body).unwrap();
        (
            status,
            json["error"]["code"].as_str().unwrap().to_string(),
            retry,
        )
    }

    #[tokio::test]
    async fn retry_after_is_declared_exactly_where_the_handlers_send_it() {
        let samples = vec![
            BusServiceError::NotLeader {
                leader_node_id: None,
                leader_epoch: 0,
            },
            BusServiceError::NotEnoughReplicas {
                isr: 0,
                required: 1,
            },
            BusServiceError::PartitionUnavailable { reason: "x".into() },
            BusServiceError::Throttled {
                retry_after_ms: 1_000,
            },
            BusServiceError::QuotaExceeded {
                retry_after_ms: 2_000,
            },
            BusServiceError::QuotaRequestTooLarge {
                unit: "bytes",
                amount: 2,
                capacity: 1,
            },
            BusServiceError::ForwardOutcomeUnknown {
                leader_node_id: "n".into(),
            },
            BusServiceError::AckTimeout {
                acked: 0,
                required: 1,
            },
            BusServiceError::RemoteFailure,
            BusServiceError::PayloadTooLarge {
                len: 2,
                max_inline_bytes: 1,
            },
            BusServiceError::GroupPaused {
                group: "g".into(),
                topic: "t".into(),
            },
            BusServiceError::PermissionDenied {
                action: "read",
                topic: "t".into(),
            },
            BusServiceError::TopicNotFound { name: "t".into() },
            BusServiceError::InvalidArgument("x".into()),
        ];
        let e = emitted();
        let mut with_retry: BTreeSet<String> = BTreeSet::new();
        for sample in samples {
            let (status, code, retry) = mapped(sample).await;
            assert!(
                e.registry_allowed.contains(&(status, code.clone())),
                "map_bus_error produced ({status}, {code}), which the source scan does not see"
            );
            if retry {
                with_retry.insert(code);
            }
        }
        // The gate's own 429 carries it as well.
        let gate_source = production_part(include_str!("../unified_server.rs"));
        let at = gate_source.find("rate_limit_exceeded").expect("gate code");
        assert!(gate_source[at..].contains("\"Retry-After\""));
        with_retry.insert("rate_limit_exceeded".to_string());
        let declared: BTreeSet<String> = RETRY_AFTER_CODES.iter().map(|c| c.to_string()).collect();
        assert_eq!(
            with_retry, declared,
            "RETRY_AFTER_CODES must be exactly the codes that send the header"
        );

        // A response row declares the header iff one of its codes sends it.
        let spec = build_spec();
        for (method, template, op) in bus_operations(&spec) {
            for (status, response) in op["responses"].as_object().unwrap() {
                let Some(codes) = response.get("x-error-codes").and_then(Value::as_array) else {
                    continue;
                };
                let sends = codes.iter().any(|c| declared.contains(c.as_str().unwrap()));
                assert_eq!(
                    response["headers"]["Retry-After"].is_object(),
                    sends,
                    "{method} {template} {status}: Retry-After declaration"
                );
            }
        }
    }

    #[test]
    fn numeric_fields_state_their_width() {
        let spec = build_spec();
        let schemas = &spec["components"]["schemas"];
        let wide = |s: &Value| s["format"] == "int64" || s["allOf"][0]["format"] == "int64";
        assert!(wide(&schemas["BusRecord"]["properties"]["offset"]));
        assert!(wide(&schemas["BusRecord"]["properties"]["timestamp_ms"]));
        assert!(wide(&schemas["BusRecord"]["properties"]["schema_id"]));
        assert_eq!(
            schemas["BusRecord"]["properties"]["schema_id"]["maximum"],
            4294967295u64
        );
        assert_eq!(
            schemas["BusRecord"]["properties"]["partition"]["format"],
            "int32"
        );
        assert!(wide(
            &schemas["BusSchemaRegisterResult"]["properties"]["schema_ref_id"]
        ));
        assert!(wide(
            &schemas["BusSchemaSubject"]["properties"]["created_at_ms"]
        ));
        assert!(wide(
            &schemas["BusError"]["allOf"][1]["properties"]["error"]["properties"]["acked"]["items"]
                ["properties"]["base_offset"]
        ));
        // No non-standard format anywhere in the bus part.
        let text = serde_json::to_string(&bus_paths()).unwrap()
            + &serde_json::to_string(&bus_schemas()).unwrap();
        assert!(
            !text.contains("uint32") && !text.contains("uint64"),
            "non-standard integer format"
        );
    }
}
