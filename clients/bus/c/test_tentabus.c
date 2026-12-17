/* Unit tests of the C client; no network except a one-shot loopback server that
 * records the raw bytes of one request (the Content-Length check). */
#define _POSIX_C_SOURCE 200809L
#include <arpa/inet.h>
#include <assert.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <strings.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "tentabus.h"

/* Value of the Content-Length header in raw request text, or NULL. */
static const char *strcasestr_compat(const char *raw) {
    for (const char *p = raw; *p; p++)
        if ((p == raw || p[-1] == '\n') && strncasecmp(p, "content-length:", 15) == 0) return p + 15;
    return NULL;
}

static int failures = 0;
#define CHECK(cond)                                                    \
    do {                                                               \
        if (!(cond)) {                                                 \
            fprintf(stderr, "%s:%d: CHECK failed: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                \
        }                                                              \
    } while (0)

static void test_base64(void) {
    const char *cases[][2] = {{"", ""}, {"f", "Zg=="}, {"fo", "Zm8="}, {"foo", "Zm9v"}, {"foob", "Zm9vYg=="}};
    for (int i = 0; i < 5; i++) {
        char *e = tb_base64_encode(cases[i][0], strlen(cases[i][0]));
        CHECK(strcmp(e, cases[i][1]) == 0);
        free(e);
        unsigned char *d;
        size_t n;
        CHECK(tb_base64_decode(cases[i][1], &d, &n) == TB_OK);
        CHECK(n == strlen(cases[i][0]) && memcmp(d, cases[i][0], n) == 0);
        free(d);
    }
    unsigned char *d;
    size_t n;
    CHECK(tb_base64_decode("Zm9", &d, &n) == TB_ERR_PARSE);
    CHECK(tb_base64_decode("Zm9v!A==", &d, &n) == TB_ERR_PARSE);
    CHECK(tb_base64_decode("Zg=A", &d, &n) == TB_ERR_PARSE);
}

static void test_publish_body(void) {
    tb_header h[2] = {{"source", "erp", 3}, {"we\"ird", "x", 1}};
    tb_record_in recs[2] = {{"ord-1", 5, h, 2, "{\"id\":1}", 8}, {NULL, 0, NULL, 0, "hi", 2}};
    char *body;
    CHECK(tb_build_publish_body(recs, 2, &body) == TB_OK);
    CHECK(strcmp(body,
                 "{\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\",\"we\\\"ird\":\"eA==\"},"
                 "\"payload_b64\":\"eyJpZCI6MX0=\"}\n"
                 "{\"payload_b64\":\"aGk=\"}\n") == 0);
    free(body);
    CHECK(tb_build_publish_body(recs, 0, &body) == TB_ERR_ARG);
}

static void test_urls(void) {
    tb_target t = {"acme", "tentabus-0a1b2c3d", "orders.created"};
    char *u = tb_records_url("http://h:1", &t, "group=k%3Aab.w&wait_ms=0");
    CHECK(strcmp(u, "http://h:1/v1/bus/instances/tentabus-0a1b2c3d/topics/orders.created/records?"
                    "org_id=acme&group=k%3Aab.w&wait_ms=0") == 0);
    free(u);
    tb_target legacy = {"a b", NULL, "t1"};
    u = tb_records_url("http://h:1", &legacy, NULL);
    CHECK(strcmp(u, "http://h:1/v1/bus/topics/t1/records?org_id=a%20b") == 0);
    free(u);
    char *e = tb_url_encode("k:uid.name/x");
    CHECK(strcmp(e, "k%3Auid.name%2Fx") == 0);
    free(e);
}

static void test_register_body(void) {
    char *b = tb_build_register_body("json_schema", "{\"a\":\"b\\n\"}\n", "full");
    CHECK(strcmp(b, "{\"schema_type\":\"json_schema\",\"schema_text\":\"{\\\"a\\\":\\\"b\\\\n\\\"}\\n\","
                    "\"compatibility\":\"full\"}") == 0);
    free(b);
    b = tb_build_register_body("avro", "x", NULL);
    CHECK(strcmp(b, "{\"schema_type\":\"avro\",\"schema_text\":\"x\"}") == 0);
    free(b);
}

static void test_parse_error(void) {
    tb_error e;
    CHECK(tb_parse_error(403, "{\"error\":{\"type\":\"permission_error\",\"message\":\"no\",\"code\":\"permission_error\"}}", -1, &e) == TB_ERR_HTTP);
    CHECK(e.http_status == 403 && strcmp(e.code, "permission_error") == 0 && strcmp(e.type, "permission_error") == 0 && strcmp(e.message, "no") == 0 && e.retry_after_s == -1);
    tb_error_clear(&e);
    tb_parse_error(409, "{\"error\":\"bus_instance_ambiguous\",\"instances\":[\"a\",\"b\"],\"message\":\"pick one\"}", -1, &e);
    CHECK(strcmp(e.code, "bus_instance_ambiguous") == 0 && strcmp(e.message, "pick one") == 0 && e.type == NULL);
    tb_error_clear(&e);
    tb_parse_error(404, "{\"error\":\"bus_instance_not_found\"}", -1, &e);
    CHECK(strcmp(e.code, "bus_instance_not_found") == 0 && e.message == NULL);
    tb_error_clear(&e);
    tb_parse_error(429, "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow\",\"code\":\"rate_limit_exceeded\"}}", 7, &e);
    CHECK(e.retry_after_s == 7 && strcmp(e.code, "rate_limit_exceeded") == 0);
    tb_error_clear(&e);
    tb_parse_error(502, "<html>Bad Gateway</html>", -1, &e);
    CHECK(e.http_status == 502 && e.code == NULL && strcmp(e.body, "<html>Bad Gateway</html>") == 0);
    tb_error_clear(&e);
}

static void test_parse_publish(void) {
    tb_publish_result r;
    CHECK(tb_parse_publish_result("{\"published\":2,\"schema_rejected\":1,\"schema_dropped\":0,\"correlation_id\":null,\"correlation_ids\":[\"a\",\"b\"]}", &r) == TB_OK);
    CHECK(r.published == 2 && r.schema_rejected == 1 && r.schema_dropped == 0 && r.correlation_id == NULL);
    tb_publish_result_clear(&r);
    CHECK(tb_parse_publish_result("{\"published\":1,\"correlation_id\":\"cid-1\"}", &r) == TB_OK);
    CHECK(strcmp(r.correlation_id, "cid-1") == 0);
    tb_publish_result_clear(&r);
    CHECK(tb_parse_publish_result("not json", &r) == TB_ERR_PARSE);
    CHECK(tb_parse_publish_result("{\"published\":-1}", &r) == TB_ERR_PARSE);
}

static void test_parse_consume(void) {
    const char *body =
        "{\"records\":[{\"topic\":\"t\",\"partition\":1,\"offset\":41,\"timestamp_ms\":1764500000000,"
        "\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload\":\"eyJpZCI6MX0=\",\"schema_id\":3},"
        "{\"topic\":\"t\",\"partition\":0,\"offset\":42,\"timestamp_ms\":5,\"key\":null,\"headers\":{},"
        "\"payload\":\"w7PFvA==\",\"schema_id\":0}]}";
    tb_consume_result r;
    CHECK(tb_parse_consume_result(body, &r) == TB_OK);
    CHECK(r.count == 2);
    CHECK(strcmp(r.records[0].topic, "t") == 0 && r.records[0].partition == 1 && r.records[0].offset == 41);
    CHECK(r.records[0].timestamp_ms == 1764500000000LL && r.records[0].schema_id == 3);
    CHECK(r.records[0].key_len == 5 && memcmp(r.records[0].key, "ord-1", 5) == 0);
    CHECK(r.records[0].header_count == 1 && strcmp(r.records[0].headers[0].name, "source") == 0 &&
          r.records[0].headers[0].value_len == 3 && memcmp(r.records[0].headers[0].value, "erp", 3) == 0);
    CHECK(r.records[0].payload_len == 8 && memcmp(r.records[0].payload, "{\"id\":1}", 8) == 0);
    CHECK(r.records[1].key == NULL && r.records[1].header_count == 0 && r.records[1].payload_len == 4);
    tb_consume_result_clear(&r);
    /* 64-bit offsets and the full u32 schema id must survive parsing. */
    CHECK(tb_parse_consume_result("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":9007199254740993,"
                                  "\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":4294967295}]}", &r) == TB_OK);
    CHECK(r.records[0].offset == 9007199254740993ULL && r.records[0].schema_id == 4294967295ULL);
    tb_consume_result_clear(&r);
    CHECK(tb_parse_consume_result("{\"records\":[]}", &r) == TB_OK && r.count == 0);
    tb_consume_result_clear(&r);
    CHECK(tb_parse_consume_result("{\"records\":[{\"topic\":\"t\"}]}", &r) == TB_ERR_PARSE);
    CHECK(tb_parse_consume_result("{\"nope\":1}", &r) == TB_ERR_PARSE);
}

static void test_consume_query_and_commit_urls(void) {
    char *q = tb_consume_query("g", 0, -1, TB_COMMIT_MANUAL);
    CHECK(strcmp(q, "group=g&commit=manual") == 0);
    free(q);
    q = tb_consume_query("k:u.w", 50, 0, TB_COMMIT_AUTO);
    CHECK(strcmp(q, "group=k%3Au.w&max_records=50&wait_ms=0&commit=auto") == 0);
    free(q);
    q = tb_consume_query("g", 100, 2000, TB_COMMIT_MANUAL);
    CHECK(strcmp(q, "group=g&max_records=100&wait_ms=2000&commit=manual") == 0);
    free(q);

    tb_target t = {"acme", "tentabus-0a1b2c3d", "orders.created"};
    char *u = tb_commit_url("http://h:1", &t, "k:u.w x");
    CHECK(strcmp(u, "http://h:1/v1/bus/instances/tentabus-0a1b2c3d/topics/orders.created/commit?"
                    "org_id=acme&group=k%3Au.w%20x") == 0);
    free(u);
    tb_target legacy = {"a b", NULL, "t1"};
    u = tb_commit_url("http://h:1", &legacy, "g");
    CHECK(strcmp(u, "http://h:1/v1/bus/topics/t1/commit?org_id=a%20b&group=g") == 0);
    free(u);
}

static void test_commit_body_and_offsets(void) {
    tb_offset two[2] = {{0, 42}, {1, 7}};
    char *body;
    CHECK(tb_build_commit_body(two, 2, &body) == TB_OK);
    CHECK(strcmp(body, "{\"offsets\":[{\"partition\":0,\"offset\":42},{\"partition\":1,\"offset\":7}]}") == 0);
    free(body);
    tb_offset big[1] = {{4294967295u, 9007199254740993ULL}};
    CHECK(tb_build_commit_body(big, 1, &body) == TB_OK);
    CHECK(strcmp(body, "{\"offsets\":[{\"partition\":4294967295,\"offset\":9007199254740993}]}") == 0);
    free(body);
    CHECK(tb_build_commit_body(two, 0, &body) == TB_ERR_ARG && body == NULL);

    /* max(offset)+1 per partition, ascending by partition, whatever the input order. */
    tb_record_out recs[5];
    memset(recs, 0, sizeof recs);
    uint32_t parts[5] = {2, 0, 2, 1, 0};
    uint64_t offs[5] = {10, 4, 12, 5000000000ULL, 3};
    for (int i = 0; i < 5; i++) {
        recs[i].partition = parts[i];
        recs[i].offset = offs[i];
    }
    tb_offset *out;
    size_t n;
    CHECK(tb_offsets_from_records(recs, 5, &out, &n) == TB_OK);
    CHECK(n == 3);
    CHECK(out[0].partition == 0 && out[0].offset == 5);
    CHECK(out[1].partition == 1 && out[1].offset == 5000000001ULL); /* beyond 2^32 */
    CHECK(out[2].partition == 2 && out[2].offset == 13);
    free(out);
    CHECK(tb_offsets_from_records(NULL, 0, &out, &n) == TB_OK && out == NULL && n == 0);
}

static void test_parse_commit_and_errors(void) {
    tb_commit_result r;
    CHECK(tb_parse_commit_result("{\"committed\":[{\"partition\":0,\"offset\":42},"
                                 "{\"partition\":3,\"offset\":9007199254740993}]}", &r) == TB_OK);
    CHECK(r.count == 2 && r.offsets[0].partition == 0 && r.offsets[0].offset == 42);
    CHECK(r.offsets[1].partition == 3 && r.offsets[1].offset == 9007199254740993ULL);
    tb_commit_result_clear(&r);
    CHECK(tb_parse_commit_result("{\"committed\":[]}", &r) == TB_OK && r.count == 0);
    tb_commit_result_clear(&r);
    CHECK(tb_parse_commit_result("{\"committed\":[{\"partition\":0}]}", &r) == TB_ERR_PARSE);
    CHECK(tb_parse_commit_result("{\"committed\":[{\"partition\":0,\"offset\":-1}]}", &r) == TB_ERR_PARSE);
    CHECK(tb_parse_commit_result("{\"nope\":1}", &r) == TB_ERR_PARSE);

    tb_error e;
    CHECK(tb_parse_error(409, "{\"error\":{\"type\":\"conflict_error\",\"message\":\"paused\",\"code\":\"bus_group_paused\"}}", -1, &e) == TB_ERR_HTTP);
    CHECK(e.http_status == 409 && strcmp(e.code, "bus_group_paused") == 0 && e.retry_after_s == -1);
    tb_error_clear(&e);
    CHECK(tb_parse_error(504, "{\"error\":{\"type\":\"server_error\",\"message\":\"repeat\",\"code\":\"bus_forward_outcome_unknown\"}}", -1, &e) == TB_ERR_HTTP);
    CHECK(e.http_status == 504 && strcmp(e.code, "bus_forward_outcome_unknown") == 0);
    tb_error_clear(&e);
    CHECK(tb_parse_error(503, "{\"error\":{\"type\":\"x\",\"message\":\"m\",\"code\":\"bus_not_leader\"}}", 1, &e) == TB_ERR_HTTP);
    CHECK(e.retry_after_s == 1 && strcmp(e.code, "bus_not_leader") == 0);
    tb_error_clear(&e);
}

/* Listens on a loopback port, answers one request with `reply`, and writes the
 * raw request it received to `dump`. Returns the child pid; *port is set. */
static pid_t serve_once(int *port, const char *dump, const char *reply) {
    int ls = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a;
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (bind(ls, (struct sockaddr *)&a, sizeof a) != 0 || listen(ls, 1) != 0) {
        perror("loopback server");
        exit(2);
    }
    socklen_t len = sizeof a;
    getsockname(ls, (struct sockaddr *)&a, &len);
    *port = ntohs(a.sin_port);
    pid_t pid = fork();
    if (pid == 0) {
        int s = accept(ls, NULL, NULL);
        char buf[8192];
        size_t have = 0;
        ssize_t got;
        /* Read until the headers and the declared body are complete. */
        while (have < sizeof buf - 1 && (got = read(s, buf + have, sizeof buf - 1 - have)) > 0) {
            have += (size_t)got;
            buf[have] = '\0';
            char *end = strstr(buf, "\r\n\r\n");
            if (!end) continue;
            const char *cl = strcasestr_compat(buf);
            size_t want = cl ? (size_t)atol(cl) : 0;
            if (have >= (size_t)(end - buf) + 4 + want) break;
        }
        FILE *f = fopen(dump, "wb");
        fwrite(buf, 1, have, f);
        fclose(f);
        char resp[512];
        snprintf(resp, sizeof resp,
                 "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %zu\r\n"
                 "Connection: close\r\n\r\n%s", strlen(reply), reply);
        write(s, resp, strlen(resp));
        close(s);
        _exit(0);
    }
    close(ls);
    return pid;
}

static void test_commit_declares_content_length(void) {
    char dump[] = "/tmp/tentabus_c_req_XXXXXX";
    int fd = mkstemp(dump);
    close(fd);
    int port;
    pid_t pid = serve_once(&port, dump, "{\"committed\":[{\"partition\":0,\"offset\":2}]}");
    char base[64];
    snprintf(base, sizeof base, "http://127.0.0.1:%d", port);
    tb_client *c = tb_client_new(base, "key");
    tb_client_set_timeout(c, 10);
    tb_target t = {"acme", "tentabus-0a1b2c3d", "orders"};
    tb_offset off[1] = {{0, 2}};
    tb_commit_result res;
    tb_error err;
    CHECK(tb_commit(c, &t, "k:u", off, 1, &res, &err) == TB_OK);
    CHECK(res.count == 1 && res.offsets[0].offset == 2);
    tb_commit_result_clear(&res);
    tb_client_free(c);
    int status;
    waitpid(pid, &status, 0);
    char raw[8192] = {0};
    FILE *f = fopen(dump, "rb");
    size_t n = fread(raw, 1, sizeof raw - 1, f);
    fclose(f);
    remove(dump);
    (void)n;
    const char *body = "{\"offsets\":[{\"partition\":0,\"offset\":2}]}";
    char want[64];
    snprintf(want, sizeof want, "Content-Length: %zu\r\n", strlen(body));
    const char *line = "POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/commit?org_id=acme&group=k%3Au HTTP/1.1";
    CHECK(strncmp(raw, line, strlen(line)) == 0);
    CHECK(strstr(raw, want) != NULL);
    CHECK(strstr(raw, "Content-Type: application/json") != NULL);
    CHECK(strstr(raw, "Transfer-Encoding") == NULL);
    CHECK(strstr(raw, "Authorization: Bearer key") != NULL);
    CHECK(strstr(raw, "\r\n\r\n") && strcmp(strstr(raw, "\r\n\r\n") + 4, body) == 0);
}

/* Argument errors return before any request is built; err must still be a
 * defined, clearable struct although it held garbage before the call. */
static void test_argument_errors_leave_a_clean_err(void) {
    tb_client *c = tb_client_new("http://127.0.0.1:9", "k");
    CHECK(c != NULL);
    tb_target t = {"acme", "tentabus-0a1b2c3d", "orders"};
    tb_offset one = {0, 1};
    tb_commit_result res;
    tb_error err;

    memset(&err, 0xA5, sizeof err);
    CHECK(tb_commit(c, &t, "k:u", &one, 0, &res, &err) == TB_ERR_ARG);
    CHECK(err.http_status == 0 && err.type == NULL && err.code == NULL && err.message == NULL);
    CHECK(err.body == NULL && err.detail == NULL && err.retry_after_s == -1);
    tb_error_clear(&err);

    memset(&err, 0xA5, sizeof err);
    CHECK(tb_commit(c, &t, "", &one, 1, &res, &err) == TB_ERR_ARG);
    CHECK(err.body == NULL && err.detail == NULL && err.retry_after_s == -1);
    tb_error_clear(&err);

    memset(&err, 0xA5, sizeof err);
    tb_consume_result got;
    CHECK(tb_consume(c, &t, "", 0, -1, TB_COMMIT_MANUAL, &got, &err) == TB_ERR_ARG);
    CHECK(err.body == NULL && err.retry_after_s == -1);
    tb_error_clear(&err);

    memset(&err, 0xA5, sizeof err);
    tb_publish_result pub;
    CHECK(tb_publish(c, &t, NULL, 0, 0, NULL, &pub, &err) == TB_ERR_ARG);
    CHECK(err.body == NULL && err.retry_after_s == -1);
    tb_error_clear(&err);
    tb_client_free(c);
}

static void test_tls_options_are_stored_and_validated(void) {
    tb_client *c = tb_client_new("https://node:8443", "k");
    const char *ca = "unset";
    int insecure = -1;
    tb_client_tls_settings(c, &ca, &insecure);
    CHECK(ca == NULL && insecure == 0); /* verification on by default */
    CHECK(tb_client_set_ca_file(c, NULL) == TB_ERR_ARG);
    CHECK(tb_client_set_ca_file(c, "") == TB_ERR_ARG);
    CHECK(tb_client_set_ca_file(NULL, "/x.pem") == TB_ERR_ARG);
    CHECK(tb_client_set_insecure(NULL, 1) == TB_ERR_ARG);
    tb_client_tls_settings(c, &ca, &insecure);
    CHECK(ca == NULL && insecure == 0); /* refused calls changed nothing */
    CHECK(tb_client_set_ca_file(c, "/etc/tentabus/ca.pem") == TB_OK);
    CHECK(tb_client_set_ca_file(c, "/etc/tentabus/other.pem") == TB_OK); /* replaces */
    CHECK(tb_client_set_insecure(c, 7) == TB_OK);
    tb_client_tls_settings(c, &ca, &insecure);
    CHECK(ca && strcmp(ca, "/etc/tentabus/other.pem") == 0 && insecure == 1);
    CHECK(tb_client_set_insecure(c, 0) == TB_OK);
    tb_client_tls_settings(c, NULL, &insecure);
    CHECK(insecure == 0);
    tb_client_tls_settings(NULL, &ca, &insecure);
    CHECK(ca == NULL && insecure == 0);
    tb_client_free(c);
}

static void test_retry_delay(void) {
    /* 429 and 503 retry; Retry-After is honoured, 1 s when absent. */
    CHECK(tb_error_retry_delay_ms(429, "rate_limit_error", 3, 0, 0) == 3000);
    CHECK(tb_error_retry_delay_ms(503, "bus_not_leader", -1, 0, 0) == 1000);
    CHECK(tb_error_retry_delay_ms(503, NULL, 0, 2, 0) == 0);
    /* one wait is capped at 30 s */
    CHECK(tb_error_retry_delay_ms(429, NULL, 120, 0, 0) == 30000);
    CHECK(tb_error_retry_delay_ms(429, NULL, 9223372036854775L, 0, 0) == 30000);
    /* at most 5 retries */
    CHECK(tb_error_retry_delay_ms(503, NULL, 1, 4, 0) == 1000);
    CHECK(tb_error_retry_delay_ms(503, NULL, 1, 5, 0) == -1);
    CHECK(tb_error_retry_delay_ms(503, NULL, 1, -1, 0) == -1);
    /* 504 only for an idempotent request (a commit) */
    CHECK(tb_error_retry_delay_ms(504, NULL, -1, 0, 0) == -1);
    CHECK(tb_error_retry_delay_ms(504, NULL, -1, 0, 1) == 1000);
    /* never for the rest */
    long never[] = {0, 200, 400, 401, 403, 404, 409, 411, 413, 500, 502};
    for (size_t i = 0; i < sizeof never / sizeof never[0]; i++) {
        CHECK(tb_error_retry_delay_ms(never[i], NULL, 1, 0, 0) == -1);
        CHECK(tb_error_retry_delay_ms(never[i], NULL, 1, 0, 1) == -1);
    }
    /* A partly stored publish is never repeated whole, whatever status and
     * Retry-After it came with (also the 503 / 429 of an older node). */
    long any[] = {500, 503, 429, 504};
    for (size_t i = 0; i < sizeof any / sizeof any[0]; i++) {
        CHECK(tb_error_retry_delay_ms(any[i], "bus_partially_published", 1, 0, 0) == -1);
        CHECK(tb_error_retry_delay_ms(any[i], "bus_partially_published", 1, 0, 1) == -1);
    }
    /* The function of earlier releases keeps its signature and answer: it
     * goes by the status alone. */
    long (*old)(long, long, int, int) = tb_retry_delay_ms;
    CHECK(old(503, 1, 0, 0) == 1000);
    CHECK(old(429, 3, 0, 0) == 3000);
    CHECK(old(504, -1, 0, 0) == -1);
    CHECK(old(504, -1, 0, 1) == 1000);
    CHECK(old(500, 1, 0, 0) == -1);
    CHECK(old(503, 1, 5, 0) == -1);
}

#ifndef TB_ANSWERS_DIR
#define TB_ANSWERS_DIR "../test/answers/"
#endif

/* Body of a recorded server answer in `clients/bus/test/answers`. */
static char *read_answer(const char *name) {
    char path[512];
    snprintf(path, sizeof path, "%s%s", TB_ANSWERS_DIR, name);
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "cannot open %s\n", path);
        exit(2);
    }
    char *body = NULL;
    size_t len = 0, cap = 0;
    int ch;
    while ((ch = fgetc(f)) != EOF) {
        if (len + 2 > cap) {
            cap = cap ? cap * 2 : 1024;
            body = realloc(body, cap);
            assert(body);
        }
        body[len++] = (char)ch;
    }
    fclose(f);
    if (!body) body = calloc(1, 1);
    body[len] = '\0';
    return body;
}

