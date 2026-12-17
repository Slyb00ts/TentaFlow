package tentabus;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * A publish that failed with 500 {@code bus_partially_published}: part of the
 * records are stored, so the call is never repeated whole. Read from the error
 * body: the cause (the step that failed) and the fate of each record sent.
 *
 * <p>Send the {@link Fate#NOT_STORED} records again only when
 * {@link Retry#delayMs} allows it for {@link #causeStatus()} and
 * {@link #cause()}. Sending an {@link Fate#UNCERTAIN} record again may store it
 * twice, and the topic's idempotency key does not cover it.
 */
public final class PartialPublish {
    /** The error code of a partly stored publish. */
    public static final String CODE = "bus_partially_published";

    /** What became of one record of the call. */
    public enum Fate {
        /** Its partition is in error.acked: never send it again. */
        STORED,
        /** No node stored it: it may be sent again. */
        NOT_STORED,
        /** Stored or not, unknown: left to the caller. */
        UNCERTAIN,
        /** Rejected by the topic schema and sent to the DLQ. */
        DIVERTED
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
     * read, or a placement that does not match {@code count}, makes every
     * record {@link Fate#UNCERTAIN}.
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
                Set<Long> acked = new HashSet<>();
                if (err.get("acked") instanceof List<?> list)
                    for (Object item : list)
                        if (item instanceof Map<?, ?> ack && ack.get("partition") instanceof Long p) acked.add(p);
                Set<Long> uncertain = new HashSet<>();
                if (err.get("uncertain") instanceof List<?> list)
                    for (Object item : list)
                        if (item instanceof Long p) uncertain.add(p);
                if (err.get("record_partitions") instanceof List<?> placed && placed.size() == count) {
                    for (int i = 0; i < count; i++) {
                        Object p = placed.get(i);
                        if (p == null) fates.set(i, Fate.DIVERTED);
                        else if (!(p instanceof Long partition)) fates.set(i, Fate.UNCERTAIN);
                        else if (acked.contains(partition)) fates.set(i, Fate.STORED);
                        else if (uncertain.contains(partition)) fates.set(i, Fate.UNCERTAIN);
                        else fates.set(i, Fate.NOT_STORED);
                    }
                }
            }
        } catch (IllegalArgumentException notJson) {
            // every record stays uncertain
        }
        return new PartialPublish(cause, causeStatus, fates);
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
