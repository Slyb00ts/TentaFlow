namespace TentaBus;

/// <summary>
/// When to repeat a request that the node answered with a retryable status.
/// 429 (rate limit) and 503 (no leader, too few replicas, partition unavailable) mean
/// nothing was done, so any request may be repeated. 504 means the outcome is unknown: only
/// a commit, which is idempotent, may be repeated. <c>bus_partially_published</c> is never
/// repeated, whatever its status: part of the publish is stored (see <see cref="PartialPublish"/>).
/// </summary>
public static class RetryPolicy
{
    public const int MaxRetries = 5;
    public const int DefaultWaitMs = 1000;
    public const int MaxWaitMs = 30000;

    /// <param name="status">HTTP status of the failed attempt.</param>
    /// <param name="code">error.code of the answer (may be null or empty).</param>
    /// <param name="retryAfterSeconds">Retry-After of the answer, -1 when absent.</param>
    /// <param name="attempt">Retries already made (0 for the first failure).</param>
    /// <param name="isCommit">The request is a commit (idempotent).</param>
    /// <returns>Milliseconds to wait before the next attempt, or -1 for no retry.</returns>
    public static int RetryDelayMs(int status, string? code, long retryAfterSeconds, int attempt, bool isCommit)
    {
        if (attempt >= MaxRetries) return -1;
        if (code == PartialPublish.Code) return -1;
        var retryable = status is 429 or 503 || (status == 504 && isCommit);
        if (!retryable) return -1;
        if (retryAfterSeconds < 0) return DefaultWaitMs;
        return (int)Math.Min(retryAfterSeconds * 1000L, MaxWaitMs);
    }

    /// <summary>
    /// The form of earlier releases, by the status alone: it cannot tell a partly stored
    /// publish (500, or 503 / 429 from an older node) from a plain refusal.
    /// </summary>
    [Obsolete("Pass the error code: RetryDelayMs(status, code, retryAfterSeconds, attempt, isCommit).")]
    public static int RetryDelayMs(int status, long retryAfterSeconds, int attempt, bool isCommit) =>
        RetryDelayMs(status, "", retryAfterSeconds, attempt, isCommit);
}
