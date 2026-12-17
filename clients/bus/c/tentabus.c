/* tentabus.c - implementation of the TentaBus C client (see tentabus.h). */
#include "tentabus.h"

#include <ctype.h>
#include <curl/curl.h>
#include <errno.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---- small utilities ------------------------------------------------------ */

static char *dup_str(const char *s) {
    if (!s) return NULL;
    size_t n = strlen(s);
    char *p = malloc(n + 1);
    if (p) memcpy(p, s, n + 1);
    return p;
}

/* Duplicates `src` into `*dst`; a NULL `src` stays NULL. Returns 0 only when
 * the allocation failed. */
static int dup_opt(const char *src, char **dst) {
    *dst = dup_str(src);
    return src == NULL || *dst != NULL;
}

/* Every public call starts by putting `err` into a defined state, so that a
 * caller may pass uninitialised memory and still tb_error_clear() it safely,
 * even after an argument error. */
static void err_reset(tb_error *err) {
    if (!err) return;
    memset(err, 0, sizeof *err);
    err->retry_after_s = -1;
}

static char *dup_n(const char *s, size_t n) {
    char *p = malloc(n + 1);
    if (p) {
        memcpy(p, s, n);
        p[n] = '\0';
    }
    return p;
}

typedef struct {
    char *p;
    size_t len, cap;
    int oom;
} sb;

static void sb_reserve(sb *b, size_t extra) {
    if (b->oom) return;
    if (b->len + extra + 1 <= b->cap) return;
    size_t cap = b->cap ? b->cap : 256;
    while (cap < b->len + extra + 1) cap *= 2;
    char *np = realloc(b->p, cap);
    if (!np) {
        b->oom = 1;
        return;
    }
    b->p = np;
    b->cap = cap;
}

static void sb_add(sb *b, const char *s, size_t n) {
    sb_reserve(b, n);
    if (b->oom) return;
    memcpy(b->p + b->len, s, n);
    b->len += n;
    b->p[b->len] = '\0';
}

static void sb_adds(sb *b, const char *s) { sb_add(b, s, strlen(s)); }

static void sb_addc(sb *b, char c) { sb_add(b, &c, 1); }

/* Returns the buffer (NUL-terminated, never NULL unless out of memory). */
static char *sb_take(sb *b) {
    if (b->oom) {
        free(b->p);
        return NULL;
    }
    if (!b->p) return dup_str("");
    return b->p;
}

static void sb_free(sb *b) {
    free(b->p);
    b->p = NULL;
    b->len = b->cap = 0;
}

/* ---- base64 --------------------------------------------------------------- */

