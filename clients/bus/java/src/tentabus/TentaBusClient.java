package tentabus;

import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import java.util.Map;

import tentabus.Models.*;

/**
 * Thin client for the TentaBus REST API (/v1/bus), JDK only (java.net.http).
 * Publish is NDJSON; consume is a stateless long-poll. With {@link CommitMode#AUTO}
 * the server commits the returned offsets before it answers (at-most-once); with
 * the default {@link CommitMode#MANUAL} nothing is committed until {@link #commit}
 * (at-least-once). Failures throw
 * {@link TentaBusException}.
 */
public final class TentaBusClient {
    private final String baseUrl;
    private final String apiKey;
    private final HttpClient http;
    private Duration timeout = Duration.ofSeconds(30);

    public TentaBusClient(String baseUrl, String apiKey) {
        this(baseUrl, apiKey, TlsOptions.defaults());
    }

    /**
     * @param tls how the node's certificate is verified for https URLs; see
     *            {@link TlsOptions} (a CA file for a self-signed node; the
     *            insecure option is for development only)
     * @throws TentaBusException with code client_tls_config when the CA file cannot be read
     */
    public TentaBusClient(String baseUrl, String apiKey, TlsOptions tls) {
        String b = baseUrl;
        while (b.endsWith("/")) b = b.substring(0, b.length() - 1);
        this.baseUrl = b;
        this.apiKey = apiKey;
        HttpClient.Builder builder = HttpClient.newBuilder().connectTimeout(Duration.ofSeconds(10));
        javax.net.ssl.SSLContext ctx = tls.sslContext();
        if (ctx != null) builder.sslContext(ctx);
        this.http = builder.build();
    }

    public void setTimeout(Duration timeout) {
        this.timeout = timeout;
    }

    // ---- operations ----------------------------------------------------------

    /** POST .../records: 1..1000 records. correlationId may be null. */
    public PublishResult publish(Target t, List<BusRecord> records, boolean createIfMissing,
                                 String correlationId) {
        String body = buildPublishBody(records);
        String url = recordsUrl(baseUrl, t, createIfMissing ? "create_if_missing=true" : null);
        HttpRequest.Builder rb = request(url).header("Content-Type", "application/x-ndjson")
                .POST(HttpRequest.BodyPublishers.ofString(body, StandardCharsets.UTF_8));
        if (correlationId != null) rb.header("X-Correlation-Id", correlationId);
        return parsePublishResult(send(rb));
    }

    /** One long-poll read in {@link CommitMode#MANUAL}. maxRecords <= 0 and waitMs < 0 mean "server default" (100, 5000). */
    public List<ConsumedRecord> consume(Target t, String group, int maxRecords, int waitMs) {
        return consume(t, group, maxRecords, waitMs, CommitMode.MANUAL);
    }

    /** One long-poll read; the query always names the commit mode. */
    public List<ConsumedRecord> consume(Target t, String group, int maxRecords, int waitMs, CommitMode mode) {
        return parseConsumeResult(send(request(recordsUrl(baseUrl, t, buildConsumeQuery(group, maxRecords, waitMs, mode))).GET()));
    }

