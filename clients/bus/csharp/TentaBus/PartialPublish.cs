using System.Text.Json;

namespace TentaBus;

/// <summary>What became of one record of a publish that failed with 500 <c>bus_partially_published</c>.</summary>
public enum RecordFate
{
    /// <summary>Its partition is in error.acked: never send it again.</summary>
    Stored,

    /// <summary>No node stored it: it may be sent again.</summary>
    NotStored,

    /// <summary>Stored or not, unknown: left to the caller.</summary>
    Uncertain,

    /// <summary>Rejected by the topic schema and sent to the DLQ.</summary>
    Diverted,
}

/// <summary>
/// A publish that failed with 500 <c>bus_partially_published</c>: part of the records are
/// stored, so the call is never repeated whole. Read from the error body: the cause (the
/// step that failed) and the fate of each record sent. Send the <see cref="RecordFate.NotStored"/>
/// records again only when <see cref="RetryPolicy.RetryDelayMs"/> allows it for
/// <see cref="CauseStatus"/> and <see cref="Cause"/>. Sending a <see cref="RecordFate.Uncertain"/>
/// record again may store it twice, and the topic's idempotency key does not cover it.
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
    /// is a partly stored publish; null for any other error. A body that cannot be read, or a
    /// placement that does not match <paramref name="count"/>, makes every record uncertain.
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
                var acked = Partitions(error, "acked", "partition");
                var uncertain = Partitions(error, "uncertain", null);
                if (error.TryGetProperty("record_partitions", out var placed) &&
                    placed.ValueKind == JsonValueKind.Array && placed.GetArrayLength() == count)
                {
                    var i = 0;
                    foreach (var p in placed.EnumerateArray())
                    {
                        fates[i++] = p.ValueKind == JsonValueKind.Null ? RecordFate.Diverted
                            : !p.TryGetInt64(out var partition) ? RecordFate.Uncertain
                            : acked.Contains(partition) ? RecordFate.Stored
                            : uncertain.Contains(partition) ? RecordFate.Uncertain
                            : RecordFate.NotStored;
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

    private static HashSet<long> Partitions(JsonElement error, string name, string? field)
    {
        var set = new HashSet<long>();
        if (!error.TryGetProperty(name, out var list) || list.ValueKind != JsonValueKind.Array) return set;
        foreach (var item in list.EnumerateArray())
        {
            var value = item;
            if (field is not null && (item.ValueKind != JsonValueKind.Object || !item.TryGetProperty(field, out value)))
                continue;
            if (value.ValueKind == JsonValueKind.Number && value.TryGetInt64(out var p)) set.Add(p);
        }

        return set;
    }
}
