package tentabus;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * A publish that failed with 500 {@code bus_partially_published}: part of the
 * records are stored, in the topic or in its dead-letter topic, so the call is
 * never repeated whole. Read from the error body: the cause (the step that
 * failed) and the state the node gives each record sent
 * ({@code error.record_states}).
 *
 * <p>Send the {@link Fate#NOT_STORED} records again only when
 * {@link Retry#delayMs} allows it for {@link #causeStatus()} and
 * {@link #cause()}. Never send a {@link Fate#DIVERTED} record again: its copy
 * is in the DLQ. Never send a {@link Fate#DUPLICATE} record again: a partition
 * leader whose dedup store lacks its key may store it a second time (an earlier
 * record of the call with the same key has its own fate). Sending an
 * {@link Fate#UNCERTAIN} record again may store it twice, and the topic's
 * idempotency key does not cover it.
 */
public final class PartialPublish {
    /** The error code of a partly stored publish. */
    public static final String CODE = "bus_partially_published";

    /** What became of one record of the call. */
    public enum Fate {
        /** Stored in the topic: never send it again. */
        STORED,
        /** No node stored it: it may be sent again. */
        NOT_STORED,
        /** Stored or not, in the topic or its DLQ, unknown: left to the caller. */
        UNCERTAIN,
        /** Rejected by the topic schema and stored in its DLQ: never send it again. */
        DIVERTED,
        /**
         * Dropped by the topic's idempotency key: its key is stored, or an earlier
         * record of the call carries it. Never send it again.
         */
        DUPLICATE
    }

    private final String cause;
    private final int causeStatus;
    private final List<Fate> fates;

    private PartialPublish(String cause, int causeStatus, List<Fate> fates) {
        this.cause = cause;
        this.causeStatus = causeStatus;
        this.fates = Collections.unmodifiableList(fates);
    }

    /**
     * The fates of the {@code count} records a publish sent, when {@code e} is a
     * partly stored publish; null for any other error. A body that cannot be
     * read, or states that do not match {@code count}, make every record
     * {@link Fate#UNCERTAIN}.
     */
    public static PartialPublish of(TentaBusException e, int count) {
        if (e == null || !CODE.equals(e.code())) return null;
        String cause = "";
        int causeStatus = 0;
        List<Fate> fates = new ArrayList<>(Collections.nCopies(count, Fate.UNCERTAIN));
        try {
            Object root = Json.parse(e.body() == null ? "" : e.body());
            if (root instanceof Map<?, ?> m && m.get("error") instanceof Map<?, ?> err) {
                if (err.get("cause") instanceof String s) cause = s;
                if (err.get("cause_status") instanceof Long l && l >= 0 && l < 1000) causeStatus = (int) (long) l;
                if (err.get("record_states") instanceof List<?> states && states.size() == count) {
                    for (int i = 0; i < count; i++) fates.set(i, fate(states.get(i)));
                }
            }
        } catch (IllegalArgumentException notJson) {
            // every record stays uncertain
        }
        return new PartialPublish(cause, causeStatus, fates);
    }

    private static Fate fate(Object state) {
        if ("stored".equals(state)) return Fate.STORED;
        if ("not_stored".equals(state)) return Fate.NOT_STORED;
        if ("dlq".equals(state)) return Fate.DIVERTED;
        if ("duplicate".equals(state)) return Fate.DUPLICATE;
        return Fate.UNCERTAIN;
    }

    /** error.cause: the code of the step that failed; empty when absent. */
    public String cause() {
        return cause;
    }

    /** error.cause_status: the status of the step that failed (429, 503, 504, 500...); 0 when absent. */
    public int causeStatus() {
        return causeStatus;
    }

    /** One fate per record of the call, in the order sent. */
    public List<Fate> fates() {
        return fates;
    }
}
