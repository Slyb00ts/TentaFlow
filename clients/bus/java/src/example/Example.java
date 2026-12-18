package example;

import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import java.util.function.Supplier;

import tentabus.Models.*;
import tentabus.PartialPublish;
import tentabus.Retry;
import tentabus.TentaBusClient;
import tentabus.TentaBusException;
import tentabus.TlsOptions;

/**
 * Runnable TentaBus Java example, also a driver for run-interop.sh. Same
 * commands, environment and output lines as ../c/example.c. Environment:
 * TENTABUS_URL, TENTABUS_KEY, TENTABUS_ORG, TENTABUS_INSTANCE, TENTABUS_TOPIC;
 * optional TENTABUS_GROUP (general keys: "k:&lt;key uid&gt;[.name]"), TENTABUS_CREATE and
 * TENTABUS_COMMIT (manual, the default, or auto; also --commit on consume);
 * for https nodes with a self-signed certificate TENTABUS_CA_FILE (PEM) or,
 * for development only, TENTABUS_INSECURE=1.
 * 429 and 503 (and 504 of a commit) are repeated after Retry-After, up to
 * {@link Retry#MAX_RETRIES} times. A publish that failed with 500
 * bus_partially_published is never repeated whole: only the records no node
 * stored are sent again, and records of uncertain partitions are left to the caller.
 */
public final class Example {
    private static final String LANG = "java";
    // zażółć \"q\" \\ end  (the backslashes are part of the JSON text)
    private static final String TEXT = "zażółć \\\"q\\\" \\\\ end";

    private static String env(String name, String def) {
        String v = System.getenv(name);
        if (v != null && !v.isEmpty()) return v;
        if (def != null) return def;
        System.err.println("missing environment variable " + name);
        System.exit(64);
        return null;
    }

    private static String b64(String s) {
        return Base64.getEncoder().encodeToString(s.getBytes(StandardCharsets.UTF_8));
    }

    /** Runs one request, repeating it while {@link Retry#delayMs} says so; the last error is rethrown. */
    private static <T> T withRetry(boolean isCommit, Supplier<T> call) {
        for (int done = 0; ; done++) {
            try {
                return call.get();
            } catch (TentaBusException e) {
                long wait = Retry.delayMs(e.httpStatus(), e.code(), e.retryAfterSeconds(), done, isCommit);
                if (wait < 0) throw e;
                System.err.println("RETRY status=" + e.httpStatus() + " wait_ms=" + wait);
                try {
                    Thread.sleep(wait);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    throw e;
                }
            }
        }
    }

    private static void printError(TentaBusException e) {
        System.out.println("ERROR status=" + e.httpStatus() + " code=" + e.code() + " message="
                + e.errorMessage() + " retry_after=" + e.retryAfterSeconds());
    }

    private static int publish(TentaBusClient c, Target t, String tag, int count) {
        List<BusRecord> recs = new ArrayList<>();
        for (int i = 1; i <= count; i++) {
            String payload = "{\"tag\":\"" + tag + "\",\"lang\":\"" + LANG + "\",\"seq\":" + i
                    + ",\"text\":\"" + TEXT + "\"}";
            recs.add(new BusRecord((LANG + "-" + i).getBytes(StandardCharsets.UTF_8),
                    List.of(new Header("lang", LANG.getBytes(StandardCharsets.UTF_8))),
                    payload.getBytes(StandardCharsets.UTF_8)));
        }
        // 429/503 repeat the call. A 500 bus_partially_published is never repeated
        // whole: stored records, records sent to the topic's DLQ and records the
        // topic's idempotency key dropped as duplicates (another partition
        // leader may not know their key) are not sent again; only the records
        // no node stored are, when the cause allows a
        // retry. Uncertain records are not sent again: they may or may not be
        // stored, sending them again may store them twice (the topic's
        // idempotency key does not cover them), so they are left to the caller.
        boolean create = System.getenv("TENTABUS_CREATE") != null;
        List<BusRecord> pending = recs;
        long stored = 0;
        int uncertain = 0;
        int diverted = 0;
        int duplicates = 0;
        for (int done = 0; ; done++) {
            long wait;
            try {
                stored += c.publish(t, pending, create, null).published();
                break;
            } catch (TentaBusException e) {
                PartialPublish partial = PartialPublish.of(e, pending.size());
                if (partial == null) {
                    wait = Retry.delayMs(e.httpStatus(), e.code(), e.retryAfterSeconds(), done, false);
                } else {
                    List<BusRecord> resend = new ArrayList<>();
                    for (int i = 0; i < pending.size(); i++) {
                        switch (partial.fates().get(i)) {
                            case STORED -> stored++;
                            case UNCERTAIN -> uncertain++;
                            case NOT_STORED -> resend.add(pending.get(i));
                            case DIVERTED -> diverted++;
                            case DUPLICATE -> duplicates++;
                        }
                    }
                    System.err.println("PARTIAL stored=" + stored + " resend=" + resend.size() + " dlq="
                            + diverted + " duplicate=" + duplicates + " uncertain=" + uncertain
                            + " cause=" + partial.cause());
                    pending = resend;
                    if (pending.isEmpty()) break;
                    wait = Retry.delayMs(partial.causeStatus(), partial.cause(), -1, done, false);
                }
                if (wait < 0) {
                    printError(e);
                    return 1;
                }
                System.err.println("RETRY status=" + (partial == null ? e.httpStatus() : partial.causeStatus())
                        + " wait_ms=" + wait);
                try {
                    Thread.sleep(wait);
                } catch (InterruptedException ie) {
                    Thread.currentThread().interrupt();
                    printError(e);
                    return 1;
                }
            }
        }
        System.out.println("PUBLISHED " + stored);
        if (diverted > 0) System.out.println("DLQ " + diverted);
        if (duplicates > 0) System.out.println("DUPLICATE " + duplicates);
        if (uncertain > 0) { // the caller decides: check them, or send them again and accept duplicates
            System.out.println("UNCERTAIN " + uncertain);
            return 5;
        }
        return 0;
    }

