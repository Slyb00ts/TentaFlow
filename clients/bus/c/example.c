/*
 * example.c - runnable TentaBus C example, also the driver run-interop.sh uses.
 *
 * Environment: TENTABUS_URL, TENTABUS_KEY, TENTABUS_ORG, TENTABUS_INSTANCE,
 * TENTABUS_TOPIC; optional TENTABUS_GROUP (required to consume with a general
 * key: "k:<key_id returned at key creation>" or "k:<key_id>.<name>") and
 * TENTABUS_CREATE=1. TENTABUS_COMMIT=manual|auto (default manual) selects the
 * delivery mode of consume; `--commit manual|auto` overrides it.
 * TLS: TENTABUS_CA_FILE=<PEM path> trusts that CA (a node with a certificate of
 * its own CA); TENTABUS_INSECURE=1 turns verification off (DEVELOPMENT ONLY).
 * 429 and 503 (and 504 of a commit) are retried after the Retry-After the node
 * names, 1 s when it names none, at most 5 times; a retry is logged to stderr.
 * A publish that failed with 500 bus_partially_published is never repeated
 * whole: only the records no node stored are sent again (when its cause was a
 * 429 or 503), records sent to the DLQ and records the topic's idempotency key
 * dropped as duplicates are not, and uncertain records are left to the caller.
 *
 * Usage: example [publish|consume|reread|badkey|record-schema|schema-register|schema-get] ...
 * Without arguments it publishes a small batch and reads it back.
 */
#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "tentabus.h"

#define LANG "c"

static const char *env_or(const char *name, const char *def) {
    const char *v = getenv(name);
    return (v && *v) ? v : def;
}

static const char *need_env(const char *name) {
    const char *v = getenv(name);
    if (!v || !*v) {
        fprintf(stderr, "missing environment variable %s\n", name);
        exit(64);
    }
    return v;
}

/* Applies TENTABUS_CA_FILE / TENTABUS_INSECURE to a client. */
static void apply_tls_env(tb_client *c) {
    const char *ca = getenv("TENTABUS_CA_FILE");
    if (ca && *ca) tb_client_set_ca_file(c, ca);
    const char *insecure = getenv("TENTABUS_INSECURE");
    if (insecure && strcmp(insecure, "1") == 0) {
        fprintf(stderr, "WARNING: TENTABUS_INSECURE=1, TLS verification is off (development only)\n");
        tb_client_set_insecure(c, 1);
    }
}

/* After a failed call: true (and the wait done) when it is to be repeated. */
static int backoff(tb_status st, tb_error *err, int *attempt, int idempotent) {
    if (st != TB_ERR_HTTP) return 0;
    long ms = tb_error_retry_delay_ms(err->http_status, err->code, err->retry_after_s, *attempt,
                                      idempotent);
    if (ms < 0) return 0;
    fprintf(stderr, "RETRY status=%ld wait_ms=%ld\n", err->http_status, ms);
    tb_error_clear(err);
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
    nanosleep(&ts, NULL);
    (*attempt)++;
    return 1;
}

/* Publishes `recs` (n >= 1), repeating 429 and 503. A 500 bus_partially_published
 * is never repeated whole: only the records no node stored are sent again, when
 * the cause allows a retry. Records rejected by the topic schema whose copy is
 * in the DLQ are not sent again (that would write a second copy) and are
 * counted in *diverted. Records the topic's idempotency key dropped as
 * duplicates are not sent again (another partition leader may not know their
 * key and store them twice) and are counted in *duplicates. Uncertain records
 * are not sent again either: they may
 * or may not be stored, sending them again may store them twice (the topic's
 * idempotency key does not cover them), so they are left to the caller and
 * counted in *uncertain. res->published counts the stored records of every
 * attempt. */