static const char B64[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

char *tb_base64_encode(const void *data, size_t len) {
    const unsigned char *in = data;
    char *out = malloc(((len + 2) / 3) * 4 + 1);
    if (!out) return NULL;
    size_t o = 0;
    for (size_t i = 0; i < len; i += 3) {
        unsigned v = (unsigned)in[i] << 16;
        if (i + 1 < len) v |= (unsigned)in[i + 1] << 8;
        if (i + 2 < len) v |= in[i + 2];
        out[o++] = B64[(v >> 18) & 63];
        out[o++] = B64[(v >> 12) & 63];
        out[o++] = i + 1 < len ? B64[(v >> 6) & 63] : '=';
        out[o++] = i + 2 < len ? B64[v & 63] : '=';
    }
    out[o] = '\0';
    return out;
}

static int b64_val(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

tb_status tb_base64_decode(const char *text, unsigned char **out, size_t *out_len) {
    size_t n = strlen(text);
    if (n % 4 != 0) return TB_ERR_PARSE;
    unsigned char *buf = malloc(n / 4 * 3 + 1);
    if (!buf) return TB_ERR_MEMORY;
    size_t o = 0;
    for (size_t i = 0; i < n; i += 4) {
        int pad = 0;
        unsigned v = 0;
        for (int k = 0; k < 4; k++) {
            char ch = text[i + k];
            if (ch == '=') {
                /* padding only in the last two positions of the last quad */
                if (i + 4 != n || k < 2) goto bad;
                pad++;
                v <<= 6;
            } else {
                if (pad) goto bad;
                int d = b64_val(ch);
                if (d < 0) goto bad;
                v = (v << 6) | (unsigned)d;
            }
        }
        buf[o++] = (unsigned char)(v >> 16);
        if (pad < 2) buf[o++] = (unsigned char)(v >> 8);
        if (pad < 1) buf[o++] = (unsigned char)v;
    }
    buf[o] = '\0';
    *out = buf;
    *out_len = o;
    return TB_OK;
bad:
    free(buf);
    return TB_ERR_PARSE;
}

/* ---- url / json building -------------------------------------------------- */

char *tb_url_encode(const char *text) {
    sb b = {0};
    for (const unsigned char *p = (const unsigned char *)text; *p; p++) {
        if (isalnum(*p) || *p == '-' || *p == '.' || *p == '_' || *p == '~') {
            sb_addc(&b, (char)*p);
        } else {
            char t[4];
            snprintf(t, sizeof t, "%%%02X", *p);
            sb_adds(&b, t);
        }
    }
    return sb_take(&b);
}

static void json_escape_into(sb *b, const char *s) {
    sb_addc(b, '"');
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        switch (*p) {
        case '"': sb_adds(b, "\\\""); break;
        case '\\': sb_adds(b, "\\\\"); break;
        case '\n': sb_adds(b, "\\n"); break;
        case '\r': sb_adds(b, "\\r"); break;
        case '\t': sb_adds(b, "\\t"); break;
        default:
            if (*p < 0x20) {
                char t[8];
                snprintf(t, sizeof t, "\\u%04x", *p);
                sb_adds(b, t);
            } else {
                sb_addc(b, (char)*p);
            }
        }
    }
    sb_addc(b, '"');
}

static void add_b64_json(sb *b, const void *data, size_t len) {
    char *e = tb_base64_encode(data, len);
    if (!e) {
        b->oom = 1;
        return;
    }
    sb_addc(b, '"');
    sb_adds(b, e);
    sb_addc(b, '"');
    free(e);
}

tb_status tb_build_publish_body(const tb_record_in *records, size_t count, char **out) {
    if (!records || count == 0 || !out) return TB_ERR_ARG;
    sb b = {0};
    for (size_t i = 0; i < count; i++) {
        const tb_record_in *r = &records[i];
        sb_addc(&b, '{');
        if (r->key) {
            sb_adds(&b, "\"key\":");
            add_b64_json(&b, r->key, r->key_len);
            sb_addc(&b, ',');
        }
        if (r->header_count > 0) {
            sb_adds(&b, "\"headers\":{");
            for (size_t h = 0; h < r->header_count; h++) {
                if (h) sb_addc(&b, ',');
                json_escape_into(&b, r->headers[h].name);
                sb_addc(&b, ':');
                add_b64_json(&b, r->headers[h].value, r->headers[h].value_len);
            }
            sb_adds(&b, "},");
        }
        sb_adds(&b, "\"payload_b64\":");
        add_b64_json(&b, r->payload ? r->payload : "", r->payload ? r->payload_len : 0);
        sb_adds(&b, "}\n");
    }
    *out = sb_take(&b);
    return *out ? TB_OK : TB_ERR_MEMORY;
}

char *tb_build_register_body(const char *schema_type, const char *schema_text,
                             const char *compatibility) {
    sb b = {0};
    sb_adds(&b, "{\"schema_type\":");
    json_escape_into(&b, schema_type);
    sb_adds(&b, ",\"schema_text\":");
    json_escape_into(&b, schema_text);
    if (compatibility) {
        sb_adds(&b, ",\"compatibility\":");
        json_escape_into(&b, compatibility);
    }
    sb_addc(&b, '}');
    return sb_take(&b);
}

static char *segment(const char *s) { return tb_url_encode(s); }

static char *topic_url(const char *base_url, const tb_target *t, const char *leaf,
                       const char *query) {
    char *topic = segment(t->topic), *org = tb_url_encode(t->org_id);
    char *instance = (t->instance_id && *t->instance_id) ? segment(t->instance_id) : NULL;
    sb b = {0};
    sb_adds(&b, base_url);
    sb_adds(&b, "/v1/bus/");
    if (instance) {
        sb_adds(&b, "instances/");
        sb_adds(&b, instance);
        sb_addc(&b, '/');
    }
    if (topic && org) {
        sb_adds(&b, "topics/");
        sb_adds(&b, topic);
        sb_addc(&b, '/');
        sb_adds(&b, leaf);
        sb_adds(&b, "?org_id=");
        sb_adds(&b, org);
    } else {
        b.oom = 1;
    }
    if (query && *query) {
        sb_addc(&b, '&');
        sb_adds(&b, query);
    }
    free(topic);
    free(org);
    free(instance);
    return sb_take(&b);
}

char *tb_records_url(const char *base_url, const tb_target *t, const char *query) {
    return topic_url(base_url, t, "records", query);
}

char *tb_commit_url(const char *base_url, const tb_target *t, const char *group) {
    char *g = tb_url_encode(group);
    if (!g) return NULL;
    sb q = {0};
    sb_adds(&q, "group=");
    sb_adds(&q, g);
    free(g);
    char *query = sb_take(&q);
    if (!query) return NULL;
    char *url = topic_url(base_url, t, "commit", query);
    free(query);
    return url;
}

char *tb_consume_query(const char *group, int max_records, int wait_ms, tb_commit_mode mode) {
    char *g = tb_url_encode(group);
    if (!g) return NULL;
    sb q = {0};
    sb_adds(&q, "group=");
    sb_adds(&q, g);
    free(g);
    char num[32];
    if (max_records > 0) {
        snprintf(num, sizeof num, "&max_records=%d", max_records);
        sb_adds(&q, num);
    }
    if (wait_ms >= 0) {
        snprintf(num, sizeof num, "&wait_ms=%d", wait_ms);
        sb_adds(&q, num);
    }
    sb_adds(&q, mode == TB_COMMIT_AUTO ? "&commit=auto" : "&commit=manual");
    return sb_take(&q);
}

tb_status tb_build_commit_body(const tb_offset *offsets, size_t count, char **out) {
    if (!out) return TB_ERR_ARG;
    *out = NULL;
    if (!offsets || count == 0) return TB_ERR_ARG;
    sb b = {0};
    sb_adds(&b, "{\"offsets\":[");
    for (size_t i = 0; i < count; i++) {
        char item[96];
        snprintf(item, sizeof item, "%s{\"partition\":%u,\"offset\":%llu}", i ? "," : "",
                 (unsigned)offsets[i].partition, (unsigned long long)offsets[i].offset);
        sb_adds(&b, item);
    }
    sb_adds(&b, "]}");
    *out = sb_take(&b);
    return *out ? TB_OK : TB_ERR_MEMORY;
}

static int cmp_offset(const void *a, const void *b) {
    uint32_t x = ((const tb_offset *)a)->partition, y = ((const tb_offset *)b)->partition;
    return x < y ? -1 : x > y;
}

tb_status tb_offsets_from_records(const tb_record_out *records, size_t count, tb_offset **out,
                                  size_t *out_count) {
    *out = NULL;
    *out_count = 0;
    if (count == 0) return TB_OK;
    if (!records) return TB_ERR_ARG;
    tb_offset *acc = calloc(count, sizeof *acc);
    if (!acc) return TB_ERR_MEMORY;
    size_t n = 0;
    for (size_t i = 0; i < count; i++) {
        size_t j = 0;
        while (j < n && acc[j].partition != records[i].partition) j++;
        if (j == n) {
            acc[n].partition = records[i].partition;
            acc[n].offset = records[i].offset + 1;
            n++;
        } else if (records[i].offset + 1 > acc[j].offset) {
            acc[j].offset = records[i].offset + 1;
        }
    }
    qsort(acc, n, sizeof *acc, cmp_offset);
    *out = acc;
    *out_count = n;
    return TB_OK;
}

/* ---- JSON parser ---------------------------------------------------------- */

typedef enum { J_NULL, J_BOOL, J_NUM, J_STR, J_ARR, J_OBJ } jtype;

typedef struct jnode {
    jtype t;
    int b;
    double d;
    long long i;
    int is_int;
    char *s;
    size_t n;
    struct jnode **items;
    char **keys;
} jnode;

static void jfree(jnode *j) {
    if (!j) return;
    free(j->s);
    for (size_t k = 0; k < j->n; k++) {
        jfree(j->items ? j->items[k] : NULL);
        if (j->keys) free(j->keys[k]);
    }
    free(j->items);
    free(j->keys);
    free(j);
}

typedef struct {
    const char *p;
    const char *end;
    int depth;
} jparser;

static jnode *jparse_value(jparser *ps);

static void jskip(jparser *ps) {
    while (ps->p < ps->end && (*ps->p == ' ' || *ps->p == '\t' || *ps->p == '\n' || *ps->p == '\r'))
        ps->p++;
}

static void utf8_put(sb *b, unsigned long cp) {
    if (cp < 0x80) {
        sb_addc(b, (char)cp);
    } else if (cp < 0x800) {
        sb_addc(b, (char)(0xC0 | (cp >> 6)));
        sb_addc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        sb_addc(b, (char)(0xE0 | (cp >> 12)));
        sb_addc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        sb_addc(b, (char)(0x80 | (cp & 0x3F)));
    } else {
        sb_addc(b, (char)(0xF0 | (cp >> 18)));
        sb_addc(b, (char)(0x80 | ((cp >> 12) & 0x3F)));
        sb_addc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        sb_addc(b, (char)(0x80 | (cp & 0x3F)));
    }
}

static int hex4(const char *p, unsigned long *out) {
    unsigned long v = 0;
    for (int i = 0; i < 4; i++) {
        char c = p[i];
        v <<= 4;
        if (c >= '0' && c <= '9') v |= (unsigned long)(c - '0');
        else if (c >= 'a' && c <= 'f') v |= (unsigned long)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') v |= (unsigned long)(c - 'A' + 10);
        else return 0;
    }
    *out = v;
    return 1;
}

/* Parses a JSON string at *ps (positioned on the opening quote). */
static char *jparse_string(jparser *ps) {
    if (ps->p >= ps->end || *ps->p != '"') return NULL;
    ps->p++;
    sb b = {0};
    while (ps->p < ps->end && *ps->p != '"') {
        unsigned char c = (unsigned char)*ps->p++;
        if (c != '\\') {
            sb_addc(&b, (char)c);
            continue;
        }
        if (ps->p >= ps->end) goto fail;
        char e = *ps->p++;
        switch (e) {
        case '"': sb_addc(&b, '"'); break;
        case '\\': sb_addc(&b, '\\'); break;
        case '/': sb_addc(&b, '/'); break;
        case 'b': sb_addc(&b, '\b'); break;
        case 'f': sb_addc(&b, '\f'); break;
        case 'n': sb_addc(&b, '\n'); break;
        case 'r': sb_addc(&b, '\r'); break;
        case 't': sb_addc(&b, '\t'); break;
        case 'u': {
            unsigned long cp, lo;
            if (ps->end - ps->p < 4 || !hex4(ps->p, &cp)) goto fail;
            ps->p += 4;
            if (cp >= 0xD800 && cp <= 0xDBFF) {
                if (ps->end - ps->p < 6 || ps->p[0] != '\\' || ps->p[1] != 'u' ||
                    !hex4(ps->p + 2, &lo) || lo < 0xDC00 || lo > 0xDFFF)
                    goto fail;
                ps->p += 6;
                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
            } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                goto fail;
            }
            utf8_put(&b, cp);
            break;
        }
        default: goto fail;
        }
    }
    if (ps->p >= ps->end) goto fail;
    ps->p++; /* closing quote */
    return sb_take(&b);
fail:
    sb_free(&b);
    return NULL;
}

