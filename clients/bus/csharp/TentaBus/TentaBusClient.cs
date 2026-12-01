using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;

namespace TentaBus;

/// <summary>
/// Thin client for the TentaBus REST API (/v1/bus), BCL only. Publish is NDJSON;
/// consume is a stateless long-poll. With <see cref="CommitMode.Manual"/> (the
/// default here) nothing is committed by the read and the caller commits what it
/// processed with <see cref="CommitAsync"/> (at-least-once); with
/// <see cref="CommitMode.Auto"/> the server commits before it answers
/// (at-most-once: a reply that never arrives loses those records for the group).
/// Failures throw <see cref="TentaBusException"/>.
/// </summary>
public sealed class TentaBusClient : IDisposable
{
    private readonly string _baseUrl;
    private readonly string _apiKey;
    private readonly HttpClient _http;

    /// <param name="handler">Optional transport, mainly for tests.</param>
    public TentaBusClient(string baseUrl, string apiKey, HttpMessageHandler? handler = null)
    {
        _baseUrl = baseUrl.TrimEnd('/');
        _apiKey = apiKey;
        _http = handler is null ? new HttpClient() : new HttpClient(handler);
        _http.Timeout = TimeSpan.FromSeconds(30);
    }

    /// <summary>
    /// A client for an HTTPS node: <paramref name="tls"/> names the CA file to trust (nodes
    /// usually serve a self-signed certificate) or, for development only, turns verification off.
    /// </summary>
    public TentaBusClient(string baseUrl, string apiKey, TlsOptions tls)
        : this(baseUrl, apiKey, (tls ?? throw new ArgumentNullException(nameof(tls))).CreateHandler())
    {
    }

    public TimeSpan Timeout
    {
        get => _http.Timeout;
        set => _http.Timeout = value;
    }

    public void Dispose() => _http.Dispose();

    /// <summary>POST .../records: 1..1000 records. correlationId may be null.</summary>
    public async Task<PublishResult> PublishAsync(Target target, IReadOnlyList<BusRecord> records,
        bool createIfMissing = false, string? correlationId = null, CancellationToken ct = default)
    {
        var request = NewRequest(HttpMethod.Post,
            RecordsUrl(_baseUrl, target, createIfMissing ? "create_if_missing=true" : null));
        request.Content = new StringContent(BuildPublishBody(records), new UTF8Encoding(false), "application/x-ndjson");
        if (correlationId is not null) request.Headers.Add("X-Correlation-Id", correlationId);
        return ParsePublishResult((await SendAsync(request, ct)).Body);
    }

    /// <summary>
    /// One long-poll read. maxRecords &lt;= 0 and waitMs &lt; 0 mean "server default" (100, 5000).
    /// The query always states <paramref name="commit"/>; the client timeout must exceed
    /// waitMs plus about 5 s (cluster forwarding margin).
    /// </summary>
    public async Task<IReadOnlyList<ConsumedRecord>> ConsumeAsync(Target target, string group,
        int maxRecords = 0, int waitMs = -1, CommitMode commit = CommitMode.Manual, CancellationToken ct = default)
    {
        var query = new StringBuilder("group=").Append(Encode(group));
        if (maxRecords > 0) query.Append("&max_records=").Append(maxRecords);
        if (waitMs >= 0) query.Append("&wait_ms=").Append(waitMs);
        query.Append("&commit=").Append(commit == CommitMode.Manual ? "manual" : "auto");
        var request = NewRequest(HttpMethod.Get, RecordsUrl(_baseUrl, target, query.ToString()));
        return ParseConsumeResult((await SendAsync(request, ct)).Body);
    }

    /// <summary>
    /// POST .../commit: commits NEXT offsets (last processed + 1) of 1..1024 partitions, each once.
    /// Idempotent: a stale or repeated commit changes nothing and the reply shows the real offsets,
    /// so it may be repeated with the same body after a 503 or 504. Returns the group's committed
    /// offset per named partition after the call.
    /// </summary>
    public async Task<IReadOnlyList<CommittedOffset>> CommitAsync(Target target, string group,
        IReadOnlyList<CommittedOffset> offsets, CancellationToken ct = default)
    {
        var request = NewRequest(HttpMethod.Post,
            CommitUrl(_baseUrl, target, "group=" + Encode(group)));
        request.Content = new StringContent(BuildCommitBody(offsets), new UTF8Encoding(false), "application/json");
        return ParseCommitResult((await SendAsync(request, ct)).Body);
    }