static tb_status publish_retrying(tb_client *c, const tb_target *t, const tb_record_in *recs, size_t n,
                                  int create, tb_publish_result *res, size_t *diverted, size_t *duplicates,
                                  size_t *uncertain, tb_error *err) {
    tb_record_in *pending = malloc(n * sizeof *pending);
    if (!pending) return TB_ERR_MEMORY;
    memcpy(pending, recs, n * sizeof *pending);
    size_t left = n;
    uint32_t stored = 0;
    int attempt = 0;
    tb_status st;
    *diverted = 0;
    *duplicates = 0;
    *uncertain = 0;
    for (;;) {
        st = tb_publish(c, t, pending, left, create, NULL, res, err);
        if (st == TB_OK) {
            res->published += stored;
            break;
        }
        tb_partial_publish partial;
        if (st != TB_ERR_HTTP || tb_parse_partial_publish(err, left, &partial) != TB_OK) {
            if (backoff(st, err, &attempt, 0)) continue;
            break;
        }
        size_t keep = 0;
        for (size_t i = 0; i < left; i++) {
            if (partial.fates[i] == TB_RECORD_STORED) stored++;
            if (partial.fates[i] == TB_RECORD_DIVERTED) (*diverted)++;
            if (partial.fates[i] == TB_RECORD_DUPLICATE) (*duplicates)++;
            if (partial.fates[i] == TB_RECORD_UNCERTAIN) (*uncertain)++;
            if (partial.fates[i] == TB_RECORD_NOT_STORED) pending[keep++] = pending[i];
        }
        long ms = tb_error_retry_delay_ms(partial.cause_status, partial.cause, -1, attempt, 0);
        long cause_status = partial.cause_status;
        fprintf(stderr, "PARTIAL stored=%u resend=%zu dlq=%zu duplicate=%zu uncertain=%zu cause=%s\n", stored,
                keep, *diverted, *duplicates, *uncertain, partial.cause ? partial.cause : "");
        tb_partial_publish_clear(&partial);
        left = keep;
        if (left == 0) { /* nothing left to send: the rest is stored or the caller's */
            tb_error_clear(err);
            memset(res, 0, sizeof *res);
            res->published = stored;
            st = TB_OK;
            break;
        }
        if (ms < 0) break;
        fprintf(stderr, "RETRY status=%ld wait_ms=%ld\n", cause_status, ms);
        tb_error_clear(err);
        struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
        nanosleep(&ts, NULL);
        attempt++;
    }
    free(pending);
    return st;
}

static tb_status consume_retrying(tb_client *c, const tb_target *t, const char *group, int wait_ms,
                                  tb_commit_mode mode, tb_consume_result *res, tb_error *err) {
    int attempt = 0;
    tb_status st;
    do st = tb_consume(c, t, group, 100, wait_ms, mode, res, err);
    while (backoff(st, err, &attempt, 0));
    return st;
}

/* A commit is idempotent: a 504 (outcome unknown) is repeated with the same offsets. */
static tb_status commit_retrying(tb_client *c, const tb_target *t, const char *group,
                                 const tb_consume_result *batch, tb_commit_result *out, tb_error *err) {
    int attempt = 0;
    tb_status st;
    do st = tb_commit_records(c, t, group, batch, out, err);
    while (backoff(st, err, &attempt, 1));
    return st;
}

static void print_error(tb_status st, const tb_error *err) {
    if (st == TB_ERR_HTTP) {
        printf("ERROR status=%ld code=%s message=%s retry_after=%ld\n", err->http_status,
               err->code ? err->code : "", err->message ? err->message : "", err->retry_after_s);
    } else {
        static const char *names[] = {"ok", "invalid_argument", "out_of_memory", "transport", "http", "parse"};
        printf("ERROR status=0 code=client_%s message=%s retry_after=-1\n", names[(int)st < 6 ? (int)st : 0],
               err->detail ? err->detail : "");
    }
}

/* The payload of record `seq`, identical in every language of the interop. */
static char *make_payload(const char *tag, int seq) {
    const char *text = "za\xc5\xbc\xc3\xb3\xc5\x82\xc4\x87 \\\"q\\\" \\\\ end";
    size_t n = strlen(tag) + strlen(text) + 96;
    char *p = malloc(n);
    snprintf(p, n, "{\"tag\":\"%s\",\"lang\":\"" LANG "\",\"seq\":%d,\"text\":\"%s\"}", tag, seq, text);
    return p;
}