static jnode *jnew(jtype t) {
    jnode *j = calloc(1, sizeof *j);
    if (j) j->t = t;
    return j;
}

static int jpush(jnode *j, char *key, jnode *val) {
    jnode **ni = realloc(j->items, (j->n + 1) * sizeof *ni);
    if (!ni) return 0;
    j->items = ni;
    if (j->t == J_OBJ) {
        char **nk = realloc(j->keys, (j->n + 1) * sizeof *nk);
        if (!nk) return 0;
        j->keys = nk;
        j->keys[j->n] = key;
    }
    j->items[j->n] = val;
    j->n++;
    return 1;
}

static int jlit(jparser *ps, const char *lit) {
    size_t n = strlen(lit);
    if ((size_t)(ps->end - ps->p) >= n && memcmp(ps->p, lit, n) == 0) {
        ps->p += n;
        return 1;
    }
    return 0;
}

static jnode *jparse_value(jparser *ps) {
    jskip(ps);
    if (ps->p >= ps->end || ps->depth > 64) return NULL;
    char c = *ps->p;
    jnode *j = NULL;
    if (c == '{' || c == '[') {
        int obj = c == '{';
        char close = obj ? '}' : ']';
        ps->p++;
        ps->depth++;
        j = jnew(obj ? J_OBJ : J_ARR);
        if (!j) return NULL;
        jskip(ps);
        if (ps->p < ps->end && *ps->p == close) {
            ps->p++;
            ps->depth--;
            return j;
        }
        for (;;) {
            char *key = NULL;
            jskip(ps);
            if (obj) {
                key = jparse_string(ps);
                if (!key) goto fail;
                jskip(ps);
                if (ps->p >= ps->end || *ps->p != ':') {
                    free(key);
                    goto fail;
                }
                ps->p++;
            }
            jnode *v = jparse_value(ps);
            if (!v) {
                free(key);
                goto fail;
            }
            if (!jpush(j, key, v)) {
                free(key);
                jfree(v);
                goto fail;
            }
            jskip(ps);
            if (ps->p < ps->end && *ps->p == ',') {
                ps->p++;
                continue;
            }
            if (ps->p < ps->end && *ps->p == close) {
                ps->p++;
                break;
            }
            goto fail;
        }
        ps->depth--;
        return j;
    }
    if (c == '"') {
        j = jnew(J_STR);
        if (!j) return NULL;
        j->s = jparse_string(ps);
        if (!j->s) goto fail;
        return j;
    }
    if (jlit(ps, "true") || jlit(ps, "false")) {
        j = jnew(J_BOOL);
        if (!j) return NULL;
        j->b = ps->p[-1] == 'e' && ps->p[-4] == 't';
        return j;
    }
    if (jlit(ps, "null")) return jnew(J_NULL);
    if (c == '-' || (c >= '0' && c <= '9')) {
        const char *start = ps->p;
        int is_int = 1;
        while (ps->p < ps->end && (isdigit((unsigned char)*ps->p) || *ps->p == '-' ||
                                   *ps->p == '+' || *ps->p == '.' || *ps->p == 'e' || *ps->p == 'E')) {
            if (*ps->p == '.' || *ps->p == 'e' || *ps->p == 'E') is_int = 0;
            ps->p++;
        }
        char *tok = dup_n(start, (size_t)(ps->p - start));
        if (!tok) return NULL;
        j = jnew(J_NUM);
        if (!j) {
            free(tok);
            return NULL;
        }
        char *endp = NULL;
        errno = 0;
        j->d = strtod(tok, &endp);
        int ok = endp && *endp == '\0';
        if (ok && is_int) {
            j->i = strtoll(tok, NULL, 10);
            j->is_int = errno == 0;
        }
        free(tok);
        if (!ok) goto fail;
        return j;
    }
    return NULL;
fail:
    jfree(j);
    return NULL;
}