/* The fate of each record of a partly stored publish, read from a recorded
 * server answer. */
static void check_answer(const char *name, size_t count, const tb_record_fate *want,
                         const char *cause, long cause_status) {
    tb_error err;
    tb_partial_publish p;
    char *body = read_answer(name);
    tb_parse_error(500, body, -1, &err);
    free(body);
    CHECK(err.code && strcmp(err.code, "bus_partially_published") == 0);
    /* never repeated whole */
    CHECK(tb_error_retry_delay_ms(err.http_status, err.code, err.retry_after_s, 0, 0) == -1);
    CHECK(tb_parse_partial_publish(&err, count, &p) == TB_OK);
    CHECK(p.count == count && p.cause_status == cause_status);
    CHECK(p.cause && strcmp(p.cause, cause) == 0);
    for (size_t i = 0; i < count && p.fates; i++) {
        if (p.fates[i] != want[i]) fprintf(stderr, "%s: record %zu\n", name, i);
        CHECK(p.fates[i] == want[i]);
    }
    tb_partial_publish_clear(&p);

    /* An answer that does not match the records sent: every record is in doubt. */
    CHECK(tb_parse_partial_publish(&err, count + 1, &p) == TB_OK);
    for (size_t i = 0; i < count + 1 && p.fates; i++) CHECK(p.fates[i] == TB_RECORD_UNCERTAIN);
    tb_partial_publish_clear(&p);
    tb_error_clear(&err);
}

