using System.Text.Json;

namespace TentaBus;

/// <summary>What became of one record of a publish that failed with 500 <c>bus_partially_published</c>.</summary>
public enum RecordFate
{
    /// <summary>Stored in the topic: never send it again.</summary>
    Stored,

    /// <summary>No node stored it: it may be sent again.</summary>
    NotStored,

    /// <summary>Stored or not, in the topic or its DLQ, unknown: left to the caller.</summary>
    Uncertain,

    /// <summary>Rejected by the topic schema and stored in its DLQ: never send it again.</summary>
    Diverted,

    /// <summary>
    /// Dropped by the topic's idempotency key: its key is stored, or an earlier record of the
    /// call carries it. Never send it again.
    /// </summary>
    Duplicate,
}

/// <summary>
/// A publish that failed with 500 <c>bus_partially_published</c>: part of the records are
/// stored, in the topic or in its dead-letter topic, so the call is never repeated whole. Read
/// from the error body: the cause (the step that failed) and the state the node gives each
/// record sent (<c>error.record_states</c>). Send the <see cref="RecordFate.NotStored"/>
/// records again only when <see cref="RetryPolicy.RetryDelayMs(int, string?, long, int, bool)"/>
/// allows it for <see cref="CauseStatus"/> and <see cref="Cause"/>. Never send a
/// <see cref="RecordFate.Diverted"/> record again: its copy is in the DLQ. Never send a
/// <see cref="RecordFate.Duplicate"/> record again: a partition leader whose dedup store lacks
/// its key may store it a second time (an earlier record of the call with the same key has its
/// own fate). Sending a <see cref="RecordFate.Uncertain"/> record again may store it twice, and
/// the topic's idempotency key does not cover it.
/// </summary>
public sealed class PartialPublish
{
    /// <summary>The error code of a partly stored publish.</summary>
    public const string Code = "bus_partially_published";

    /// <summary>error.cause: the code of the step that failed; empty when absent.</summary>
    public string Cause { get; }

    /// <summary>error.cause_status: the status of the step that failed (429, 503, 504, 500...); 0 when absent.</summary>
    public int CauseStatus { get; }

    /// <summary>One fate per record of the call, in the order sent.</summary>
    public IReadOnlyList<RecordFate> Fates { get; }

    private PartialPublish(string cause, int causeStatus, IReadOnlyList<RecordFate> fates)
    {
        Cause = cause;
        CauseStatus = causeStatus;
        Fates = fates;
    }

    /// <summary>
    /// The fates of the <paramref name="count"/> records a publish sent, when <paramref name="e"/>
    /// is a partly stored publish; null for any other error. A body that cannot be read, or
    /// states that do not match <paramref name="count"/>, make every record uncertain.
    /// </summary>
    public static PartialPublish? From(TentaBusException e, int count)
    {
        if (e.Code != Code) return null;
        var cause = "";
        var causeStatus = 0;
        var fates = Enumerable.Repeat(RecordFate.Uncertain, count).ToArray();
        try
        {
            using var doc = JsonDocument.Parse(e.Body);
            if (doc.RootElement.ValueKind == JsonValueKind.Object &&
                doc.RootElement.TryGetProperty("error", out var error) && error.ValueKind == JsonValueKind.Object)
            {
                if (error.TryGetProperty("cause", out var c) && c.ValueKind == JsonValueKind.String)
                    cause = c.GetString() ?? "";
                if (error.TryGetProperty("cause_status", out var s) && s.TryGetInt32(out var status))
                    causeStatus = status;
                if (error.TryGetProperty("record_states", out var states) &&
                    states.ValueKind == JsonValueKind.Array && states.GetArrayLength() == count)
                {
                    var i = 0;
                    foreach (var state in states.EnumerateArray())
                    {
                        fates[i++] = state.ValueKind != JsonValueKind.String ? RecordFate.Uncertain
                            : state.GetString() switch
                            {
                                "stored" => RecordFate.Stored,
                                "not_stored" => RecordFate.NotStored,
                                "dlq" => RecordFate.Diverted,
                                "duplicate" => RecordFate.Duplicate,
                                _ => RecordFate.Uncertain,
                            };
                    }
                }
            }
        }
        catch (JsonException)
        {
            // every record stays uncertain
        }

        return new PartialPublish(cause, causeStatus, fates);
    }
}