static jnode *jparse(const char *text) {
    jparser ps = {text, text + strlen(text), 0};
    jnode *j = jparse_value(&ps);
    if (!j) return NULL;
    jskip(&ps);
    if (ps.p != ps.end) {
        jfree(j);
        return NULL;
    }
    return j;
}

static jnode *jget(const jnode *o, const char *key) {
    if (!o || o->t != J_OBJ) return NULL;
    for (size_t k = 0; k < o->n; k++)
        if (strcmp(o->keys[k], key) == 0) return o->items[k];
    return NULL;
}

static const char *jstr(const jnode *j) { return j && j->t == J_STR ? j->s : NULL; }

/* Required integer in [0, max]; returns 0 on a missing / wrong field. */
static int jint(const jnode *j, long long max, long long *out) {
    if (!j || j->t != J_NUM || !j->is_int || j->i < 0 || j->i > max) return 0;
    *out = j->i;
    return 1;
}

/* ---- error parsing -------------------------------------------------------- */

void tb_error_clear(tb_error *err) {
    if (!err) return;
    free(err->type);
    free(err->code);
    free(err->message);
    free(err->body);
    free(err->detail);
    memset(err, 0, sizeof *err);
    err->retry_after_s = -1;
}

tb_status tb_parse_error(long http_status, const char *body, long retry_after_s,
                         tb_error *err) {
    if (!err) return TB_ERR_HTTP;
    memset(err, 0, sizeof *err);
    err->http_status = http_status;
    err->retry_after_s = retry_after_s;
    err->body = dup_str(body ? body : "");
    jnode *root = body ? jparse(body) : NULL;
    jnode *e = jget(root, "error");
    if (e && e->t == J_OBJ) { /* nested */
        err->type = dup_str(jstr(jget(e, "type")));
        err->code = dup_str(jstr(jget(e, "code")));
        err->message = dup_str(jstr(jget(e, "message")));
    } else if (e && e->t == J_STR) { /* flat */
        err->code = dup_str(e->s);
        err->message = dup_str(jstr(jget(root, "message")));
    }
    jfree(root);
    return TB_ERR_HTTP;
}

void tb_partial_publish_clear(tb_partial_publish *p) {
    if (!p) return;
    free(p->cause);
    free(p->fates);
    memset(p, 0, sizeof *p);
}

/* Whether `list` (a JSON array) names `partition`, as its items or as the
 * `field` of its objects when `field` is not NULL. */
static int partition_listed(const jnode *list, long long partition, const char *field) {
    if (!list || list->t != J_ARR) return 0;
    for (size_t k = 0; k < list->n; k++) {
        long long v;
        const jnode *item = field ? jget(list->items[k], field) : list->items[k];
        if (jint(item, 0xFFFFFFFFLL, &v) && v == partition) return 1;
    }
    return 0;
}

tb_status tb_parse_partial_publish(const tb_error *err, size_t count, tb_partial_publish *out) {
    if (!out) return TB_ERR_ARG;
    memset(out, 0, sizeof *out);
    if (!err || !err->code || strcmp(err->code, "bus_partially_published") != 0) return TB_ERR_ARG;
    jnode *root = err->body ? jparse(err->body) : NULL;
    const jnode *e = jget(root, "error");
    tb_status st = TB_ERR_PARSE;
    long long v;
    if (!e || e->t != J_OBJ) goto done;
    if (jint(jget(e, "cause_status"), 999, &v)) out->cause_status = (long)v;
    if (!dup_opt(jstr(jget(e, "cause")), &out->cause)) {
        st = TB_ERR_MEMORY;
        goto done;
    }
    if (count > 0 && !(out->fates = malloc(count * sizeof *out->fates))) {
        st = TB_ERR_MEMORY;
        goto done;
    }
    out->count = count;
    const jnode *placed = jget(e, "record_partitions");
    int known = placed && placed->t == J_ARR && placed->n == count;
    for (size_t i = 0; i < count; i++) {
        const jnode *p = known ? placed->items[i] : NULL;
        if (!p || (p->t != J_NULL && !jint(p, 0xFFFFFFFFLL, &v)))
            out->fates[i] = TB_RECORD_UNCERTAIN;
        else if (p->t == J_NULL)
            out->fates[i] = TB_RECORD_DIVERTED;
        else if (partition_listed(jget(e, "acked"), v, "partition"))
            out->fates[i] = TB_RECORD_STORED;
        else if (partition_listed(jget(e, "uncertain"), v, NULL))
            out->fates[i] = TB_RECORD_UNCERTAIN;
        else
            out->fates[i] = TB_RECORD_NOT_STORED;
    }
    st = TB_OK;
done:
    if (st != TB_OK) tb_partial_publish_clear(out);
    jfree(root);
    return st;
}

/* ---- result parsing ------------------------------------------------------- */

void tb_publish_result_clear(tb_publish_result *r) {
    if (!r) return;
    free(r->correlation_id);
    memset(r, 0, sizeof *r);
}