    /**
     * POST .../commit: 1..1024 partitions, each once; offset = last processed + 1. Idempotent
     * (a stale offset is a no-op), so it may be repeated on 503/504. Returns the group's
     * committed offset per named partition after the call.
     */
    public List<PartitionOffset> commit(Target t, String group, List<PartitionOffset> offsets) {
        String body = buildCommitBody(offsets);
        HttpRequest.Builder rb = request(commitUrl(baseUrl, t, group)).header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(body, StandardCharsets.UTF_8));
        return parseCommitResult(send(rb));
    }

    /** Commits exactly what {@code records} contained (see {@link #offsetsToCommit}). */
    public List<PartitionOffset> commitRecords(Target t, String group, List<ConsumedRecord> records) {
        return commit(t, group, offsetsToCommit(records));
    }

    /** GET .../topics/{topic}/schemas/{schema_id}; instanceId is required. */
    public RecordSchema getRecordSchema(Target t, long schemaId) {
        String url = instanceUrl(t.instanceId(), t.orgId(),
                "/topics/" + encode(t.topic()) + "/schemas/" + schemaId);
        Map<?, ?> m = object(send(request(url).GET()));
        return new RecordSchema(str(m, "subject"), str(m, "schema_type"), num(m, "version"),
                num(m, "schema_id"), Boolean.TRUE.equals(m.get("derived")), str(m, "schema"));
    }

    /** POST .../schemas/subjects/{subject}/versions; compatibility may be null. */
    public RegisterResult registerSchema(String orgId, String instanceId, String subject,
                                         String schemaType, String schemaText, String compatibility) {
        String url = instanceUrl(instanceId, orgId,
                "/schemas/subjects/" + encode(subject) + "/versions");
        HttpRequest.Builder rb = request(url).header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(
                        buildRegisterBody(schemaType, schemaText, compatibility), StandardCharsets.UTF_8));
        Response r = sendRaw(rb);
        Map<?, ?> m = object(r.body);
        return new RegisterResult(r.status, str(m, "subject"), num(m, "version"),
                num(m, "schema_ref_id"), Boolean.TRUE.equals(m.get("deduplicated")));
    }

    /** GET .../schemas/subjects/{subject}/versions/{version}; version is "latest" or a number. */
    public SchemaVersion getSchema(String orgId, String instanceId, String subject, String version) {
        String url = instanceUrl(instanceId, orgId,
                "/schemas/subjects/" + encode(subject) + "/versions/" + encode(version));
        Map<?, ?> m = object(send(request(url).GET()));
        return new SchemaVersion(str(m, "subject"), num(m, "version"), num(m, "schema_ref_id"),
                str(m, "content_hash"), num(m, "created_at_ms"), str(m, "schema_text"));
    }

    // ---- transport -----------------------------------------------------------

    private record Response(int status, String body) {}

    private HttpRequest.Builder request(String url) {
        return HttpRequest.newBuilder(URI.create(url)).timeout(timeout)
                .header("Authorization", "Bearer " + apiKey).header("Accept", "application/json");
    }

    private String send(HttpRequest.Builder rb) {
        return sendRaw(rb).body;
    }

    private Response sendRaw(HttpRequest.Builder rb) {
        HttpResponse<String> resp;
        try {
            resp = http.send(rb.build(), HttpResponse.BodyHandlers.ofString(StandardCharsets.UTF_8));
        } catch (IOException e) {
            throw TentaBusException.local("client_transport", String.valueOf(e.getMessage()), e);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw TentaBusException.local("client_interrupted", "interrupted", e);
        }
        if (resp.statusCode() < 200 || resp.statusCode() > 299) {
            throw TentaBusException.fromResponse(resp.statusCode(), resp.body(),
                    resp.headers().firstValue("Retry-After").orElse(null));
        }
        return new Response(resp.statusCode(), resp.body());
    }

    // ---- pure helpers (package-visible for tests) ----------------------------

    /** Percent-encodes everything except RFC 3986 unreserved characters. */
    static String encode(String text) {
        StringBuilder b = new StringBuilder();
        for (byte raw : text.getBytes(StandardCharsets.UTF_8)) {
            int c = raw & 0xff;
            if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9')
                    || c == '-' || c == '.' || c == '_' || c == '~') {
                b.append((char) c);
            } else {
                b.append('%').append(String.format("%02X", c));
            }
        }
        return b.toString();
    }

    static String recordsUrl(String base, Target t, String query) {
        StringBuilder b = new StringBuilder(base).append("/v1/bus/");
        if (t.instanceId() != null && !t.instanceId().isEmpty()) {
            b.append("instances/").append(encode(t.instanceId())).append('/');
        }
        b.append("topics/").append(encode(t.topic())).append("/records?org_id=").append(encode(t.orgId()));
        if (query != null && !query.isEmpty()) b.append('&').append(query);
        return b.toString();
    }

    static String buildConsumeQuery(String group, int maxRecords, int waitMs, CommitMode mode) {
        StringBuilder q = new StringBuilder("group=").append(encode(group));
        if (maxRecords > 0) q.append("&max_records=").append(maxRecords);
        if (waitMs >= 0) q.append("&wait_ms=").append(waitMs);
        return q.append("&commit=").append(mode.wire()).toString();
    }

    static String commitUrl(String base, Target t, String group) {
        StringBuilder b = new StringBuilder(base).append("/v1/bus/");
        if (t.instanceId() != null && !t.instanceId().isEmpty()) {
            b.append("instances/").append(encode(t.instanceId())).append('/');
        }
        return b.append("topics/").append(encode(t.topic())).append("/commit?org_id=").append(encode(t.orgId()))
                .append("&group=").append(encode(group)).toString();
    }

    /** Per partition max(offset)+1 over {@code records}, ordered by partition. */
    public static List<PartitionOffset> offsetsToCommit(List<ConsumedRecord> records) {
        java.util.TreeMap<Integer, Long> next = new java.util.TreeMap<>();
        for (ConsumedRecord r : records) next.merge(r.partition(), r.offset() + 1, Math::max);
        List<PartitionOffset> out = new ArrayList<>();
        next.forEach((p, o) -> out.add(new PartitionOffset(p, o)));
        return out;
    }

    static String buildCommitBody(List<PartitionOffset> offsets) {
        if (offsets.isEmpty()) throw new IllegalArgumentException("commit has no offsets");
        StringBuilder b = new StringBuilder("{\"offsets\":[");
        boolean first = true;
        for (PartitionOffset o : offsets) {
            if (!first) b.append(',');
            first = false;
            b.append("{\"partition\":").append(o.partition()).append(",\"offset\":").append(o.offset()).append('}');
        }
        return b.append("]}").toString();
    }

    static List<PartitionOffset> parseCommitResult(String body) {
        Map<?, ?> m = object(body);
        if (!(m.get("committed") instanceof List<?> list)) throw parseError("commit answer has no 'committed'");
        List<PartitionOffset> out = new ArrayList<>();
        for (Object o : list) {
            if (!(o instanceof Map<?, ?> e)) throw parseError("committed entry is not an object");
            int p = partitionOf(e);
            long off = offsetOf(e);
            out.add(new PartitionOffset(p, off));
        }
        return out;
    }

    private String instanceUrl(String instanceId, String orgId, String tail) {
        return baseUrl + "/v1/bus/instances/" + encode(instanceId) + tail + "?org_id=" + encode(orgId);
    }

    static String buildPublishBody(List<BusRecord> records) {
        if (records.isEmpty()) throw new IllegalArgumentException("publish batch has no records");
        Base64.Encoder b64 = Base64.getEncoder();
        StringBuilder b = new StringBuilder();
        for (BusRecord r : records) {
            b.append('{');
            if (r.key() != null) b.append("\"key\":\"").append(b64.encodeToString(r.key())).append("\",");
            if (!r.headers().isEmpty()) {
                b.append("\"headers\":{");
                boolean first = true;
                for (Header h : r.headers()) {
                    if (!first) b.append(',');
                    first = false;
                    b.append(Json.quote(h.name())).append(":\"").append(b64.encodeToString(h.value())).append('"');
                }
                b.append("},");
            }
            b.append("\"payload_b64\":\"").append(b64.encodeToString(r.payload())).append("\"}\n");
        }
        return b.toString();
    }

    static String buildRegisterBody(String schemaType, String schemaText, String compatibility) {
        StringBuilder b = new StringBuilder("{\"schema_type\":").append(Json.quote(schemaType))
                .append(",\"schema_text\":").append(Json.quote(schemaText));
        if (compatibility != null) b.append(",\"compatibility\":").append(Json.quote(compatibility));
        return b.append('}').toString();
    }

    static PublishResult parsePublishResult(String body) {
        Map<?, ?> m = object(body);
        if (!(m.get("published") instanceof Long)) throw parseError("publish answer has no 'published'");
        return new PublishResult(num(m, "published"), num(m, "schema_rejected"),
                num(m, "schema_dropped"), m.get("correlation_id") instanceof String s ? s : null);
    }

    static List<ConsumedRecord> parseConsumeResult(String body) {
        Map<?, ?> m = object(body);
        if (!(m.get("records") instanceof List<?> list)) throw parseError("consume answer has no 'records'");
        List<ConsumedRecord> out = new ArrayList<>();
        for (Object o : list) {
            if (!(o instanceof Map<?, ?> r)) throw parseError("record is not an object");
            List<Header> headers = new ArrayList<>();
            if (r.get("headers") instanceof Map<?, ?> hm) {
                for (Map.Entry<?, ?> e : hm.entrySet()) {
                    headers.add(new Header((String) e.getKey(), decode((String) e.getValue())));
                }
            }
            out.add(new ConsumedRecord(str(r, "topic"), partitionOf(r), offsetOf(r),
                    num(r, "timestamp_ms"), r.get("key") instanceof String k ? decode(k) : null,
                    headers, decode(str(r, "payload")), r.get("schema_id") instanceof Long l ? l : 0));
        }
        return out;
    }

    private static byte[] decode(String b64) {
        try {
            return Base64.getDecoder().decode(b64);
        } catch (IllegalArgumentException e) {
            throw parseError("invalid base64 in answer");
        }
    }

    private static Map<?, ?> object(String body) {
        try {
            if (Json.parse(body) instanceof Map<?, ?> m) return m;
        } catch (IllegalArgumentException e) {
            throw TentaBusException.local("client_parse", e.getMessage(), e);
        }
        throw parseError("answer is not a JSON object");
    }

    private static TentaBusException parseError(String message) {
        return TentaBusException.local("client_parse", message, null);
    }

    private static String str(Map<?, ?> m, String key) {
        if (m.get(key) instanceof String s) return s;
        throw parseError("answer has no string '" + key + "'");
    }

    /** The record/commit partition: a required integer in 0..Integer.MAX_VALUE, never defaulted. */
    private static int partitionOf(Map<?, ?> m) {
        if (m.get("partition") instanceof Long l && l >= 0 && l <= Integer.MAX_VALUE) return (int) (long) l;
        throw parseError("answer has no valid integer 'partition'");
    }

    /** The record/commit offset: a required integer >= 0, never defaulted. */
    private static long offsetOf(Map<?, ?> m) {
        if (m.get("offset") instanceof Long l && l >= 0) return l;
        throw parseError("answer has no valid integer 'offset'");
    }

    private static long num(Map<?, ?> m, String key) {
        return m.get(key) instanceof Long l ? l : 0;
    }
}
