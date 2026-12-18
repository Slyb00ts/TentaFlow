/*
 * tentabus.h - thin C client for the TentaBus REST API (/v1/bus).
 *
 * Depends only on the C standard library and libcurl. Publish uses NDJSON,
 * consume is a stateless long-poll with two delivery modes:
 *   TB_COMMIT_MANUAL (default of this client): the read commits nothing; the
 *     same records come back until tb_commit() moves the group on
 *     (at-least-once, duplicates possible after a lost reply, a lost commit or
 *     a leader change). Commit what you processed before the next poll.
 *   TB_COMMIT_AUTO: the server commits the returned records before it answers
 *     (at-most-once: a reply that never arrives loses them for the group).
 * Request bodies are always sent with a Content-Length (never chunked).
 *
 * Every call returns a tb_status. TB_ERR_HTTP means the node answered with a
 * non-2xx status; `err` then carries the HTTP status and the error code in
 * either of the two shapes the node uses:
 *   {"error":{"type":..,"message":..,"code":..}}   (nested)
 *   {"error":"bus_instance_not_found", ...}        (flat, instance resolution)
 *
 * `err` (optional) is always initialised by the callee as the first thing the
 * call does, even when it returns an argument error (TB_ERR_ARG): pass any
 * memory, including an uninitialised struct, then call tb_error_clear() once
 * after the call (it is safe whatever the status). Never pass a struct that
 * still owns strings from an earlier call without clearing it first, it is
 * overwritten, not freed.
 *
 * Thread safety: one tb_client must not be used by two threads at once.
 */
#ifndef TENTABUS_H
#define TENTABUS_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    TB_OK = 0,
    TB_ERR_ARG = 1,
    TB_ERR_MEMORY = 2,
    TB_ERR_TRANSPORT = 3, /* no HTTP answer (connection, TLS, timeout) */
    TB_ERR_HTTP = 4,      /* non-2xx answer, see tb_error */
    TB_ERR_PARSE = 5      /* 2xx answer that is not the documented JSON */
} tb_status;

typedef struct tb_error {
    long http_status;    /* 0 when there was no HTTP answer */
    char *type;          /* error.type, may be NULL */
    char *code;          /* error.code or the flat "error" string, may be NULL */
    char *message;       /* error.message / flat "message", may be NULL */
    long retry_after_s;  /* Retry-After seconds, -1 when absent */
    char *body;          /* raw response body (may be NULL) */
    char *detail;        /* transport / parse description (may be NULL) */
} tb_error;

void tb_error_clear(tb_error *err);

typedef struct tb_client tb_client;

/* base_url like "https://node:8443" (no trailing path). Copies both strings. */
tb_client *tb_client_new(const char *base_url, const char *api_key);
void tb_client_set_timeout(tb_client *c, long seconds); /* default 30 */
/* TLS: nodes commonly serve HTTPS with a certificate of their own CA. Trust the
 * PEM file `path` (CURLOPT_CAINFO) instead of the system store. TB_ERR_ARG for
 * a NULL client or a NULL/empty path; the file is read at connect time, so a
 * wrong path shows up as a TB_ERR_TRANSPORT of the first request. */
tb_status tb_client_set_ca_file(tb_client *c, const char *path);
/* DEVELOPMENT ONLY: on != 0 turns certificate and host name verification off
 * (CURLOPT_SSL_VERIFYPEER/VERIFYHOST), which removes all protection against a
 * man in the middle. Never use it against a production node. */
tb_status tb_client_set_insecure(tb_client *c, int on);
/* The TLS settings in force (for tests and diagnostics); either out pointer
 * may be NULL. *ca_file is NULL when none is set; it stays owned by `c`. */
void tb_client_tls_settings(const tb_client *c, const char **ca_file, int *insecure);
void tb_client_free(tb_client *c);

/* Where a call goes. instance_id NULL/"" selects the legacy path without an
 * instance segment (deprecated; 409 when several instances are enabled). */
typedef struct tb_target {
    const char *org_id;
    const char *instance_id;
    const char *topic;
} tb_target;

typedef struct tb_header {
    const char *name;
    const void *value;
    size_t value_len;
} tb_header;

typedef struct tb_record_in {
    const void *key; /* NULL = keyless */
    size_t key_len;
    const tb_header *headers;
    size_t header_count;
    const void *payload;
    size_t payload_len;
} tb_record_in;

typedef struct tb_publish_result {
    uint32_t published;
    uint32_t schema_rejected;
    uint32_t schema_dropped;
    char *correlation_id; /* NULL when absent */
} tb_publish_result;
void tb_publish_result_clear(tb_publish_result *r);