tb_status tb_parse_publish_result(const char *body, tb_publish_result *out) {
    memset(out, 0, sizeof *out);
    jnode *root = jparse(body);
    long long v;
    tb_status st = TB_ERR_PARSE;
    if (!root || root->t != J_OBJ) goto done;
    if (!jint(jget(root, "published"), 0xFFFFFFFFLL, &v)) goto done;
    out->published = (uint32_t)v;
    if (jint(jget(root, "schema_rejected"), 0xFFFFFFFFLL, &v)) out->schema_rejected = (uint32_t)v;
    if (jint(jget(root, "schema_dropped"), 0xFFFFFFFFLL, &v)) out->schema_dropped = (uint32_t)v;
    if (!dup_opt(jstr(jget(root, "correlation_id")), &out->correlation_id)) {
        st = TB_ERR_MEMORY;
        goto done;
    }
    st = TB_OK;
done:
    jfree(root);
    return st;
}

void tb_consume_result_clear(tb_consume_result *r) {
    if (!r) return;
    for (size_t i = 0; i < r->count; i++) {
        tb_record_out *x = &r->records[i];
        free(x->topic);
        free(x->key);
        free(x->payload);
        for (size_t h = 0; h < x->header_count; h++) {
            free(x->headers[h].name);
            free(x->headers[h].value);
        }
        free(x->headers);
    }
    free(r->records);
    memset(r, 0, sizeof *r);
}

static tb_status decode_b64_node(const jnode *j, unsigned char **out, size_t *len) {
    const char *s = jstr(j);
    if (!s) return TB_ERR_PARSE;
    return tb_base64_decode(s, out, len);
}

tb_status tb_parse_consume_result(const char *body, tb_consume_result *out) {
    memset(out, 0, sizeof *out);
    jnode *root = jparse(body);
    tb_status st = TB_ERR_PARSE;
    jnode *arr = jget(root, "records");
    if (!arr || arr->t != J_ARR) goto done;
    if (arr->n > 0) {
        out->records = calloc(arr->n, sizeof *out->records);
        if (!out->records) {
            st = TB_ERR_MEMORY;
            goto done;
        }
    }
    for (size_t i = 0; i < arr->n; i++) {
        const jnode *r = arr->items[i];
        tb_record_out *x = &out->records[i];
        out->count = i + 1; /* so a failure below frees what was filled */
        long long v;
        if (!r || r->t != J_OBJ) goto fail;
        const char *topic = jstr(jget(r, "topic"));
        if (!topic) goto fail;
        if (!dup_opt(topic, &x->topic)) {
            st = TB_ERR_MEMORY;
            goto done_fail;
        }
        if (!jint(jget(r, "partition"), 0xFFFFFFFFLL, &v)) goto fail;
        x->partition = (uint32_t)v;
        const jnode *off = jget(r, "offset");
        if (!off || off->t != J_NUM || !off->is_int || off->i < 0) goto fail;
        x->offset = (uint64_t)off->i;
        const jnode *ts = jget(r, "timestamp_ms");
        if (!ts || ts->t != J_NUM || !ts->is_int) goto fail;
        x->timestamp_ms = (int64_t)ts->i;
        if (jint(jget(r, "schema_id"), 0xFFFFFFFFLL, &v)) x->schema_id = (uint32_t)v;
        const jnode *key = jget(r, "key");
        if (key && key->t == J_STR) {
            if (decode_b64_node(key, &x->key, &x->key_len) != TB_OK) goto fail;
        }
        if (decode_b64_node(jget(r, "payload"), &x->payload, &x->payload_len) != TB_OK) goto fail;
        const jnode *hs = jget(r, "headers");
        if (hs && hs->t == J_OBJ && hs->n > 0) {
            x->headers = calloc(hs->n, sizeof *x->headers);
            if (!x->headers) {
                st = TB_ERR_MEMORY;
                goto done_fail;
            }
            for (size_t h = 0; h < hs->n; h++) {
                x->header_count = h + 1;
                if (!dup_opt(hs->keys[h], &x->headers[h].name)) {
                    st = TB_ERR_MEMORY;
                    goto done_fail;
                }
                if (decode_b64_node(hs->items[h], &x->headers[h].value, &x->headers[h].value_len) != TB_OK)
                    goto fail;
            }
        }
    }
    st = TB_OK;
    goto done;
fail:
    st = TB_ERR_PARSE;
done_fail:
    tb_consume_result_clear(out);
done:
    jfree(root);
    return st;
}

void tb_commit_result_clear(tb_commit_result *r) {
    if (!r) return;
    free(r->offsets);
    memset(r, 0, sizeof *r);
}

tb_status tb_parse_commit_result(const char *body, tb_commit_result *out) {
    memset(out, 0, sizeof *out);
    jnode *root = jparse(body);
    tb_status st = TB_ERR_PARSE;
    jnode *arr = jget(root, "committed");
    if (!arr || arr->t != J_ARR) goto done;
    if (arr->n > 0) {
        out->offsets = calloc(arr->n, sizeof *out->offsets);
        if (!out->offsets) {
            st = TB_ERR_MEMORY;
            goto done;
        }
    }
    for (size_t i = 0; i < arr->n; i++) {
        const jnode *o = arr->items[i];
        long long v;
        if (!o || o->t != J_OBJ || !jint(jget(o, "partition"), 0xFFFFFFFFLL, &v)) goto fail;
        out->offsets[i].partition = (uint32_t)v;
        const jnode *off = jget(o, "offset");
        if (!off || off->t != J_NUM || !off->is_int || off->i < 0) goto fail;
        out->offsets[i].offset = (uint64_t)off->i;
        out->count = i + 1;
    }
    st = TB_OK;
    goto done;
fail:
    tb_commit_result_clear(out);
done:
    jfree(root);
    return st;
}

void tb_record_schema_clear(tb_record_schema *r) {
    if (!r) return;
    free(r->subject);
    free(r->schema_type);
    free(r->schema);
    memset(r, 0, sizeof *r);
}

