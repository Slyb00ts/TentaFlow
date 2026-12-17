package tentabus;

/**
 * When and how long to wait before repeating a request that the node refused
 * with a transient status. Pure, so callers (and tests) can use it directly.
 *
 * <ul>
 *   <li>429 (rate limit) and 503 (no leader, too few replicas, partition
 *       unavailable, cluster upgrade): nothing was done, repeat after the
 *       node's {@code Retry-After} (1 s when absent).</li>
 *   <li>504 only for a commit: its outcome is unknown, but a commit is
 *       idempotent, so repeating the same body is safe. For a publish or a read
 *       a 504 is not retried here.</li>
 *   <li>Everything else (400, 403, 404, 409, local failures) is final, and so
 *       is {@code bus_partially_published} whatever its status: part of the
 *       publish is stored, see {@link PartialPublish}.</li>
 * </ul>
 */
public final class Retry {
    /** Retries after the first attempt. */
    public static final int MAX_RETRIES = 5;
    /** One wait is capped at this many milliseconds. */
    public static final long MAX_WAIT_MS = 30_000;
    /** Wait when the answer carries no Retry-After. */
    public static final long DEFAULT_WAIT_MS = 1_000;

    private Retry() { }

    /**
     * @param status        HTTP status of the refused attempt (0 for a local failure)
     * @param code          error.code of the answer (may be null or empty)
     * @param retryAfterSeconds the Retry-After header, -1 when absent
     * @param retriesDone   retries already made (0 for the first refusal)
     * @param isCommit      true for the idempotent commit call
     * @return milliseconds to wait before the next attempt, or -1 for "do not retry"
     */
    public static long delayMs(int status, String code, long retryAfterSeconds, int retriesDone, boolean isCommit) {
        if (retriesDone >= MAX_RETRIES) return -1;
        if (PartialPublish.CODE.equals(code)) return -1;
        boolean transientStatus = status == 429 || status == 503 || (isCommit && status == 504);
        if (!transientStatus) return -1;
        if (retryAfterSeconds < 0) return DEFAULT_WAIT_MS;
        return Math.min(MAX_WAIT_MS, retryAfterSeconds >= MAX_WAIT_MS / 1000 ? MAX_WAIT_MS : retryAfterSeconds * 1000);
    }

    /**
     * The form of earlier releases, by the status alone: it cannot tell a
     * partly stored publish (500, or 503 / 429 from an older node) from a plain
     * refusal.
     *
     * @deprecated pass the error code: {@link #delayMs(int, String, long, int, boolean)}
     */
    @Deprecated
    public static long delayMs(int status, long retryAfterSeconds, int retriesDone, boolean isCommit) {
        return delayMs(status, "", retryAfterSeconds, retriesDone, isCommit);
    }
}