typedef struct tb_header_out {
    char *name;
    unsigned char *value;
    size_t value_len;
} tb_header_out;

typedef struct tb_record_out {
    char *topic;
    uint32_t partition;
    uint64_t offset;
    int64_t timestamp_ms;
    unsigned char *key; /* NULL when keyless */
    size_t key_len;
    tb_header_out *headers;
    size_t header_count;
    unsigned char *payload;
    size_t payload_len;
    uint32_t schema_id;
} tb_record_out;

typedef struct tb_consume_result {
    tb_record_out *records;
    size_t count;
} tb_consume_result;
void tb_consume_result_clear(tb_consume_result *r);

/* Delivery mode of tb_consume (the `commit` query parameter, always sent). */
typedef enum { TB_COMMIT_MANUAL = 0, TB_COMMIT_AUTO = 1 } tb_commit_mode;

/* offset is the NEXT offset to read: last processed offset + 1. */
typedef struct tb_offset {
    uint32_t partition;
    uint64_t offset;
} tb_offset;

typedef struct tb_commit_result {
    tb_offset *offsets; /* the group's committed offset per named partition, after the call */
    size_t count;
} tb_commit_result;
void tb_commit_result_clear(tb_commit_result *r);

typedef struct tb_record_schema {
    char *subject;
    char *schema_type;
    uint32_t version;
    uint32_t schema_id;
    int derived;
    char *schema;
} tb_record_schema;
void tb_record_schema_clear(tb_record_schema *r);

typedef struct tb_schema_register_result {
    long http_status; /* 201 new version, 200 identical schema already there */
    char *subject;
    uint32_t version;
    uint32_t schema_ref_id;
    int deduplicated;
} tb_schema_register_result;
void tb_schema_register_result_clear(tb_schema_register_result *r);

typedef struct tb_schema_version {
    char *subject;
    uint32_t version;
    uint32_t schema_ref_id;
    char *content_hash;
    int64_t created_at_ms;
    char *schema_text;
} tb_schema_version;
void tb_schema_version_clear(tb_schema_version *r);

/* POST .../records. 1..1000 records. correlation_id may be NULL. */
tb_status tb_publish(tb_client *c, const tb_target *t, const tb_record_in *records,
                     size_t count, int create_if_missing, const char *correlation_id,
                     tb_publish_result *out, tb_error *err);

/* GET .../records (long poll). max_records <= 0 and wait_ms < 0 use the server
 * defaults (100 records, 5000 ms); the server clamps to 1000 and 5000. */
tb_status tb_consume(tb_client *c, const tb_target *t, const char *group,
                     int max_records, int wait_ms, tb_commit_mode mode,
                     tb_consume_result *out, tb_error *err);

/* POST .../commit. 1..1024 offsets, each partition at most once. Idempotent: an
 * offset at or below the committed one changes nothing (the reply shows the
 * real offset), so repeat the same call after a 503 or 504. */
tb_status tb_commit(tb_client *c, const tb_target *t, const char *group,
                    const tb_offset *offsets, size_t count, tb_commit_result *out,
                    tb_error *err);

/* Commits exactly what `batch` contained (max offset + 1 per partition). An
 * empty batch sends nothing and returns TB_OK with an empty result. */
tb_status tb_commit_records(tb_client *c, const tb_target *t, const char *group,
                            const tb_consume_result *batch, tb_commit_result *out,
                            tb_error *err);

/* GET .../topics/{topic}/schemas/{schema_id}. t->instance_id is required. */
tb_status tb_get_record_schema(tb_client *c, const tb_target *t, uint32_t schema_id,
                               tb_record_schema *out, tb_error *err);

/* POST .../schemas/subjects/{subject}/versions. compatibility may be NULL. */
tb_status tb_schema_register(tb_client *c, const char *org_id, const char *instance_id,
                             const char *subject, const char *schema_type,
                             const char *schema_text, const char *compatibility,
                             tb_schema_register_result *out, tb_error *err);

/* GET .../schemas/subjects/{subject}/versions/{version}; version is "latest"
 * or a positive number written as text. */
tb_status tb_schema_get(tb_client *c, const char *org_id, const char *instance_id,
                        const char *subject, const char *version,
                        tb_schema_version *out, tb_error *err);

/* ---- Pure helpers (no network); exposed so they can be unit-tested. -------- */

/* Backoff of a client loop. Returns how long to wait (ms) before retry number
 * `attempt` (0 = the first retry) of a request that answered HTTP `status` with
 * error code `code` (may be NULL), or -1 when it must not be retried: 429 and
 * 503 are retried (nothing was applied); 504 only when `idempotent` (a commit);
 * everything else never, and `bus_partially_published` never whatever its
 * status (part of the publish is stored or in the DLQ: see
 * tb_parse_partial_publish); at most 5 retries. `retry_after_s` (-1 when
 * absent) is honoured, default 1 s, one wait capped at 30 s. */
