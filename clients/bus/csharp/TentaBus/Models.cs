namespace TentaBus;

/// <summary>Where a call goes; an empty InstanceId selects the deprecated path without an instance.</summary>
public sealed record Target(string OrgId, string? InstanceId, string Topic);

/// <summary>How a consume treats the offsets of the records it returns.</summary>
public enum CommitMode
{
    /// <summary>Nothing is committed by the read; call CommitAsync (at-least-once).</summary>
    Manual,

    /// <summary>The server commits before it answers (at-most-once).</summary>
    Auto,
}

/// <summary>A partition and the next offset to read (also the commit reply entry).</summary>
public sealed record CommittedOffset(int Partition, long Offset);

public sealed record BusHeader(string Name, byte[] Value);

/// <summary>One record to publish; Key may be null.</summary>
public sealed record BusRecord(byte[]? Key, byte[] Payload, IReadOnlyList<BusHeader>? Headers = null);

public sealed record PublishResult(long Published, long SchemaRejected, long SchemaDropped, string? CorrelationId);

public sealed record ConsumedRecord(string Topic, int Partition, long Offset, long TimestampMs,
    byte[]? Key, IReadOnlyList<BusHeader> Headers, byte[] Payload, long SchemaId);

public sealed record RecordSchema(string Subject, string SchemaType, long Version, long SchemaId,
    bool Derived, string Schema);

public sealed record RegisterResult(int HttpStatus, string Subject, long Version, long SchemaRefId, bool Deduplicated);

public sealed record SchemaVersion(string Subject, long Version, long SchemaRefId, string ContentHash,
    long CreatedAtMs, string SchemaText);