    private static String offsetsLine(List<PartitionOffset> offsets) {
        StringBuilder b = new StringBuilder("COMMITTED ");
        for (int i = 0; i < offsets.size(); i++) {
            if (i > 0) b.append(',');
            b.append(offsets.get(i).partition()).append('=').append(offsets.get(i).offset());
        }
        return b.toString();
    }

    /** Three polls of a manual group: two without a commit, commit, then a third. */
    private static int reread(TentaBusClient c, Target t, String group, int waitMs) {
        try {
            List<ConsumedRecord> first = withRetry(false, () -> c.consume(t, group, 100, waitMs, CommitMode.MANUAL));
            List<ConsumedRecord> second = withRetry(false, () -> c.consume(t, group, 100, waitMs, CommitMode.MANUAL));
            System.out.println("READ1 " + first.size());
            System.out.println("READ2 " + second.size());
            if (first.isEmpty()) {
                System.out.println("ERROR status=0 code=client_empty message=nothing to reread retry_after=-1");
                return 3;
            }
            List<String> a = new ArrayList<>(), b = new ArrayList<>();
            first.forEach(r -> a.add(r.partition() + ":" + r.offset()));
            second.forEach(r -> b.add(r.partition() + ":" + r.offset()));
            System.out.println("SAME " + (a.equals(b) ? 1 : 0));
            System.out.println(offsetsLine(withRetry(true, () -> c.commitRecords(t, group, first))));
            List<ConsumedRecord> third = withRetry(false, () -> c.consume(t, group, 100, waitMs, CommitMode.MANUAL));
            int overlap = 0;
            for (ConsumedRecord r : third) if (a.contains(r.partition() + ":" + r.offset())) overlap++;
            System.out.println("READ3 " + third.size());
            System.out.println("OVERLAP " + overlap);
            return 0;
        } catch (TentaBusException e) {
            printError(e);
            return 1;
        }
    }

    private static int consume(TentaBusClient c, Target t, String group, String tag, int expect, int timeoutS,
                               CommitMode mode) {
        String needle = "\"tag\":\"" + tag + "\"";
        int found = 0;
        long deadline = System.nanoTime() + Duration.ofSeconds(timeoutS).toNanos();
        try {
            while (found < expect && System.nanoTime() < deadline) {
                List<ConsumedRecord> batch = withRetry(false, () -> c.consume(t, group, 100, 2000, mode));
                for (ConsumedRecord r : batch) {
                    String payload = new String(r.payload(), StandardCharsets.UTF_8);
                    if (!payload.contains(needle)) continue;
                    String hdr = "";
                    for (Header h : r.headers()) {
                        if (h.name().equals("lang")) hdr = new String(h.value(), StandardCharsets.UTF_8);
                    }
                    String key = r.key() == null ? "" : new String(r.key(), StandardCharsets.UTF_8);
                    System.out.println("REC key=" + key + " hdr=" + hdr + " payload_b64="
                            + Base64.getEncoder().encodeToString(r.payload()));
                    found++;
                }
                if (mode == CommitMode.MANUAL && !batch.isEmpty()) {
                    System.out.println(offsetsLine(withRetry(true, () -> c.commitRecords(t, group, batch))));
                }
            }
        } catch (TentaBusException e) {
            printError(e);
            return 1;
        }
        System.out.println("COUNT " + found);
        return found >= expect ? 0 : 3;
    }