long tb_error_retry_delay_ms(long status, const char *code, long retry_after_s, int attempt,
                             int idempotent);

/* Deprecated: kept with its signature and behaviour for callers built against
 * earlier releases. It decides by `status` alone, so it would repeat a
 * `bus_partially_published` an older node answered with 429 or 503; use
 * tb_error_retry_delay_ms, which also takes the error code. */
long tb_retry_delay_ms(long status, long retry_after_s, int attempt, int idempotent);

/* What became of one record of a publish that failed with 500
 * `bus_partially_published` (see tb_parse_partial_publish). */
typedef enum {
    TB_RECORD_STORED = 0,     /* in the topic and confirmed: never send it again */
    TB_RECORD_NOT_STORED = 1, /* no node stored it, nor its DLQ copy: it may be sent again */
    TB_RECORD_UNCERTAIN = 2,  /* stored or not, in the topic or the DLQ, unknown: left to the caller */
    TB_RECORD_DIVERTED = 3,   /* rejected by the topic schema, its copy is in the DLQ: never send it again */
    TB_RECORD_DUPLICATE = 4   /* dropped by the topic's idempotency key, its key is stored or an earlier
                                 record of the call carries it: never send it again */
} tb_record_fate;

typedef struct tb_partial_publish {
    char *cause;           /* error.cause, the code of the step that failed; may be NULL */
    long cause_status;     /* error.cause_status (429, 503, 504, 500...); 0 when absent */
    tb_record_fate *fates; /* one per record of the call, in the order sent */
    size_t count;
} tb_partial_publish;
void tb_partial_publish_clear(tb_partial_publish *p);

/* The fate of each of the `count` records a publish sent, from the
 * error.record_states of a `bus_partially_published` answer ("stored",
 * "not_stored", "uncertain", "dlq", "duplicate"). Send the TB_RECORD_NOT_STORED
 * records again only when tb_error_retry_delay_ms() allows it for cause_status
 * and cause. Sending an uncertain record again may store it twice, and the
 * topic's idempotency key does not cover it; sending a diverted one again
 * writes a second DLQ copy; sending a duplicate again can reach a partition
 * leader whose dedup store lacks its key and store it a second time (an
 * earlier record of the call with the same key has its own fate). When
 * record_states does not hold `count` entries
 * every record is TB_RECORD_UNCERTAIN, and so is an entry this client does
 * not know. TB_ERR_ARG when `err` is no partial publish, TB_ERR_PARSE when its
 * body is not the documented JSON. */
tb_status tb_parse_partial_publish(const tb_error *err, size_t count, tb_partial_publish *out);

char *tb_base64_encode(const void *data, size_t len);
tb_status tb_base64_decode(const char *text, unsigned char **out, size_t *out_len);
char *tb_url_encode(const char *text);
/* NDJSON body of a publish; one line per record. */
tb_status tb_build_publish_body(const tb_record_in *records, size_t count, char **out);
/* `query` is appended after org_id (e.g. "group=g&wait_ms=0") or NULL. */
char *tb_records_url(const char *base_url, const tb_target *t, const char *query);
/* URL of POST .../commit with org_id and the (URL-encoded) group. */
char *tb_commit_url(const char *base_url, const tb_target *t, const char *group);
/* Query of a consume after org_id; max_records <= 0 / wait_ms < 0 are omitted. */
char *tb_consume_query(const char *group, int max_records, int wait_ms, tb_commit_mode mode);
/* JSON body of a commit; TB_ERR_ARG for an empty list. */
tb_status tb_build_commit_body(const tb_offset *offsets, size_t count, char **out);
/* Offsets to commit for a batch: max(offset)+1 per partition, ascending by
 * partition. *out is malloc'd (NULL and 0 for an empty batch). */
tb_status tb_offsets_from_records(const tb_record_out *records, size_t count,
                                  tb_offset **out, size_t *out_count);
tb_status tb_parse_commit_result(const char *body, tb_commit_result *out);
char *tb_build_register_body(const char *schema_type, const char *schema_text,
                             const char *compatibility);
tb_status tb_parse_error(long http_status, const char *body, long retry_after_s,
                         tb_error *err);
tb_status tb_parse_publish_result(const char *body, tb_publish_result *out);
tb_status tb_parse_consume_result(const char *body, tb_consume_result *out);

#ifdef __cplusplus
}
#endif

#endif /* TENTABUS_H */