static int cmd_publish(tb_client *c, const tb_target *t, const char *tag, int count) {
    tb_record_in *recs = calloc((size_t)count, sizeof *recs);
    tb_header *hdrs = calloc((size_t)count, sizeof *hdrs);
    char **keys = calloc((size_t)count, sizeof *keys);
    char **payloads = calloc((size_t)count, sizeof *payloads);
    for (int i = 0; i < count; i++) {
        keys[i] = malloc(32);
        snprintf(keys[i], 32, LANG "-%d", i + 1);
        payloads[i] = make_payload(tag, i + 1);
        hdrs[i].name = "lang";
        hdrs[i].value = LANG;
        hdrs[i].value_len = strlen(LANG);
        recs[i].key = keys[i];
        recs[i].key_len = strlen(keys[i]);
        recs[i].headers = &hdrs[i];
        recs[i].header_count = 1;
        recs[i].payload = payloads[i];
        recs[i].payload_len = strlen(payloads[i]);
    }
    tb_publish_result res;
    tb_error err;
    size_t diverted = 0, duplicates = 0, uncertain = 0;
    tb_status st = publish_retrying(c, t, recs, (size_t)count, getenv("TENTABUS_CREATE") != NULL, &res,
                                    &diverted, &duplicates, &uncertain, &err);
    int rc = 0;
    if (st == TB_OK) {
        printf("PUBLISHED %u\n", res.published);
        tb_publish_result_clear(&res);
        if (diverted) printf("DLQ %zu\n", diverted); /* rejected by the schema, kept in the DLQ */
        if (duplicates) printf("DUPLICATE %zu\n", duplicates); /* its key is already stored */
        if (uncertain) { /* the caller decides: check them, or send them again and accept duplicates */
            printf("UNCERTAIN %zu\n", uncertain);
            rc = 5;
        }
    } else {
        print_error(st, &err);
        tb_error_clear(&err);
        rc = 1;
    }
    for (int i = 0; i < count; i++) {
        free(keys[i]);
        free(payloads[i]);
    }
    free(recs);
    free(hdrs);
    free(keys);
    free(payloads);
    return rc;
}

static int parse_mode(const char *text, tb_commit_mode *mode) {
    if (!strcmp(text, "manual")) *mode = TB_COMMIT_MANUAL;
    else if (!strcmp(text, "auto")) *mode = TB_COMMIT_AUTO;
    else return 0;
    return 1;
}

static void print_committed(const tb_commit_result *r) {
    printf("COMMITTED");
    for (size_t i = 0; i < r->count; i++)
        printf("%c%u=%llu", i ? ',' : ' ', (unsigned)r->offsets[i].partition,
               (unsigned long long)r->offsets[i].offset);
    printf("\n");
}

static int cmd_consume(tb_client *c, const tb_target *t, const char *group, const char *tag,
                       int expect, int timeout_s, tb_commit_mode mode) {
    char needle[256];
    snprintf(needle, sizeof needle, "\"tag\":\"%s\"", tag);
    int found = 0;
    time_t deadline = time(NULL) + timeout_s;
    while (found < expect && time(NULL) < deadline) {
        tb_consume_result res;
        tb_error err;
        tb_status st = consume_retrying(c, t, group, 2000, mode, &res, &err);
        if (st != TB_OK) {
            print_error(st, &err);
            tb_error_clear(&err);
            return 1;
        }
        for (size_t i = 0; i < res.count; i++) {
            const tb_record_out *r = &res.records[i];
            char *pl = malloc(r->payload_len + 1);
            memcpy(pl, r->payload, r->payload_len);
            pl[r->payload_len] = '\0';
            if (strstr(pl, needle)) {
                char *b64 = tb_base64_encode(r->payload, r->payload_len);
                printf("REC key=%.*s hdr=", (int)r->key_len, r->key ? (const char *)r->key : "");
                for (size_t h = 0; h < r->header_count; h++)
                    if (strcmp(r->headers[h].name, "lang") == 0)
                        printf("%.*s", (int)r->headers[h].value_len, (const char *)r->headers[h].value);
                printf(" payload_b64=%s\n", b64);
                free(b64);
                found++;
            }
            free(pl);
        }
        if (mode == TB_COMMIT_MANUAL && res.count > 0) {
            tb_commit_result cr;
            st = commit_retrying(c, t, group, &res, &cr, &err);
            if (st != TB_OK) {
                tb_consume_result_clear(&res);
                print_error(st, &err);
                tb_error_clear(&err);
                return 1;
            }
            print_committed(&cr);
            tb_commit_result_clear(&cr);
        }
        tb_consume_result_clear(&res);
    }
    printf("COUNT %d\n", found);
    return found >= expect ? 0 : 3;
}

