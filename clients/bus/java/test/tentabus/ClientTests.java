package tentabus;

import com.sun.net.httpserver.HttpServer;
import java.io.ByteArrayOutputStream;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicReference;

import tentabus.Models.*;

/** Unit tests without a node: pure builders/parsers, plus a local fake HTTP server. */
public final class ClientTests {
    private static int failures = 0;

    private static void check(boolean ok, String what) {
        if (!ok) {
            failures++;
            System.err.println("FAILED: " + what);
        }
    }

    private static void eq(Object expected, Object actual, String what) {
        check(java.util.Objects.equals(expected, actual), what + " expected <" + expected + "> got <" + actual + ">");
    }

    private static byte[] b(String s) {
        return s.getBytes(StandardCharsets.UTF_8);
    }

    public static void main(String[] args) throws Exception {
        pureHelpers();
        commitHelpers();
        strictNumbers();
        errors();
        withFakeServer();
        retryDecisions();
        partialPublish();
        tlsOptions();
        if (failures > 0) {
            System.err.println(failures + " check(s) failed");
            System.exit(1);
        }
        System.out.println("java client: all unit tests passed");
    }

    static void pureHelpers() {
        eq("{\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload_b64\":\"eyJpZCI6MX0=\"}\n"
                        + "{\"payload_b64\":\"AP8=\"}\n",
                TentaBusClient.buildPublishBody(List.of(
                        new BusRecord(b("ord-1"), List.of(new Header("source", b("erp"))), b("{\"id\":1}")),
                        new BusRecord(null, new byte[] {0, (byte) 0xff}))),
                "publish body");
        try {
            TentaBusClient.buildPublishBody(List.of());
            check(false, "empty batch rejected");
        } catch (IllegalArgumentException expected) {
            // ok
        }
        eq("http://h:1/v1/bus/instances/tentabus-0a1b2c3d/topics/orders.created/records?org_id=acme&group=k%3Aab.w&wait_ms=0",
                TentaBusClient.recordsUrl("http://h:1", new Target("acme", "tentabus-0a1b2c3d", "orders.created"),
                        "group=" + TentaBusClient.encode("k:ab.w") + "&wait_ms=0"),
                "records url");
        eq("http://h:1/v1/bus/topics/t1/records?org_id=a%20b",
                TentaBusClient.recordsUrl("http://h:1", new Target("a b", null, "t1"), null), "legacy url");
        eq("k%3Auid.name%2Fx%C5%BC", TentaBusClient.encode("k:uid.name/xż"), "encode");
        eq("{\"schema_type\":\"json_schema\",\"schema_text\":\"{\\\"a\\\":\\\"b\\\\n\\\"}\\n\",\"compatibility\":\"full\"}",
                TentaBusClient.buildRegisterBody("json_schema", "{\"a\":\"b\\n\"}\n", "full"), "register body");
        eq("{\"schema_type\":\"avro\",\"schema_text\":\"x\"}",
                TentaBusClient.buildRegisterBody("avro", "x", null), "register body no compat");

        eq("a\"b\\c\né😀", Json.parse("\"a\\\"b\\\\c\\né\\ud83d\\ude00\""), "json string escapes");
        eq(Map.of("a", List.of(1L, 2.5)).toString(), Json.parse("{\"a\":[1,2.5]}").toString(), "json structure");
        try {
            Json.parse("{\"a\":}");
            check(false, "bad json rejected");
        } catch (IllegalArgumentException expected) {
            // ok
        }

        PublishResult pr = TentaBusClient.parsePublishResult(
                "{\"published\":2,\"schema_rejected\":1,\"schema_dropped\":0,\"correlation_id\":null,\"correlation_ids\":[\"a\",\"b\"]}");
        eq(2L, pr.published(), "published");
        eq(1L, pr.schemaRejected(), "schema_rejected");
        eq(null, pr.correlationId(), "correlation id null");

        List<ConsumedRecord> recs = TentaBusClient.parseConsumeResult(
                "{\"records\":[{\"topic\":\"t\",\"partition\":1,\"offset\":41,\"timestamp_ms\":1764500000000,"
                        + "\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload\":\"eyJpZCI6MX0=\",\"schema_id\":3},"
                        + "{\"topic\":\"t\",\"partition\":0,\"offset\":42,\"timestamp_ms\":5,\"key\":null,\"headers\":{},"
                        + "\"payload\":\"w7PFvA==\",\"schema_id\":0}]}");
        eq(2, recs.size(), "record count");
        ConsumedRecord r0 = recs.get(0);
        eq("ord-1", new String(r0.key(), StandardCharsets.UTF_8), "key");
        eq(41L, r0.offset(), "offset");
        eq(1764500000000L, r0.timestampMs(), "timestamp");
        eq("erp", new String(r0.headers().get(0).value(), StandardCharsets.UTF_8), "header value");
        eq(3L, r0.schemaId(), "schema id");
        eq(null, recs.get(1).key(), "keyless");
        ConsumedRecord big = TentaBusClient.parseConsumeResult(
                "{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":9007199254740993,\"timestamp_ms\":1,"
                        + "\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":4294967295}]}").get(0);
        eq(9007199254740993L, big.offset(), "offset beyond 2^53");
        eq(4294967295L, big.schemaId(), "schema id u32 max");
        eq("óż", new String(recs.get(1).payload(), StandardCharsets.UTF_8), "utf-8 payload");
        try {
            TentaBusClient.parseConsumeResult("{\"nope\":1}");
            check(false, "bad consume answer rejected");
        } catch (TentaBusException e) {
            eq("client_parse", e.code(), "parse error code");
        }
    }

    static void commitHelpers() {
        List<ConsumedRecord> recs = List.of(
                new ConsumedRecord("t", 2, 9, 0, null, List.of(), b("a"), 0),
                new ConsumedRecord("t", 0, 4, 0, null, List.of(), b("b"), 0),
                new ConsumedRecord("t", 2, 11, 0, null, List.of(), b("c"), 0),
                new ConsumedRecord("t", 0, 5_000_000_000L, 0, null, List.of(), b("d"), 0),
                new ConsumedRecord("t", 2, 10, 0, null, List.of(), b("e"), 0));
        eq(List.of(new PartitionOffset(0, 5_000_000_001L), new PartitionOffset(2, 12)),
                TentaBusClient.offsetsToCommit(recs), "offsets: max+1 per partition, sorted, 64-bit");
        eq(List.of(), TentaBusClient.offsetsToCommit(List.of()), "offsets of nothing");
        eq("{\"offsets\":[{\"partition\":1,\"offset\":3}]}",
                TentaBusClient.buildCommitBody(List.of(new PartitionOffset(1, 3))), "commit body");
        try {
            TentaBusClient.buildCommitBody(List.of());
            check(false, "empty commit rejected");
        } catch (IllegalArgumentException expected) {
            // ok
        }
        eq("http://h:1/v1/bus/topics/t1/commit?org_id=a%20b&group=k%3Aab.w",
                TentaBusClient.commitUrl("http://h:1", new Target("a b", null, "t1"), "k:ab.w"), "shortcut commit url");
        eq("group=g&max_records=5&wait_ms=0&commit=auto", TentaBusClient.buildConsumeQuery("g", 5, 0, CommitMode.AUTO), "auto query");
        eq(List.of(new PartitionOffset(3, 9_000_000_000L)),
                TentaBusClient.parseCommitResult("{\"committed\":[{\"partition\":3,\"offset\":9000000000}]}"), "parse commit");
        try {
            TentaBusClient.parseCommitResult("{\"nope\":1}");
            check(false, "bad commit answer rejected");
        } catch (TentaBusException e) {
            eq("client_parse", e.code(), "commit parse error code");
        }
    }

    static void strictNumbers() {
        expectParseError("{\"records\":[{\"topic\":\"t\",\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: missing partition");
        expectParseError("{\"committed\":[{\"offset\":1}]}", false, "commit: missing partition");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: missing offset");
        expectParseError("{\"committed\":[{\"partition\":0}]}", false, "commit: missing offset");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":\"7\",\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: string offset");
        expectParseError("{\"committed\":[{\"partition\":0,\"offset\":\"7\"}]}", false, "commit: string offset");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":null,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: null offset");
        expectParseError("{\"committed\":[{\"partition\":0,\"offset\":null}]}", false, "commit: null offset");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":1.5,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: fractional offset");
        expectParseError("{\"committed\":[{\"partition\":0,\"offset\":1.5}]}", false, "commit: fractional offset");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":-1,\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: negative partition");
        expectParseError("{\"committed\":[{\"partition\":-1,\"offset\":1}]}", false, "commit: negative partition");
        expectParseError("{\"records\":[{\"topic\":\"t\",\"partition\":4294967296,\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}", true, "consume: partition out of range");
        expectParseError("{\"committed\":[{\"partition\":4294967296,\"offset\":1}]}", false, "commit: partition out of range");
    }

    private static void expectParseError(String body, boolean consume, String what) {
        try {
            if (consume) TentaBusClient.parseConsumeResult(body);
            else TentaBusClient.parseCommitResult(body);
            check(false, what + " must be rejected");
        } catch (TentaBusException e) {
            eq("client_parse", e.code(), what + " error code");
        }
    }

    static void errors() {
        TentaBusException nested = TentaBusException.fromResponse(403,
                "{\"error\":{\"type\":\"permission_error\",\"message\":\"no\",\"code\":\"permission_error\"}}", null);
        eq(403, nested.httpStatus(), "nested status");
        eq("permission_error", nested.code(), "nested code");
        eq("no", nested.errorMessage(), "nested message");
        TentaBusException flat = TentaBusException.fromResponse(409,
                "{\"error\":\"bus_instance_ambiguous\",\"instances\":[\"a\"],\"message\":\"pick\"}", null);
        eq("bus_instance_ambiguous", flat.code(), "flat code");
        eq("pick", flat.errorMessage(), "flat message");
        eq("", flat.type(), "flat type");
        TentaBusException limited = TentaBusException.fromResponse(429,
                "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"x\",\"code\":\"rate_limit_exceeded\"}}", "7");
        eq(7L, limited.retryAfterSeconds(), "retry-after");
        TentaBusException html = TentaBusException.fromResponse(502, "<html>bad gateway</html>", null);
        eq(502, html.httpStatus(), "html status");
        eq("", html.code(), "html code");
        eq(-1L, html.retryAfterSeconds(), "no retry-after");
    }

    static void retryDecisions() {
        eq(3000L, Retry.delayMs(429, "rate_limit_error", 3, 0, false), "429 honours Retry-After");
        eq(2000L, Retry.delayMs(503, "bus_not_leader", 2, 4, false), "503 honours Retry-After on the last retry");
        eq(1000L, Retry.delayMs(503, null, -1, 0, false), "no Retry-After means 1 s");
        eq(0L, Retry.delayMs(429, "", 0, 0, false), "Retry-After 0 means no wait");
        eq(30000L, Retry.delayMs(429, "", 120, 0, false), "one wait is capped at 30 s");
        eq(30000L, Retry.delayMs(429, "", Long.MAX_VALUE / 2, 0, false), "a huge Retry-After does not overflow");
        eq(-1L, Retry.delayMs(503, "", 1, Retry.MAX_RETRIES, false), "the sixth refusal is final");
        for (int status : new int[] {0, 200, 400, 401, 403, 404, 409, 411, 413, 500, 502}) {
            eq(-1L, Retry.delayMs(status, "", 1, 0, false), "no retry for " + status);
            eq(-1L, Retry.delayMs(status, "", 1, 0, true), "no retry for " + status + " of a commit");
        }
        eq(-1L, Retry.delayMs(504, "", 1, 0, false), "a 504 of a read or publish is not retried");
        eq(1000L, Retry.delayMs(504, "", -1, 0, true), "a 504 of a commit is retried (idempotent)");
        eq(4000L, Retry.delayMs(429, "", 4, 0, true), "429 of a commit too");
        for (int status : new int[] {500, 503, 429, 504}) {
            eq(-1L, Retry.delayMs(status, PartialPublish.CODE, 1, 0, false), "a partly stored publish is final, " + status);
            eq(-1L, Retry.delayMs(status, PartialPublish.CODE, 1, 0, true), "a partly stored publish is final, " + status);
        }
        oldRetryDecisions();
    }

    /** The form of earlier releases still answers by the status alone. */
    @SuppressWarnings("deprecation")
    static void oldRetryDecisions() {
        eq(1000L, Retry.delayMs(503, 1, 0, false), "old form: 503");
        eq(3000L, Retry.delayMs(429, 3, 0, false), "old form: 429");
        eq(-1L, Retry.delayMs(504, -1, 0, false), "old form: 504 of a publish");
        eq(1000L, Retry.delayMs(504, -1, 0, true), "old form: 504 of a commit");
        eq(-1L, Retry.delayMs(500, 1, 0, false), "old form: 500");
        eq(-1L, Retry.delayMs(503, 1, Retry.MAX_RETRIES, false), "old form: the sixth refusal");
    }

    /** A partly stored publish as a node answered it (clients/bus/test/answers). */
    private static TentaBusException recordedAnswer(String name) throws java.io.IOException {
        String body = java.nio.file.Files.readString(java.nio.file.Path.of("..", "test", "answers", name),
                StandardCharsets.UTF_8);
        return TentaBusException.fromResponse(500, body, null);
    }

    static void partialPublish() throws java.io.IOException {
        PartialPublish.Fate stored = PartialPublish.Fate.STORED;
        PartialPublish.Fate notStored = PartialPublish.Fate.NOT_STORED;
        PartialPublish.Fate uncertain = PartialPublish.Fate.UNCERTAIN;
        PartialPublish.Fate diverted = PartialPublish.Fate.DIVERTED;
        PartialPublish.Fate duplicate = PartialPublish.Fate.DUPLICATE;
        record Case(String file, String cause, int causeStatus, List<PartialPublish.Fate> fates) { }
        List<Case> cases = List.of(
                new Case("split.json", "bus_not_leader", 503, List.of(stored, notStored, stored)),
                new Case("uncertain.json", "bus_ack_timeout", 504, List.of(stored, uncertain, stored)),
                new Case("dlq.json", "bus_not_leader", 503, List.of(stored, diverted, notStored)),
                new Case("dedup.json", "rate_limit_error", 429, List.of(stored, duplicate, notStored)));
        for (Case c : cases) {
            TentaBusException e = recordedAnswer(c.file());
            eq(PartialPublish.CODE, e.code(), c.file() + ": code");
            eq(-1L, Retry.delayMs(e.httpStatus(), e.code(), e.retryAfterSeconds(), 0, false),
                    c.file() + ": the 500 itself is final");
            PartialPublish p = PartialPublish.of(e, c.fates().size());
            eq(c.cause(), p.cause(), c.file() + ": cause");
            eq(c.causeStatus(), p.causeStatus(), c.file() + ": cause status");
            eq(c.fates(), p.fates(), c.file() + ": fates");
            eq(java.util.Collections.nCopies(c.fates().size() + 1, uncertain),
                    PartialPublish.of(e, c.fates().size() + 1).fates(),
                    c.file() + ": states that do not match the records sent leave all in doubt");
        }
        eq(1000L, Retry.delayMs(503, "bus_not_leader", -1, 0, false), "the records not stored may go again");
        eq(-1L, Retry.delayMs(504, "bus_ack_timeout", -1, 0, false), "not after a timeout");

        TentaBusException html = new TentaBusException(500, "", PartialPublish.CODE, "", -1, "<html>", null);
        eq(java.util.Collections.nCopies(2, uncertain), PartialPublish.of(html, 2).fates(),
                "an unreadable body leaves all in doubt");
        eq(0, PartialPublish.of(html, 2).causeStatus(), "and nothing to retry by");
        eq(null, PartialPublish.of(TentaBusException.fromResponse(503,
                "{\"error\":{\"code\":\"bus_not_leader\"}}", "1"), 1), "any other error is no partial publish");
    }

    // ---- TLS ------------------------------------------------------------------

    private static void run(java.nio.file.Path dir, String... command) throws Exception {
        Process p = new ProcessBuilder(command).directory(dir.toFile()).redirectErrorStream(true).start();
        String out = new String(p.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        if (p.waitFor() != 0) throw new IllegalStateException(String.join(" ", command) + ": " + out);
    }

    /** A self-signed certificate for localhost/127.0.0.1: the PKCS12 keystore and the PEM certificate. */
    private static void selfSigned(java.nio.file.Path dir, String name) throws Exception {
        run(dir, "keytool", "-genkeypair", "-alias", name, "-keyalg", "RSA", "-keysize", "2048", "-validity", "2",
                "-dname", "CN=localhost", "-ext", "SAN=dns:localhost,ip:127.0.0.1", "-keystore", name + ".p12",
                "-storetype", "PKCS12", "-storepass", "changeit");
        run(dir, "keytool", "-exportcert", "-rfc", "-alias", name, "-keystore", name + ".p12", "-storepass",
                "changeit", "-file", name + ".pem");
    }

    static void tlsOptions() throws Exception {
        // The configuration path first: it needs no keytool.
        eq(true, TlsOptions.defaults().sslContext() == null, "default options use the JDK trust store");
        eq(true, TlsOptions.insecure().isInsecure(), "insecure flag");
        eq("/x/ca.pem", TlsOptions.caFile("/x/ca.pem").caFilePath(), "ca path");
        eq(true, TlsOptions.fromEnvironment("/x/ca.pem", "1").isInsecure(), "insecure wins in the environment");
        eq("/x/ca.pem", TlsOptions.fromEnvironment("/x/ca.pem", null).caFilePath(), "env CA file");
        eq(true, TlsOptions.fromEnvironment("", "0").sslContext() == null, "empty env means defaults");
        try {
            TlsOptions.caFile("");
            check(false, "empty CA path rejected");
        } catch (IllegalArgumentException expected) {
            // ok
        }
        java.nio.file.Path dir = java.nio.file.Files.createTempDirectory("tentabus-tls");
        try {
            for (String bad : new String[] {dir.resolve("absent.pem").toString()}) {
                try {
                    new TentaBusClient("https://127.0.0.1:1", "k", TlsOptions.caFile(bad));
                    check(false, "a missing CA file is a configuration error");
                } catch (TentaBusException e) {
                    eq("client_tls_config", e.code(), "missing CA file code");
                    eq(0, e.httpStatus(), "missing CA file is local");
                }
            }
            java.nio.file.Path garbage = dir.resolve("garbage.pem");
            java.nio.file.Files.writeString(garbage, "this is not a certificate\n");
            try {
                new TentaBusClient("https://127.0.0.1:1", "k", TlsOptions.caFile(garbage.toString()));
                check(false, "a garbage CA file is a configuration error");
            } catch (TentaBusException e) {
                eq("client_tls_config", e.code(), "garbage CA file code");
            }

            try {
                selfSigned(dir, "node");
                selfSigned(dir, "other");
            } catch (java.io.IOException noKeytool) {
                System.err.println("SKIPPED: handshake tests (keytool unavailable: " + noKeytool.getMessage() + ")");
                return;
            }
            httpsHandshakes(dir);
        } finally {
            try (var files = java.nio.file.Files.list(dir)) {
                files.forEach(f -> f.toFile().delete());
            }
            dir.toFile().delete();
        }
    }

    private static void httpsHandshakes(java.nio.file.Path dir) throws Exception {
        java.security.KeyStore ks = java.security.KeyStore.getInstance("PKCS12");
        try (var in = java.nio.file.Files.newInputStream(dir.resolve("node.p12"))) {
            ks.load(in, "changeit".toCharArray());
        }
        javax.net.ssl.KeyManagerFactory kmf =
                javax.net.ssl.KeyManagerFactory.getInstance(javax.net.ssl.KeyManagerFactory.getDefaultAlgorithm());
        kmf.init(ks, "changeit".toCharArray());
        javax.net.ssl.SSLContext serverCtx = javax.net.ssl.SSLContext.getInstance("TLS");
        serverCtx.init(kmf.getKeyManagers(), null, null);
        com.sun.net.httpserver.HttpsServer server =
                com.sun.net.httpserver.HttpsServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.setHttpsConfigurator(new com.sun.net.httpserver.HttpsConfigurator(serverCtx));
        server.createContext("/", ex -> {
            byte[] resp = "{\"records\":[]}".getBytes(StandardCharsets.UTF_8);
            ex.getResponseHeaders().add("Content-Type", "application/json");
            ex.sendResponseHeaders(200, resp.length);
            ex.getResponseBody().write(resp);
            ex.close();
        });
        server.start();
        try {
            String url = "https://127.0.0.1:" + server.getAddress().getPort();
            Target t = new Target("acme", "tentabus-0a1b2c3d", "orders");
            java.util.function.Function<TlsOptions, Object> read = tls -> {
                try {
                    return new TentaBusClient(url, "k", tls).consume(t, "g", 1, 0);
                } catch (TentaBusException e) {
                    return e;
                }
            };
            Object plain = read.apply(TlsOptions.defaults());
            check(plain instanceof TentaBusException e && e.code().equals("client_transport"),
                    "the default trust store rejects a self-signed node: " + plain);
            eq(List.of(), read.apply(TlsOptions.caFile(dir.resolve("node.pem").toString())), "CA file of the node");
            eq(List.of(), read.apply(TlsOptions.insecure()), "insecure option");
            Object wrong = read.apply(TlsOptions.caFile(dir.resolve("other.pem").toString()));
            check(wrong instanceof TentaBusException e && e.code().equals("client_transport"),
                    "a CA file of another node is rejected: " + wrong);
        } finally {
            server.stop(0);
        }
    }

    static void withFakeServer() throws Exception {
        AtomicReference<String> seen = new AtomicReference<>("");
        java.util.concurrent.atomic.AtomicInteger commitCalls = new java.util.concurrent.atomic.AtomicInteger();
        AtomicReference<String> lengthHeader = new AtomicReference<>();
        AtomicReference<String> transferEncoding = new AtomicReference<>();
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", ex -> {
            ByteArrayOutputStream body = new ByteArrayOutputStream();
            ex.getRequestBody().transferTo(body);
            String auth = ex.getRequestHeaders().getFirst("Authorization");
            seen.set(ex.getRequestMethod() + " " + ex.getRequestURI() + " auth=" + auth + " ct="
                    + ex.getRequestHeaders().getFirst("Content-Type") + " body=" + body.toString(StandardCharsets.UTF_8));
            String path = ex.getRequestURI().getPath();
            int status = 200;
            String resp;
            if (path.endsWith("/commit")) {
                commitCalls.incrementAndGet();
                lengthHeader.set(ex.getRequestHeaders().getFirst("Content-Length"));
                transferEncoding.set(ex.getRequestHeaders().getFirst("Transfer-Encoding"));
            }
            if (!"Bearer good".equals(auth)) {
                status = 401;
                resp = "{\"error\":{\"type\":\"authentication_error\",\"message\":\"x\",\"code\":\"invalid_api_key\"}}";
            } else if (path.endsWith("/missing/records")) {
                status = 404;
                resp = "{\"error\":\"bus_instance_not_found\"}";
            } else if (path.endsWith("/paused/commit")) {
                status = 409;
                resp = "{\"error\":{\"type\":\"conflict_error\",\"message\":\"paused\",\"code\":\"bus_group_paused\"}}";
            } else if (path.endsWith("/lost/commit")) {
                status = 504;
                resp = "{\"error\":{\"type\":\"gateway_error\",\"message\":\"idempotent\",\"code\":\"bus_forward_outcome_unknown\"}}";
            } else if (path.endsWith("/busy/commit")) {
                status = 503;
                ex.getResponseHeaders().add("Retry-After", "1");
                resp = "{\"error\":{\"type\":\"bus_not_leader\",\"message\":\"retry shortly\",\"code\":\"bus_not_leader\"}}";
            } else if (path.endsWith("/commit")) {
                resp = "{\"committed\":[{\"partition\":0,\"offset\":5000000000},{\"partition\":2,\"offset\":7}]}";
            } else if (path.endsWith("/busy/records")) {
                status = 503;
                ex.getResponseHeaders().add("Retry-After", "1");
                resp = "{\"error\":{\"type\":\"bus_not_leader\",\"message\":\"retry shortly\",\"code\":\"bus_not_leader\"}}";
            } else if (ex.getRequestMethod().equals("POST") && path.endsWith("/records")) {
                resp = "{\"published\":1,\"schema_rejected\":0,\"schema_dropped\":0,\"correlation_id\":\"c-1\",\"correlation_ids\":[\"c-1\"]}";
            } else if (path.endsWith("/records")) {
                resp = "{\"records\":[{\"topic\":\"orders\",\"partition\":0,\"offset\":1,\"timestamp_ms\":2,\"key\":null,\"headers\":{},\"payload\":\"aGk=\",\"schema_id\":0}]}";
            } else if (ex.getRequestMethod().equals("POST")) {
                status = 201;
                resp = "{\"subject\":\"orders-value\",\"version\":1,\"schema_ref_id\":9,\"deduplicated\":false}";
            } else if (path.contains("/versions/")) {
                resp = "{\"subject\":\"orders-value\",\"version\":1,\"schema_ref_id\":9,\"content_hash\":\"h\",\"created_at_ms\":3,\"schema_text\":\"{}\"}";
            } else {
                resp = "{\"subject\":\"orders-value\",\"schema_type\":\"json_schema\",\"version\":1,\"schema_id\":9,\"derived\":false,\"schema\":\"{}\"}";
            }
            byte[] out = resp.getBytes(StandardCharsets.UTF_8);
            ex.getResponseHeaders().add("Content-Type", "application/json");
            ex.sendResponseHeaders(status, out.length);
            ex.getResponseBody().write(out);
            ex.close();
        });
        server.start();
        try {
            String base = "http://127.0.0.1:" + server.getAddress().getPort();
            TentaBusClient c = new TentaBusClient(base, "good");
            Target t = new Target("acme", "tentabus-0a1b2c3d", "orders");

            PublishResult pr = c.publish(t, List.of(new BusRecord(null, b("hi"))), true, "c-1");
            eq(1L, pr.published(), "fake publish result");
            eq("c-1", pr.correlationId(), "fake correlation id");
            eq("POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&create_if_missing=true"
                            + " auth=Bearer good ct=application/x-ndjson body={\"payload_b64\":\"aGk=\"}\n",
                    seen.get(), "publish request");

            List<ConsumedRecord> recs = c.consume(t, "k:u.w", 10, 0);
            eq(1, recs.size(), "fake consume");
            eq("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&group=k%3Au.w&max_records=10&wait_ms=0&commit=manual"
                            + " auth=Bearer good ct=null body=",
                    seen.get(), "consume request (manual by default)");
            c.consume(t, "g", 0, -1, CommitMode.AUTO);
            eq("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&group=g&commit=auto"
                            + " auth=Bearer good ct=null body=",
                    seen.get(), "consume request (auto)");
            c.consume(t, "g", 0, -1);
            check(seen.get().startsWith("GET ") && seen.get().contains("&commit=manual"), "manual consume sends no commit");
            eq(0, commitCalls.get(), "a manual consume never commits by itself");

            String commitBody = "{\"offsets\":[{\"partition\":0,\"offset\":5000000000},{\"partition\":2,\"offset\":7}]}";
            List<PartitionOffset> done = c.commit(t, "k:u.w",
                    List.of(new PartitionOffset(0, 5_000_000_000L), new PartitionOffset(2, 7)));
            eq("POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/commit?org_id=acme&group=k%3Au.w"
                            + " auth=Bearer good ct=application/json body=" + commitBody,
                    seen.get(), "commit request");
            eq(String.valueOf(commitBody.length()), lengthHeader.get(), "commit sends Content-Length");
            eq(null, transferEncoding.get(), "commit is not chunked");
            eq(List.of(new PartitionOffset(0, 5_000_000_000L), new PartitionOffset(2, 7)), done, "commit result");
            eq(1, commitCalls.get(), "exactly one commit request so far");
            c.commitRecords(t, "g", List.of(new ConsumedRecord("orders", 0, 4, 0, null, List.of(), b("x"), 0)));
            check(seen.get().endsWith("body={\"offsets\":[{\"partition\":0,\"offset\":5}]}"), "commitRecords body: " + seen.get());

            RegisterResult rr = c.registerSchema("acme", "tentabus-0a1b2c3d", "orders-value", "json_schema", "{}", null);
            eq(201, rr.httpStatus(), "register status");
            eq(9L, rr.schemaRefId(), "register ref id");
            eq("POST /v1/bus/instances/tentabus-0a1b2c3d/schemas/subjects/orders-value/versions?org_id=acme"
                            + " auth=Bearer good ct=application/json body={\"schema_type\":\"json_schema\",\"schema_text\":\"{}\"}",
                    seen.get(), "register request");
            eq("{}", c.getSchema("acme", "tentabus-0a1b2c3d", "orders-value", "latest").schemaText(), "get schema");
            eq("GET /v1/bus/instances/tentabus-0a1b2c3d/schemas/subjects/orders-value/versions/latest?org_id=acme auth=Bearer good ct=null body=",
                    seen.get(), "get schema request");
            eq("json_schema", c.getRecordSchema(t, 9).schemaType(), "record schema");
            check(seen.get().startsWith("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/schemas/9?org_id=acme"),
                    "record schema request: " + seen.get());

            TentaBusException bad = expectFailure(() -> new TentaBusClient(base, "bad")
                    .publish(t, List.of(new BusRecord(null, b("x"))), false, null));
            eq(401, bad.httpStatus(), "bad key status");
            eq("invalid_api_key", bad.code(), "bad key code");
            TentaBusException missing = expectFailure(() -> c.consume(new Target("acme", "tentabus-0a1b2c3d", "missing"), "g", 0, -1));
            eq("bus_instance_not_found", missing.code(), "flat error mapped");
            eq(404, missing.httpStatus(), "flat error status");
            for (String[] row : new String[][] {{"paused", "409", "bus_group_paused"},
                    {"lost", "504", "bus_forward_outcome_unknown"}, {"busy", "503", "bus_not_leader"}}) {
                TentaBusException ce = expectFailure(() -> c.commit(
                        new Target("acme", "tentabus-0a1b2c3d", row[0]), "g", List.of(new PartitionOffset(0, 1))));
                eq(Integer.parseInt(row[1]), ce.httpStatus(), row[0] + " commit status");
                eq(row[2], ce.code(), row[0] + " commit code");
                eq(row[0].equals("busy") ? 1L : -1L, ce.retryAfterSeconds(), row[0] + " commit retry-after");
            }
            TentaBusException busy = expectFailure(() -> c.consume(new Target("acme", "tentabus-0a1b2c3d", "busy"), "g", 0, -1));
            eq(503, busy.httpStatus(), "503 status");
            eq(1L, busy.retryAfterSeconds(), "503 retry-after header");
            eq("bus_not_leader", busy.code(), "503 code");
        } finally {
            server.stop(0);
        }
        TentaBusException down = expectFailure(() -> new TentaBusClient("http://127.0.0.1:9", "k")
                .consume(new Target("acme", "tentabus-0a1b2c3d", "t1"), "g", 1, 0));
        eq(0, down.httpStatus(), "transport status");
        eq("client_transport", down.code(), "transport code");
    }

    private interface Call {
        void run();
    }

    private static TentaBusException expectFailure(Call call) {
        try {
            call.run();
        } catch (TentaBusException e) {
            return e;
        }
        check(false, "expected a TentaBusException");
        return TentaBusException.local("none", "none", null);
    }
}