static void test_partial_publish(void) {
    /* Partition 0 stored, partition 1 refused: the record of partition 1 may
     * go again, by the cause. */
    tb_record_fate split[] = {TB_RECORD_STORED, TB_RECORD_NOT_STORED, TB_RECORD_STORED};
    check_answer("split.json", 3, split, "bus_not_leader", 503);
    CHECK(tb_error_retry_delay_ms(503, "bus_not_leader", -1, 0, 0) == 1000);

    /* The replicas of partition 1 did not confirm in time: in doubt, and the
     * cause is never repeated either. */
    tb_record_fate uncertain[] = {TB_RECORD_STORED, TB_RECORD_UNCERTAIN, TB_RECORD_STORED};
    check_answer("uncertain.json", 3, uncertain, "bus_ack_timeout", 504);
    CHECK(tb_error_retry_delay_ms(504, "bus_ack_timeout", -1, 0, 0) == -1);

    /* The second record went to the dead-letter topic: neither stored in the
     * topic nor to be sent again. */
    tb_record_fate dlq[] = {TB_RECORD_STORED, TB_RECORD_DIVERTED, TB_RECORD_NOT_STORED};
    check_answer("dlq.json", 3, dlq, "bus_not_leader", 503);

    /* The second record carries the key of the first and was dropped as its
     * duplicate; the third was throttled: only the third may go again. */
    tb_record_fate dedup[] = {TB_RECORD_STORED, TB_RECORD_DUPLICATE, TB_RECORD_NOT_STORED};
    check_answer("dedup.json", 3, dedup, "rate_limit_error", 429);
    CHECK(tb_error_retry_delay_ms(429, "rate_limit_error", -1, 0, 0) == 1000);

    /* An answer without `record_states` (no server sends one now): nothing is
     * known of any record. */
    tb_error err;
    tb_partial_publish p;
    tb_parse_error(500,
                   "{\"error\":{\"code\":\"bus_partially_published\",\"cause\":\"internal_error\","
                   "\"cause_status\":500,\"acked\":[{\"partition\":1,\"base_offset\":0,\"accepted\":1}],"
                   "\"uncertain\":[],\"record_partitions\":[1,0]}}",
                   -1, &err);
    CHECK(tb_parse_partial_publish(&err, 2, &p) == TB_OK);
    CHECK(p.fates[0] == TB_RECORD_UNCERTAIN && p.fates[1] == TB_RECORD_UNCERTAIN);
    CHECK(tb_error_retry_delay_ms(p.cause_status, p.cause, -1, 0, 0) == -1);
    tb_partial_publish_clear(&p);
    tb_error_clear(&err);

    /* Any other error is no partial publish. */
    tb_parse_error(503, "{\"error\":{\"code\":\"bus_not_leader\"}}", 1, &err);
    CHECK(tb_parse_partial_publish(&err, 1, &p) == TB_ERR_ARG);
    CHECK(p.fates == NULL && p.cause == NULL);
    tb_error_clear(&err);
    tb_parse_error(500, "<html>", -1, &err);
    free(err.code);
    err.code = strdup("bus_partially_published");
    CHECK(tb_parse_partial_publish(&err, 1, &p) == TB_ERR_PARSE);
    tb_error_clear(&err);
    CHECK(tb_parse_partial_publish(NULL, 1, &p) == TB_ERR_ARG);
}

int main(void) {
    test_argument_errors_leave_a_clean_err();
    test_base64();
    test_publish_body();
    test_urls();
    test_register_body();
    test_parse_error();
    test_parse_publish();
    test_parse_consume();
    test_consume_query_and_commit_urls();
    test_commit_body_and_offsets();
    test_parse_commit_and_errors();
    test_commit_declares_content_length();
    test_tls_options_are_stored_and_validated();
    test_retry_delay();
    test_partial_publish();
    if (failures) {
        fprintf(stderr, "%d check(s) failed\n", failures);
        return 1;
    }
    puts("c client: all unit tests passed");
    return 0;
}