static int same_position(const tb_record_out *a, const tb_record_out *b) {
    return a->partition == b->partition && a->offset == b->offset;
}

static int same_batch(const tb_consume_result *a, const tb_consume_result *b) {
    if (a->count != b->count) return 0;
    for (size_t i = 0; i < a->count; i++)
        if (!same_position(&a->records[i], &b->records[i])) return 0;
    return 1;
}

/* Two uncommitted polls return the same records; after a commit the third does not. */
static int cmd_reread(tb_client *c, const tb_target *t, const char *group, int wait_ms) {
    tb_consume_result r1, r2, r3;
    tb_commit_result cr;
    tb_error err;
    tb_status st = consume_retrying(c, t, group, wait_ms, TB_COMMIT_MANUAL, &r1, &err);
    if (st != TB_OK) goto fail;
    if (r1.count == 0) {
        tb_consume_result_clear(&r1);
        printf("ERROR status=0 code=client_empty message=nothing to reread retry_after=-1\n");
        return 1;
    }
    printf("READ1 %zu\n", r1.count);
    st = consume_retrying(c, t, group, wait_ms, TB_COMMIT_MANUAL, &r2, &err);
    if (st != TB_OK) {
        tb_consume_result_clear(&r1);
        goto fail;
    }
    printf("READ2 %zu\n", r2.count);
    printf("SAME %d\n", same_batch(&r1, &r2));
    tb_consume_result_clear(&r2);
    st = commit_retrying(c, t, group, &r1, &cr, &err);
    if (st != TB_OK) {
        tb_consume_result_clear(&r1);
        goto fail;
    }
    print_committed(&cr);
    tb_commit_result_clear(&cr);
    st = consume_retrying(c, t, group, wait_ms, TB_COMMIT_MANUAL, &r3, &err);
    if (st != TB_OK) {
        tb_consume_result_clear(&r1);
        goto fail;
    }
    size_t overlap = 0;
    for (size_t i = 0; i < r3.count; i++)
        for (size_t j = 0; j < r1.count; j++)
            if (same_position(&r3.records[i], &r1.records[j])) {
                overlap++;
                break;
            }
    printf("READ3 %zu\nOVERLAP %zu\n", r3.count, overlap);
    tb_consume_result_clear(&r1);
    tb_consume_result_clear(&r3);
    return 0;
fail:
    print_error(st, &err);
    tb_error_clear(&err);
    return 1;
}

static int cmd_badkey(const char *url, const tb_target *t) {
    tb_client *c = tb_client_new(url, "tfk_invalid_key_for_interop_test");
    apply_tls_env(c);
    tb_record_in rec = {0};
    rec.payload = "x";
    rec.payload_len = 1;
    tb_publish_result res;
    tb_error err;
    tb_status st = tb_publish(c, t, &rec, 1, 0, NULL, &res, &err);
    tb_client_free(c);
    if (st == TB_ERR_HTTP && (err.http_status == 401 || err.http_status == 403)) {
        print_error(st, &err);
        tb_error_clear(&err);
        return 0;
    }
    printf("UNEXPECTED status=%d\n", (int)st);
    if (st == TB_OK) tb_publish_result_clear(&res);
    else tb_error_clear(&err);
    return 2;
}

static void print_text_b64(const char *label, const char *text) {
    char *b64 = tb_base64_encode(text, strlen(text));
    printf("%s %s\n", label, b64);
    free(b64);
}