static tb_status parse_record_schema(const char *body, tb_record_schema *out) {
    memset(out, 0, sizeof *out);
    jnode *root = jparse(body);
    tb_status st = TB_ERR_PARSE;
    long long v;
    if (!root || !jstr(jget(root, "subject")) || !jstr(jget(root, "schema"))) goto done;
    if (!jint(jget(root, "version"), 0xFFFFFFFFLL, &v)) goto done;
    out->version = (uint32_t)v;
    if (!jint(jget(root, "schema_id"), 0xFFFFFFFFLL, &v)) goto done;
    out->schema_id = (uint32_t)v;
    const jnode *d = jget(root, "derived");
    out->derived = d && d->t == J_BOOL && d->b;
    if (!dup_opt(jstr(jget(root, "subject")), &out->subject) ||
        !dup_opt(jstr(jget(root, "schema_type")), &out->schema_type) ||
        !dup_opt(jstr(jget(root, "schema")), &out->schema)) {
        tb_record_schema_clear(out);
        st = TB_ERR_MEMORY;
        goto done;
    }
    st = TB_OK;
done:
    jfree(root);
    return st;
}

void tb_schema_register_result_clear(tb_schema_register_result *r) {
    if (!r) return;
    free(r->subject);
    memset(r, 0, sizeof *r);
}

void tb_schema_version_clear(tb_schema_version *r) {
    if (!r) return;
    free(r->subject);
    free(r->content_hash);
    free(r->schema_text);
    memset(r, 0, sizeof *r);
}

/* ---- HTTP ----------------------------------------------------------------- */

struct tb_client {
    char *base;
    char *key;
    long timeout;
    char *ca_file;
    int insecure;
};

/* curl_global_init is not thread-safe and must run once per process. On POSIX
 * pthread_once guarantees that even when several threads create clients at the
 * same time. On other platforms (Windows) there is no portable once-primitive
 * in plain C11 here: call curl_global_init() yourself before the first
 * tb_client_new() from a single thread. */
#if defined(__unix__) || defined(__APPLE__)
#include <pthread.h>
static pthread_once_t curl_once = PTHREAD_ONCE_INIT;
static void curl_init_body(void) { curl_global_init(CURL_GLOBAL_DEFAULT); }
static void curl_init_once(void) { pthread_once(&curl_once, curl_init_body); }
#else
static void curl_init_once(void) {}
#endif

tb_client *tb_client_new(const char *base_url, const char *api_key) {
    if (!base_url || !api_key) return NULL;
    curl_init_once();
    tb_client *c = calloc(1, sizeof *c);
    if (!c) return NULL;
    size_t n = strlen(base_url);
    while (n > 0 && base_url[n - 1] == '/') n--;
    c->base = dup_n(base_url, n);
    c->key = dup_str(api_key);
    c->timeout = 30;
    if (!c->base || !c->key) {
        tb_client_free(c);
        return NULL;
    }
    return c;
}

void tb_client_set_timeout(tb_client *c, long seconds) {
    if (c && seconds > 0) c->timeout = seconds;
}

tb_status tb_client_set_ca_file(tb_client *c, const char *path) {
    if (!c || !path || !*path) return TB_ERR_ARG;
    char *copy = dup_str(path);
    if (!copy) return TB_ERR_MEMORY;
    free(c->ca_file);
    c->ca_file = copy;
    return TB_OK;
}

tb_status tb_client_set_insecure(tb_client *c, int on) {
    if (!c) return TB_ERR_ARG;
    c->insecure = on ? 1 : 0;
    return TB_OK;
}

void tb_client_tls_settings(const tb_client *c, const char **ca_file, int *insecure) {
    if (ca_file) *ca_file = c ? c->ca_file : NULL;
    if (insecure) *insecure = c ? c->insecure : 0;
}

long tb_retry_delay_ms(long status, const char *code, long retry_after_s, int attempt,
                       int idempotent) {
    if (attempt < 0 || attempt >= 5) return -1;
    /* Part of the publish is stored: repeating all of it would store that twice. */
    if (code && strcmp(code, "bus_partially_published") == 0) return -1;
    if (status != 429 && status != 503 && !(status == 504 && idempotent)) return -1;
    long ms = retry_after_s >= 0 ? retry_after_s * 1000 : 1000;
    return ms > 30000 ? 30000 : ms;
}

/* Applies the client's TLS settings to one request handle. */
static void apply_tls(CURL *h, const tb_client *c) {
    if (c->ca_file) curl_easy_setopt(h, CURLOPT_CAINFO, c->ca_file);
    if (c->insecure) {
        curl_easy_setopt(h, CURLOPT_SSL_VERIFYPEER, 0L);
        curl_easy_setopt(h, CURLOPT_SSL_VERIFYHOST, 0L);
    }
}

void tb_client_free(tb_client *c) {
    if (!c) return;
    free(c->ca_file);
    free(c->base);
    free(c->key);
    free(c);
}

typedef struct {
    sb body;
    long retry_after;
} http_ctx;

static size_t on_body(char *p, size_t size, size_t nmemb, void *user) {
    http_ctx *ctx = user;
    sb_add(&ctx->body, p, size * nmemb);
    return ctx->body.oom ? 0 : size * nmemb;
}

static size_t on_header(char *p, size_t size, size_t nmemb, void *user) {
    http_ctx *ctx = user;
    size_t n = size * nmemb;
    static const char name[] = "retry-after:";
    if (n > sizeof name - 1) {
        size_t i;
        for (i = 0; i < sizeof name - 1; i++)
            if (tolower((unsigned char)p[i]) != name[i]) break;
        if (i == sizeof name - 1) {
            char *tmp = dup_n(p + i, n - i);
            if (tmp) {
                char *endp;
                long v = strtol(tmp, &endp, 10);
                if (endp != tmp && v >= 0) ctx->retry_after = v;
                free(tmp);
            }
        }
    }
    return n;
}

static void set_detail(tb_error *err, const char *fmt, ...) {
    if (!err) return;
    char buf[512];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    free(err->detail);
    err->detail = dup_str(buf);
}