    /// <summary>Commits exactly what <paramref name="records"/> contained (see <see cref="OffsetsToCommit"/>).</summary>
    public Task<IReadOnlyList<CommittedOffset>> CommitRecordsAsync(Target target, string group,
        IReadOnlyList<ConsumedRecord> records, CancellationToken ct = default) =>
        CommitAsync(target, group, OffsetsToCommit(records), ct);

    /// <summary>The offsets that commit a batch: max(offset)+1 per partition, ordered by partition.</summary>
    public static IReadOnlyList<CommittedOffset> OffsetsToCommit(IEnumerable<ConsumedRecord> records) =>
        records.GroupBy(r => r.Partition)
            .OrderBy(g => g.Key)
            .Select(g => new CommittedOffset(g.Key, g.Max(r => r.Offset) + 1))
            .ToList();

    /// <summary>GET .../topics/{topic}/schemas/{schema_id}; the target's InstanceId is required.</summary>
    public async Task<RecordSchema> GetRecordSchemaAsync(Target target, uint schemaId, CancellationToken ct = default)
    {
        var url = InstanceUrl(target.InstanceId, target.OrgId, $"/topics/{Encode(target.Topic)}/schemas/{schemaId}");
        using var doc = ParseObject((await SendAsync(NewRequest(HttpMethod.Get, url), ct)).Body);
        var r = doc.RootElement;
        return new RecordSchema(Str(r, "subject"), Str(r, "schema_type"), Num(r, "version"),
            Num(r, "schema_id"), Bool(r, "derived"), Str(r, "schema"));
    }

    /// <summary>POST .../schemas/subjects/{subject}/versions; compatibility may be null.</summary>
    public async Task<RegisterResult> RegisterSchemaAsync(string orgId, string instanceId, string subject,
        string schemaType, string schemaText, string? compatibility = null, CancellationToken ct = default)
    {
        var request = NewRequest(HttpMethod.Post,
            InstanceUrl(instanceId, orgId, $"/schemas/subjects/{Encode(subject)}/versions"));
        request.Content = new StringContent(BuildRegisterBody(schemaType, schemaText, compatibility),
            new UTF8Encoding(false), "application/json");
        var (status, body) = await SendAsync(request, ct);
        using var doc = ParseObject(body);
        var r = doc.RootElement;
        return new RegisterResult(status, Str(r, "subject"), Num(r, "version"), Num(r, "schema_ref_id"),
            Bool(r, "deduplicated"));
    }

    /// <summary>GET .../schemas/subjects/{subject}/versions/{version}; version is "latest" or a number.</summary>
    public async Task<SchemaVersion> GetSchemaAsync(string orgId, string instanceId, string subject,
        string version = "latest", CancellationToken ct = default)
    {
        var url = InstanceUrl(instanceId, orgId, $"/schemas/subjects/{Encode(subject)}/versions/{Encode(version)}");
        using var doc = ParseObject((await SendAsync(NewRequest(HttpMethod.Get, url), ct)).Body);
        var r = doc.RootElement;
        return new SchemaVersion(Str(r, "subject"), Num(r, "version"), Num(r, "schema_ref_id"),
            Str(r, "content_hash"), Num(r, "created_at_ms"), Str(r, "schema_text"));
    }

    // ---- transport -----------------------------------------------------------

    private HttpRequestMessage NewRequest(HttpMethod method, string url)
    {
        var request = new HttpRequestMessage(method, url);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", _apiKey);
        request.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
        return request;
    }

    private async Task<(int Status, string Body)> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        HttpResponseMessage response;
        try
        {
            response = await _http.SendAsync(request, ct);
        }
        catch (HttpRequestException e)
        {
            throw TentaBusException.Local("client_transport", e.Message, e);
        }
        catch (TaskCanceledException e) when (!ct.IsCancellationRequested)
        {
            throw TentaBusException.Local("client_transport", "request timed out", e);
        }