int main(int argc, char **argv) {
    const char *url = need_env("TENTABUS_URL"), *key = need_env("TENTABUS_KEY");
    tb_target t = {need_env("TENTABUS_ORG"), env_or("TENTABUS_INSTANCE", NULL), need_env("TENTABUS_TOPIC")};
    const char *cmd = argc > 1 ? argv[1] : "demo";
    if (strcmp(cmd, "badkey") == 0) return cmd_badkey(url, &t);
    tb_client *c = tb_client_new(url, key);
    if (!c) return 70;
    apply_tls_env(c);
    int rc = 0;
    tb_error err;
    if (strcmp(cmd, "publish") == 0 || strcmp(cmd, "consume") == 0 || strcmp(cmd, "demo") == 0 ||
        strcmp(cmd, "reread") == 0) {
        const char *tag = "demo", *group = env_or("TENTABUS_GROUP", "example"), *n = "3";
        int expect = 3, timeout = 30, wait_ms = 500;
        tb_commit_mode mode = TB_COMMIT_MANUAL;
        if (!parse_mode(env_or("TENTABUS_COMMIT", "manual"), &mode)) {
            fprintf(stderr, "TENTABUS_COMMIT must be manual or auto\n");
            tb_client_free(c);
            return 64;
        }
        for (int i = 2; i + 1 < argc; i += 2) {
            if (!strcmp(argv[i], "--tag")) tag = argv[i + 1];
            else if (!strcmp(argv[i], "--count") || !strcmp(argv[i], "--expect")) {
                n = argv[i + 1];
                expect = atoi(n);
            } else if (!strcmp(argv[i], "--group")) group = argv[i + 1];
            else if (!strcmp(argv[i], "--timeout")) timeout = atoi(argv[i + 1]);
            else if (!strcmp(argv[i], "--wait-ms")) wait_ms = atoi(argv[i + 1]);
            else if (!strcmp(argv[i], "--commit") && !parse_mode(argv[i + 1], &mode)) {
                fprintf(stderr, "--commit must be manual or auto\n");
                tb_client_free(c);
                return 64;
            }
        }
        if (!strcmp(cmd, "publish")) rc = cmd_publish(c, &t, tag, expect);
        else if (!strcmp(cmd, "consume")) rc = cmd_consume(c, &t, group, tag, expect, timeout, mode);
        else if (!strcmp(cmd, "reread")) rc = cmd_reread(c, &t, group, wait_ms);
        else {
            rc = cmd_publish(c, &t, tag, 3);
            if (!rc) rc = cmd_consume(c, &t, group, tag, 3, timeout, mode);
        }
    } else if (!strcmp(cmd, "record-schema") && argc > 2) {
        tb_record_schema rs;
        tb_status st = tb_get_record_schema(c, &t, (uint32_t)strtoul(argv[2], NULL, 10), &rs, &err);
        if (st == TB_OK) {
            printf("RECSCHEMA subject=%s type=%s version=%u id=%u derived=%d\n", rs.subject,
                   rs.schema_type, rs.version, rs.schema_id, rs.derived);
            print_text_b64("TEXT_B64", rs.schema);
            tb_record_schema_clear(&rs);
        } else {
            print_error(st, &err);
            tb_error_clear(&err);
            rc = 1;
        }
    } else if (!strcmp(cmd, "schema-register") && argc > 4) {
        tb_schema_register_result rr;
        tb_status st = tb_schema_register(c, t.org_id, t.instance_id, argv[2], argv[3], argv[4],
                                          argc > 5 ? argv[5] : NULL, &rr, &err);
        if (st == TB_OK) {
            printf("REGISTERED subject=%s version=%u ref_id=%u dedup=%d status=%ld\n", rr.subject,
                   rr.version, rr.schema_ref_id, rr.deduplicated, rr.http_status);
            tb_schema_register_result_clear(&rr);
        } else {
            print_error(st, &err);
            tb_error_clear(&err);
            rc = 1;
        }
    } else if (!strcmp(cmd, "schema-get") && argc > 2) {
        tb_schema_version sv;
        tb_status st = tb_schema_get(c, t.org_id, t.instance_id, argv[2], argc > 3 ? argv[3] : "latest", &sv, &err);
        if (st == TB_OK) {
            printf("SCHEMA subject=%s version=%u ref_id=%u\n", sv.subject, sv.version, sv.schema_ref_id);
            print_text_b64("TEXT_B64", sv.schema_text);
            tb_schema_version_clear(&sv);
        } else {
            print_error(st, &err);
            tb_error_clear(&err);
            rc = 1;
        }
    } else {
        fprintf(stderr, "unknown command '%s'\n", cmd);
        rc = 64;
    }
    tb_client_free(c);
    return rc;
}