    private static TlsOptions tlsFromEnvironment() {
        TlsOptions tls = TlsOptions.fromEnvironment(System.getenv("TENTABUS_CA_FILE"), System.getenv("TENTABUS_INSECURE"));
        if (tls.isInsecure()) {
            System.err.println("WARNING: TENTABUS_INSECURE=1 disables TLS certificate checks (development only)");
        }
        return tls;
    }

    private static int badKey(String url, Target t, TlsOptions tls) {
        TentaBusClient c = new TentaBusClient(url, "tfk_invalid_key_for_interop_test", tls);
        try {
            c.publish(t, List.of(new BusRecord(null, new byte[] {'x'})), false, null);
        } catch (TentaBusException e) {
            if (e.httpStatus() == 401 || e.httpStatus() == 403) {
                printError(e);
                return 0;
            }
        }
        System.out.println("UNEXPECTED");
        return 2;
    }

    private static CommitMode parseMode(String s) {
        if (s.equals("manual")) return CommitMode.MANUAL;
        if (s.equals("auto")) return CommitMode.AUTO;
        System.err.println("commit mode must be manual or auto");
        System.exit(64);
        return null;
    }

    public static void main(String[] args) {
        String url = env("TENTABUS_URL", null), key = env("TENTABUS_KEY", null);
        Target t = new Target(env("TENTABUS_ORG", null), env("TENTABUS_INSTANCE", ""), env("TENTABUS_TOPIC", null));
        String cmd = args.length > 0 ? args[0] : "demo";
        TlsOptions tls = tlsFromEnvironment();
        TentaBusClient c;
        try {
            if (cmd.equals("badkey")) System.exit(badKey(url, t, tls));
            c = new TentaBusClient(url, key, tls);
        } catch (TentaBusException e) {
            printError(e);
            System.exit(1);
            return;
        }
        int rc;
        try {
            switch (cmd) {
                case "publish", "consume", "demo", "reread" -> {
                    String tag = "demo", group = env("TENTABUS_GROUP", "example");
                    CommitMode mode = parseMode(env("TENTABUS_COMMIT", "manual"));
                    int n = 3, timeout = 30, waitMs = 500;
                    for (int i = 1; i + 1 < args.length; i += 2) {
                        switch (args[i]) {
                            case "--tag" -> tag = args[i + 1];
                            case "--count", "--expect" -> n = Integer.parseInt(args[i + 1]);
                            case "--group" -> group = args[i + 1];
                            case "--timeout" -> timeout = Integer.parseInt(args[i + 1]);
                            case "--wait-ms" -> waitMs = Integer.parseInt(args[i + 1]);
                            case "--commit" -> mode = parseMode(args[i + 1]);
                            default -> { }
                        }
                    }
                    if (cmd.equals("publish")) rc = publish(c, t, tag, n);
                    else if (cmd.equals("consume")) rc = consume(c, t, group, tag, n, timeout, mode);
                    else if (cmd.equals("reread")) rc = reread(c, t, group, waitMs);
                    else {
                        rc = publish(c, t, tag, 3);
                        if (rc == 0) rc = consume(c, t, group, tag, 3, timeout, mode);
                    }
                }
                case "record-schema" -> {
                    RecordSchema s = c.getRecordSchema(t, Long.parseLong(args[1]));
                    System.out.println("RECSCHEMA subject=" + s.subject() + " type=" + s.schemaType()
                            + " version=" + s.version() + " id=" + s.schemaId() + " derived=" + (s.derived() ? 1 : 0));
                    System.out.println("TEXT_B64 " + b64(s.schema()));
                    rc = 0;
                }
                case "schema-register" -> {
                    RegisterResult r = c.registerSchema(t.orgId(), t.instanceId(), args[1], args[2], args[3],
                            args.length > 4 ? args[4] : null);
                    System.out.println("REGISTERED subject=" + r.subject() + " version=" + r.version()
                            + " ref_id=" + r.schemaRefId() + " dedup=" + (r.deduplicated() ? 1 : 0)
                            + " status=" + r.httpStatus());
                    rc = 0;
                }
                case "schema-get" -> {
                    SchemaVersion s = c.getSchema(t.orgId(), t.instanceId(), args[1], args.length > 2 ? args[2] : "latest");
                    System.out.println("SCHEMA subject=" + s.subject() + " version=" + s.version()
                            + " ref_id=" + s.schemaRefId());
                    System.out.println("TEXT_B64 " + b64(s.schemaText()));
                    rc = 0;
                }
                default -> {
                    System.err.println("unknown command '" + cmd + "'");
                    rc = 64;
                }
            }
        } catch (TentaBusException e) {
            printError(e);
            rc = 1;
        }
        System.exit(rc);
    }
}