/* Performs one request. On TB_OK `*resp` holds the 2xx body (caller frees). */
static tb_status http_request(tb_client *c, const char *method, const char *url,
                              const char *content_type, const char *body, long *status_out,
                              char **resp, const char *correlation_id, tb_error *err) {
    if (err) {
        memset(err, 0, sizeof *err);
        err->retry_after_s = -1;
    }
    CURL *h = curl_easy_init();
    if (!h) return TB_ERR_MEMORY;
    http_ctx ctx = {{0}, -1};
    struct curl_slist *headers = NULL;
    char auth[1024];
    snprintf(auth, sizeof auth, "Authorization: Bearer %s", c->key);
    headers = curl_slist_append(headers, auth);
    headers = curl_slist_append(headers, "Accept: application/json");
    if (content_type) {
        char ct[128];
        snprintf(ct, sizeof ct, "Content-Type: %s", content_type);
        headers = curl_slist_append(headers, ct);
    }
    if (correlation_id) {
        char cid[256];
        snprintf(cid, sizeof cid, "X-Correlation-Id: %s", correlation_id);
        headers = curl_slist_append(headers, cid);
    }
    curl_easy_setopt(h, CURLOPT_URL, url);
    curl_easy_setopt(h, CURLOPT_CUSTOMREQUEST, method);
    curl_easy_setopt(h, CURLOPT_HTTPHEADER, headers);
    curl_easy_setopt(h, CURLOPT_TIMEOUT, c->timeout);
    curl_easy_setopt(h, CURLOPT_NOSIGNAL, 1L);
    apply_tls(h, c);
    curl_easy_setopt(h, CURLOPT_WRITEFUNCTION, on_body);
    curl_easy_setopt(h, CURLOPT_WRITEDATA, &ctx);
    curl_easy_setopt(h, CURLOPT_HEADERFUNCTION, on_header);
    curl_easy_setopt(h, CURLOPT_HEADERDATA, &ctx);
    if (body) {
        curl_easy_setopt(h, CURLOPT_POSTFIELDS, body);
        curl_easy_setopt(h, CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)strlen(body));
    }
    CURLcode rc = curl_easy_perform(h);
    long status = 0;
    curl_easy_getinfo(h, CURLINFO_RESPONSE_CODE, &status);
    curl_slist_free_all(headers);
    curl_easy_cleanup(h);
    if (rc != CURLE_OK) {
        if (err) {
            err->retry_after_s = -1;
            set_detail(err, "%s", curl_easy_strerror(rc));
        }
        sb_free(&ctx.body);
        return TB_ERR_TRANSPORT;
    }
    *status_out = status;
    char *text = sb_take(&ctx.body);
    if (!text) return TB_ERR_MEMORY;
    if (status < 200 || status > 299) {
        tb_status st = tb_parse_error(status, text, ctx.retry_after, err);
        free(text);
        return st;
    }
    *resp = text;
    return TB_OK;
}

/* ---- operations ----------------------------------------------------------- */

static int target_ok(const tb_target *t) {
    return t && t->org_id && *t->org_id && t->topic && *t->topic;
}

tb_status tb_publish(tb_client *c, const tb_target *t, const tb_record_in *records,
                     size_t count, int create_if_missing, const char *correlation_id,
                     tb_publish_result *out, tb_error *err) {
    err_reset(err);
    if (!c || !target_ok(t) || !out) return TB_ERR_ARG;
    char *body = NULL;
    tb_status st = tb_build_publish_body(records, count, &body);
    if (st != TB_OK) return st;
    char *url = tb_records_url(c->base, t, create_if_missing ? "create_if_missing=true" : NULL);
    if (!url) {
        free(body);
        return TB_ERR_MEMORY;
    }
    long status;
    char *resp = NULL;
    st = http_request(c, "POST", url, "application/x-ndjson", body, &status, &resp,
                      correlation_id, err);
    free(url);
    free(body);
    if (st != TB_OK) return st;
    st = tb_parse_publish_result(resp, out);
    if (st == TB_ERR_PARSE && err) set_detail(err, "publish answer is not the documented JSON");
    free(resp);
    return st;
}

tb_status tb_consume(tb_client *c, const tb_target *t, const char *group, int max_records,
                     int wait_ms, tb_commit_mode mode, tb_consume_result *out, tb_error *err) {
    err_reset(err);
    if (!c || !target_ok(t) || !group || !*group || !out) return TB_ERR_ARG;
    char *query = tb_consume_query(group, max_records, wait_ms, mode);
    char *url = query ? tb_records_url(c->base, t, query) : NULL;
    free(query);
    if (!url) return TB_ERR_MEMORY;
    long status;
    char *resp = NULL;
    tb_status st = http_request(c, "GET", url, NULL, NULL, &status, &resp, NULL, err);
    free(url);
    if (st != TB_OK) return st;
    st = tb_parse_consume_result(resp, out);
    if (st == TB_ERR_PARSE && err) set_detail(err, "consume answer is not the documented JSON");
    free(resp);
    return st;
}

static char *registry_url(const tb_client *c, const char *instance_id, const char *org_id,
                          const char *path_tail) {
    char *inst = tb_url_encode(instance_id), *org = tb_url_encode(org_id);
    sb b = {0};
    if (inst && org) {
        sb_adds(&b, c->base);
        sb_adds(&b, "/v1/bus/instances/");
        sb_adds(&b, inst);
        sb_adds(&b, path_tail);
        sb_adds(&b, "?org_id=");
        sb_adds(&b, org);
    } else {
        b.oom = 1;
    }
    free(inst);
    free(org);
    return sb_take(&b);
}

tb_status tb_commit(tb_client *c, const tb_target *t, const char *group,
                    const tb_offset *offsets, size_t count, tb_commit_result *out, tb_error *err) {
    err_reset(err);
    if (!c || !target_ok(t) || !group || !*group || !out) return TB_ERR_ARG;
    char *body = NULL;
    tb_status st = tb_build_commit_body(offsets, count, &body);
    if (st != TB_OK) return st;
    char *url = tb_commit_url(c->base, t, group);
    if (!url) {
        free(body);
        return TB_ERR_MEMORY;
    }
    long status;
    char *resp = NULL;
    st = http_request(c, "POST", url, "application/json", body, &status, &resp, NULL, err);
    free(url);
    free(body);
    if (st != TB_OK) return st;
    st = tb_parse_commit_result(resp, out);
    if (st == TB_ERR_PARSE && err) set_detail(err, "commit answer is not the documented JSON");
    free(resp);
    return st;
}