        using (response)
        {
            var body = await response.Content.ReadAsStringAsync(ct);
            var status = (int)response.StatusCode;
            if (status is < 200 or > 299)
            {
                string? retryAfter = response.Headers.TryGetValues("Retry-After", out var values)
                    ? values.FirstOrDefault()
                    : null;
                throw TentaBusException.FromResponse(status, body, retryAfter);
            }

            return (status, body);
        }
    }

    // ---- pure helpers (internal for tests) -----------------------------------

    /// <summary>Percent-encodes everything except RFC 3986 unreserved characters.</summary>
    internal static string Encode(string text)
    {
        var b = new StringBuilder();
        foreach (var c in Encoding.UTF8.GetBytes(text))
        {
            if (c is >= (byte)'A' and <= (byte)'Z' or >= (byte)'a' and <= (byte)'z' or >= (byte)'0' and <= (byte)'9'
                or (byte)'-' or (byte)'.' or (byte)'_' or (byte)'~')
                b.Append((char)c);
            else
                b.Append('%').Append(c.ToString("X2"));
        }

        return b.ToString();
    }

    internal static string RecordsUrl(string baseUrl, Target t, string? query)
    {
        var b = new StringBuilder(baseUrl).Append("/v1/bus/");
        if (!string.IsNullOrEmpty(t.InstanceId)) b.Append("instances/").Append(Encode(t.InstanceId)).Append('/');
        b.Append("topics/").Append(Encode(t.Topic)).Append("/records?org_id=").Append(Encode(t.OrgId));
        if (!string.IsNullOrEmpty(query)) b.Append('&').Append(query);
        return b.ToString();
    }

    internal static string CommitUrl(string baseUrl, Target t, string? query)
    {
        var b = new StringBuilder(baseUrl).Append("/v1/bus/");
        if (!string.IsNullOrEmpty(t.InstanceId)) b.Append("instances/").Append(Encode(t.InstanceId)).Append('/');
        b.Append("topics/").Append(Encode(t.Topic)).Append("/commit?org_id=").Append(Encode(t.OrgId));
        if (!string.IsNullOrEmpty(query)) b.Append('&').Append(query);
        return b.ToString();
    }

    internal static string BuildCommitBody(IReadOnlyList<CommittedOffset> offsets)
    {
        if (offsets.Count is 0 or > 1024)
            throw new ArgumentException("a commit names 1..1024 partitions", nameof(offsets));
        if (offsets.Select(o => o.Partition).Distinct().Count() != offsets.Count)
            throw new ArgumentException("a partition may be named once", nameof(offsets));
        var b = new StringBuilder("{\"offsets\":[");
        for (var i = 0; i < offsets.Count; i++)
        {
            if (i > 0) b.Append(',');
            b.Append("{\"partition\":").Append(offsets[i].Partition).Append(",\"offset\":").Append(offsets[i].Offset).Append('}');
        }

        return b.Append("]}").ToString();
    }

    internal static IReadOnlyList<CommittedOffset> ParseCommitResult(string body)
    {
        using var doc = ParseObject(body);
        if (!doc.RootElement.TryGetProperty("committed", out var list) || list.ValueKind != JsonValueKind.Array)
            throw TentaBusException.Local("client_parse", "commit answer has no 'committed'");
        var result = new List<CommittedOffset>();
        foreach (var o in list.EnumerateArray())
        {
            if (o.ValueKind != JsonValueKind.Object)
                throw TentaBusException.Local("client_parse", "committed entry is not an object");
            result.Add(new CommittedOffset(PartitionOf(o), OffsetOf(o)));
        }

        return result;
    }

    private string InstanceUrl(string? instanceId, string orgId, string tail)
    {
        if (string.IsNullOrEmpty(instanceId)) throw new ArgumentException("an instance id is required", nameof(instanceId));
        return $"{_baseUrl}/v1/bus/instances/{Encode(instanceId)}{tail}?org_id={Encode(orgId)}";
    }

    internal static string BuildPublishBody(IReadOnlyList<BusRecord> records)
    {
        if (records.Count == 0) throw new ArgumentException("publish batch has no records", nameof(records));
        var b = new StringBuilder();
        foreach (var r in records)
        {
            b.Append('{');
            if (r.Key is not null) b.Append("\"key\":\"").Append(Convert.ToBase64String(r.Key)).Append("\",");
            if (r.Headers is { Count: > 0 })
            {
                b.Append("\"headers\":{");
                for (var i = 0; i < r.Headers.Count; i++)
                {
                    if (i > 0) b.Append(',');
                    b.Append(JsonSerializer.Serialize(r.Headers[i].Name)).Append(":\"")
                        .Append(Convert.ToBase64String(r.Headers[i].Value)).Append('"');
                }

                b.Append("},");
            }

            b.Append("\"payload_b64\":\"").Append(Convert.ToBase64String(r.Payload)).Append("\"}\n");
        }

        return b.ToString();
    }

    internal static string BuildRegisterBody(string schemaType, string schemaText, string? compatibility)
    {
        var b = new StringBuilder("{\"schema_type\":").Append(JsonSerializer.Serialize(schemaType))
            .Append(",\"schema_text\":").Append(JsonSerializer.Serialize(schemaText));
        if (compatibility is not null) b.Append(",\"compatibility\":").Append(JsonSerializer.Serialize(compatibility));
        return b.Append('}').ToString();
    }

    internal static PublishResult ParsePublishResult(string body)
    {
        using var doc = ParseObject(body);
        var r = doc.RootElement;
        if (!r.TryGetProperty("published", out var p) || p.ValueKind != JsonValueKind.Number)
            throw TentaBusException.Local("client_parse", "publish answer has no 'published'");
        var cid = r.TryGetProperty("correlation_id", out var c) && c.ValueKind == JsonValueKind.String
            ? c.GetString()
            : null;
        return new PublishResult(p.GetInt64(), Num(r, "schema_rejected"), Num(r, "schema_dropped"), cid);
    }

    internal static IReadOnlyList<ConsumedRecord> ParseConsumeResult(string body)
    {
        using var doc = ParseObject(body);
        if (!doc.RootElement.TryGetProperty("records", out var list) || list.ValueKind != JsonValueKind.Array)
            throw TentaBusException.Local("client_parse", "consume answer has no 'records'");
        var result = new List<ConsumedRecord>();
        foreach (var r in list.EnumerateArray())
        {
            if (r.ValueKind != JsonValueKind.Object)
                throw TentaBusException.Local("client_parse", "record is not an object");
            var headers = new List<BusHeader>();
            if (r.TryGetProperty("headers", out var hs) && hs.ValueKind == JsonValueKind.Object)
                foreach (var h in hs.EnumerateObject())
                    headers.Add(new BusHeader(h.Name, Decode(h.Value.GetString())));
            byte[]? key = r.TryGetProperty("key", out var k) && k.ValueKind == JsonValueKind.String
                ? Decode(k.GetString())
                : null;
            result.Add(new ConsumedRecord(Str(r, "topic"), PartitionOf(r), OffsetOf(r),
                Num(r, "timestamp_ms"), key, headers, Decode(Str(r, "payload")), Num(r, "schema_id")));
        }

        return result;
    }

    private static byte[] Decode(string? base64)
    {
        try
        {
            return Convert.FromBase64String(base64 ?? "");
        }
        catch (FormatException e)
        {
            throw TentaBusException.Local("client_parse", "invalid base64 in answer", e);
        }
    }

    private static JsonDocument ParseObject(string body)
    {
        try
        {
            var doc = JsonDocument.Parse(body);
            if (doc.RootElement.ValueKind == JsonValueKind.Object) return doc;
            doc.Dispose();
        }
        catch (JsonException e)
        {
            throw TentaBusException.Local("client_parse", e.Message, e);
        }

        throw TentaBusException.Local("client_parse", "answer is not a JSON object");
    }

    private static string Str(JsonElement o, string name) =>
        o.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String
            ? v.GetString() ?? ""
            : throw TentaBusException.Local("client_parse", $"answer has no string '{name}'");

    /// <summary>A required integer partition in 0..int.MaxValue; never defaulted.</summary>
    private static int PartitionOf(JsonElement o) =>
        o.ValueKind == JsonValueKind.Object && o.TryGetProperty("partition", out var v)
            && v.ValueKind == JsonValueKind.Number && v.TryGetInt32(out var n) && n >= 0
            ? n
            : throw TentaBusException.Local("client_parse", "answer has no valid integer 'partition'");

    /// <summary>A required integer offset >= 0; never defaulted.</summary>
    private static long OffsetOf(JsonElement o) =>
        o.ValueKind == JsonValueKind.Object && o.TryGetProperty("offset", out var v)
            && v.ValueKind == JsonValueKind.Number && v.TryGetInt64(out var n) && n >= 0
            ? n
            : throw TentaBusException.Local("client_parse", "answer has no valid integer 'offset'");

    private static long Num(JsonElement o, string name) =>
        o.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.Number && v.TryGetInt64(out var n) ? n : 0;

    private static bool Bool(JsonElement o, string name) =>
        o.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.True;
}