tb_status tb_commit_records(tb_client *c, const tb_target *t, const char *group,
                            const tb_consume_result *batch, tb_commit_result *out, tb_error *err) {
    err_reset(err);
    if (!out) return TB_ERR_ARG;
    memset(out, 0, sizeof *out);
    if (!batch || batch->count == 0) return TB_OK; /* nothing was read, nothing to commit */
    tb_offset *offsets;
    size_t n;
    tb_status st = tb_offsets_from_records(batch->records, batch->count, &offsets, &n);
    if (st != TB_OK) return st;
    st = tb_commit(c, t, group, offsets, n, out, err);
    free(offsets);
    return st;
}

tb_status tb_get_record_schema(tb_client *c, const tb_target *t, uint32_t schema_id,
                               tb_record_schema *out, tb_error *err) {
    err_reset(err);
    if (!c || !target_ok(t) || !t->instance_id || !*t->instance_id || !out) return TB_ERR_ARG;
    char *topic = tb_url_encode(t->topic);
    if (!topic) return TB_ERR_MEMORY;
    char tail[512];
    snprintf(tail, sizeof tail, "/topics/%s/schemas/%u", topic, (unsigned)schema_id);
    free(topic);
    char *url = registry_url(c, t->instance_id, t->org_id, tail);
    if (!url) return TB_ERR_MEMORY;
    long status;
    char *resp = NULL;
    tb_status st = http_request(c, "GET", url, NULL, NULL, &status, &resp, NULL, err);
    free(url);
    if (st != TB_OK) return st;
    st = parse_record_schema(resp, out);
    if (st == TB_ERR_PARSE && err) set_detail(err, "record schema answer is not the documented JSON");
    free(resp);
    return st;
}

tb_status tb_schema_register(tb_client *c, const char *org_id, const char *instance_id,
                             const char *subject, const char *schema_type,
                             const char *schema_text, const char *compatibility,
                             tb_schema_register_result *out, tb_error *err) {
    err_reset(err);
    if (!c || !org_id || !instance_id || !subject || !schema_type || !schema_text || !out)
        return TB_ERR_ARG;
    char *subj = tb_url_encode(subject);
    char *body = tb_build_register_body(schema_type, schema_text, compatibility);
    char *tail = NULL;
    if (subj) {
        size_t n = strlen(subj) + 64;
        tail = malloc(n);
        if (tail) snprintf(tail, n, "/schemas/subjects/%s/versions", subj);
    }
    char *url = tail ? registry_url(c, instance_id, org_id, tail) : NULL;
    free(subj);
    free(tail);
    if (!body || !url) {
        free(body);
        free(url);
        return TB_ERR_MEMORY;
    }
    long status = 0;
    char *resp = NULL;
    tb_status st = http_request(c, "POST", url, "application/json", body, &status, &resp, NULL, err);
    free(url);
    free(body);
    if (st != TB_OK) return st;
    memset(out, 0, sizeof *out);
    jnode *root = jparse(resp);
    long long v;
    st = TB_ERR_PARSE;
    if (root && jstr(jget(root, "subject")) && jint(jget(root, "version"), 0xFFFFFFFFLL, &v)) {
        out->version = (uint32_t)v;
        if (jint(jget(root, "schema_ref_id"), 0xFFFFFFFFLL, &v)) out->schema_ref_id = (uint32_t)v;
        const jnode *d = jget(root, "deduplicated");
        out->deduplicated = d && d->t == J_BOOL && d->b;
        out->http_status = status;
        if (dup_opt(jstr(jget(root, "subject")), &out->subject)) {
            st = TB_OK;
        } else {
            tb_schema_register_result_clear(out);
            st = TB_ERR_MEMORY;
        }
    } else if (err) {
        set_detail(err, "register answer is not the documented JSON");
    }
    jfree(root);
    free(resp);
    return st;
}

tb_status tb_schema_get(tb_client *c, const char *org_id, const char *instance_id,
                        const char *subject, const char *version, tb_schema_version *out,
                        tb_error *err) {
    err_reset(err);
    if (!c || !org_id || !instance_id || !subject || !version || !out) return TB_ERR_ARG;
    char *subj = tb_url_encode(subject), *ver = tb_url_encode(version);
    char *tail = NULL;
    if (subj && ver) {
        size_t n = strlen(subj) + strlen(ver) + 64;
        tail = malloc(n);
        if (tail) snprintf(tail, n, "/schemas/subjects/%s/versions/%s", subj, ver);
    }
    char *url = tail ? registry_url(c, instance_id, org_id, tail) : NULL;
    free(subj);
    free(ver);
    free(tail);
    if (!url) return TB_ERR_MEMORY;
    long status;
    char *resp = NULL;
    tb_status st = http_request(c, "GET", url, NULL, NULL, &status, &resp, NULL, err);
    free(url);
    if (st != TB_OK) return st;
    memset(out, 0, sizeof *out);
    jnode *root = jparse(resp);
    long long v;
    st = TB_ERR_PARSE;
    if (root && jstr(jget(root, "subject")) && jstr(jget(root, "schema_text")) &&
        jint(jget(root, "version"), 0xFFFFFFFFLL, &v)) {
        out->version = (uint32_t)v;
        if (jint(jget(root, "schema_ref_id"), 0xFFFFFFFFLL, &v)) out->schema_ref_id = (uint32_t)v;
        const jnode *ts = jget(root, "created_at_ms");
        if (ts && ts->t == J_NUM && ts->is_int) out->created_at_ms = (int64_t)ts->i;
        if (dup_opt(jstr(jget(root, "subject")), &out->subject) &&
            dup_opt(jstr(jget(root, "content_hash")), &out->content_hash) &&
            dup_opt(jstr(jget(root, "schema_text")), &out->schema_text)) {
            st = TB_OK;
        } else {
            tb_schema_version_clear(out);
            st = TB_ERR_MEMORY;
        }
    } else if (err) {
        set_detail(err, "schema answer is not the documented JSON");
    }
    jfree(root);
    free(resp);
    return st;
}
