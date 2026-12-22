// Unit tests without a node: pure builders/parsers plus a stub HTTP transport.
using System.Net;
using System.Net.Sockets;
using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using TentaBus;

var failures = 0;

void Check(bool ok, string what)
{
    if (ok) return;
    failures++;
    Console.Error.WriteLine($"FAILED: {what}");
}

void Eq<T>(T expected, T actual, string what) =>
    Check(EqualityComparer<T>.Default.Equals(expected, actual), $"{what}: expected <{expected}> got <{actual}>");

static byte[] B(string s) => Encoding.UTF8.GetBytes(s);

// ---- request building -------------------------------------------------------
Eq("{\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload_b64\":\"eyJpZCI6MX0=\"}\n{\"payload_b64\":\"AP8=\"}\n",
    TentaBusClient.BuildPublishBody(new[]
    {
        new BusRecord(B("ord-1"), B("{\"id\":1}"), new[] { new BusHeader("source", B("erp")) }),
        new BusRecord(null, new byte[] { 0, 0xff }),
    }), "publish body");
try { TentaBusClient.BuildPublishBody(Array.Empty<BusRecord>()); Check(false, "empty batch rejected"); }
catch (ArgumentException) { }
Eq("http://h:1/v1/bus/instances/tentabus-0a1b2c3d/topics/orders.created/records?org_id=acme&group=k%3Aab.w&wait_ms=0",
    TentaBusClient.RecordsUrl("http://h:1", new Target("acme", "tentabus-0a1b2c3d", "orders.created"),
        "group=" + TentaBusClient.Encode("k:ab.w") + "&wait_ms=0"), "records url");
Eq("http://h:1/v1/bus/topics/t1/records?org_id=a%20b",
    TentaBusClient.RecordsUrl("http://h:1", new Target("a b", null, "t1"), null), "legacy url");
Eq("k%3Auid.name%2Fx%C5%BC", TentaBusClient.Encode("k:uid.name/xż"), "encode");
Eq("{\"schema_type\":\"json_schema\",\"schema_text\":\"{\\u0022a\\u0022:\\u0022b\\\\n\\u0022}\\n\",\"compatibility\":\"full\"}",
    TentaBusClient.BuildRegisterBody("json_schema", "{\"a\":\"b\\n\"}\n", "full"), "register body (System.Text.Json escaping)");

// ---- response parsing -------------------------------------------------------
var pr = TentaBusClient.ParsePublishResult(
    "{\"published\":2,\"schema_rejected\":1,\"schema_dropped\":0,\"correlation_id\":null,\"correlation_ids\":[\"a\",\"b\"]}");
Eq(2L, pr.Published, "published");
Eq(1L, pr.SchemaRejected, "schema_rejected");
Eq<string?>(null, pr.CorrelationId, "correlation id null");

var recs = TentaBusClient.ParseConsumeResult(
    "{\"records\":[{\"topic\":\"t\",\"partition\":1,\"offset\":41,\"timestamp_ms\":1764500000000," +
    "\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload\":\"eyJpZCI6MX0=\",\"schema_id\":3}," +
    "{\"topic\":\"t\",\"partition\":0,\"offset\":42,\"timestamp_ms\":5,\"key\":null,\"headers\":{},\"payload\":\"w7PFvA==\",\"schema_id\":0}]}");
Eq(2, recs.Count, "record count");
Eq("ord-1", Encoding.UTF8.GetString(recs[0].Key!), "key");
Eq(41L, recs[0].Offset, "offset");
Eq(1764500000000L, recs[0].TimestampMs, "timestamp");
Eq("erp", Encoding.UTF8.GetString(recs[0].Headers[0].Value), "header value");
Eq(3L, recs[0].SchemaId, "schema id");
Check(recs[1].Key is null, "keyless");
var big = TentaBusClient.ParseConsumeResult(
    "{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":9007199254740993,\"timestamp_ms\":1," +
    "\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":4294967295}]}")[0];
Eq(9007199254740993L, big.Offset, "offset beyond 2^53");
Eq(4294967295L, big.SchemaId, "schema id u32 max");
Eq("óż", Encoding.UTF8.GetString(recs[1].Payload), "utf-8 payload");
try { TentaBusClient.ParseConsumeResult("{\"nope\":1}"); Check(false, "bad consume answer rejected"); }
catch (TentaBusException e) { Eq("client_parse", e.Code, "parse error code"); }

// ---- commit helpers -----------------------------------------------------------
static ConsumedRecord Rec(int partition, long offset) =>
    new("t", partition, offset, 0, null, Array.Empty<BusHeader>(), Array.Empty<byte>(), 0);
var offs = TentaBusClient.OffsetsToCommit(new[] { Rec(2, 10), Rec(0, 3), Rec(2, 12), Rec(0, 1), Rec(1, 4294967296L) });
Eq(3, offs.Count, "offsets partitions");
Eq(new CommittedOffset(0, 4), offs[0], "max+1 of partition 0");
Eq(new CommittedOffset(1, 4294967297L), offs[1], "64-bit offset stays 64-bit");
Eq(new CommittedOffset(2, 13), offs[2], "sorted by partition, max+1");
Eq(0, TentaBusClient.OffsetsToCommit(Array.Empty<ConsumedRecord>()).Count, "no records, no offsets");
try { TentaBusClient.BuildCommitBody(Array.Empty<CommittedOffset>()); Check(false, "empty commit rejected"); }
catch (ArgumentException) { }
try { TentaBusClient.BuildCommitBody(new[] { new CommittedOffset(0, 1), new CommittedOffset(0, 2) }); Check(false, "duplicate partition rejected"); }
catch (ArgumentException) { }
var parsed = TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":0,\"offset\":9007199254740993},{\"partition\":3,\"offset\":0}]}");
Eq(new CommittedOffset(0, 9007199254740993L), parsed[0], "commit parse 64-bit");
Eq(new CommittedOffset(3, 0), parsed[1], "commit parse second");
try { TentaBusClient.ParseCommitResult("{\"nope\":1}"); Check(false, "bad commit answer rejected"); }
catch (TentaBusException e) { Eq("client_parse", e.Code, "commit parse error code"); }

// ---- strict partition/offset ------------------------------------------------
void ExpectParseError(Action parse, string what)
{
    try { parse(); Check(false, what + " must be rejected"); }
    catch (TentaBusException e) { Eq("client_parse", e.Code, what + " error code"); }
}
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: missing partition");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"offset\":1}]}"), "commit: missing partition");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: missing offset");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":0}]}"), "commit: missing offset");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":\"7\",\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: string offset");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":0,\"offset\":\"7\"}]}"), "commit: string offset");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":null,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: null offset");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":0,\"offset\":null}]}"), "commit: null offset");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":0,\"offset\":1.5,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: fractional offset");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":0,\"offset\":1.5}]}"), "commit: fractional offset");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":-1,\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: negative partition");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":-1,\"offset\":1}]}"), "commit: negative partition");
ExpectParseError(() => TentaBusClient.ParseConsumeResult("{\"records\":[{\"topic\":\"t\",\"partition\":4294967296,\"offset\":1,\"timestamp_ms\":1,\"key\":null,\"headers\":{},\"payload\":\"\",\"schema_id\":0}]}"), "consume: partition out of range");
ExpectParseError(() => TentaBusClient.ParseCommitResult("{\"committed\":[{\"partition\":4294967296,\"offset\":1}]}"), "commit: partition out of range");

// ---- error mapping ----------------------------------------------------------
var nested = TentaBusException.FromResponse(403,
    "{\"error\":{\"type\":\"permission_error\",\"message\":\"no\",\"code\":\"permission_error\"}}", null);
Eq(403, nested.HttpStatus, "nested status"); Eq("permission_error", nested.Code, "nested code"); Eq("no", nested.ErrorMessage, "nested message");
var flat = TentaBusException.FromResponse(409,
    "{\"error\":\"bus_instance_ambiguous\",\"instances\":[\"a\"],\"message\":\"pick\"}", null);
Eq("bus_instance_ambiguous", flat.Code, "flat code"); Eq("pick", flat.ErrorMessage, "flat message"); Eq("", flat.Type, "flat type");
var limited = TentaBusException.FromResponse(429,
    "{\"error\":{\"type\":\"rate_limit_error\",\"message\":\"x\",\"code\":\"rate_limit_exceeded\"}}", "7");
Eq(7L, limited.RetryAfterSeconds, "retry-after");
var html = TentaBusException.FromResponse(502, "<html>bad gateway</html>", null);
Eq(502, html.HttpStatus, "html status"); Eq("", html.Code, "html code"); Eq(-1L, html.RetryAfterSeconds, "no retry-after");

// ---- full requests through a stub transport ---------------------------------
var seen = "";
var handler = new StubHandler(async request =>
{
    var body = request.Content is null ? "" : await request.Content.ReadAsStringAsync();
    seen = $"{request.Method} {request.RequestUri!.PathAndQuery} auth={request.Headers.Authorization} " +
           $"ct={request.Content?.Headers.ContentType?.MediaType} body={body}";
    var path = request.RequestUri.AbsolutePath;
    if (request.Headers.Authorization?.Parameter != "good")
        return Reply(401, "{\"error\":{\"type\":\"authentication_error\",\"message\":\"x\",\"code\":\"invalid_api_key\"}}");
    if (path.EndsWith("/missing/records")) return Reply(404, "{\"error\":\"bus_instance_not_found\"}");
    if (path.EndsWith("/paused/commit"))
        return Reply(409, "{\"error\":{\"type\":\"conflict_error\",\"message\":\"paused\",\"code\":\"bus_group_paused\"}}");
    if (path.EndsWith("/unknown/commit"))
        return Reply(504, "{\"error\":{\"type\":\"gateway_error\",\"message\":\"no answer\",\"code\":\"bus_forward_outcome_unknown\"}}");
    if (path.EndsWith("/leaderless/commit"))
    {
        var r = Reply(503, "{\"error\":{\"type\":\"bus_not_leader\",\"message\":\"retry shortly\",\"code\":\"bus_not_leader\"}}");
        r.Headers.TryAddWithoutValidation("Retry-After", "1");
        return r;
    }
    if (path.EndsWith("/commit"))
        return Reply(200, "{\"committed\":[{\"partition\":1,\"offset\":7},{\"partition\":0,\"offset\":9007199254740993}]}");
    if (path.EndsWith("/busy/records"))
    {
        var r = Reply(503, "{\"error\":{\"type\":\"bus_not_leader\",\"message\":\"retry shortly\",\"code\":\"bus_not_leader\"}}");
        r.Headers.TryAddWithoutValidation("Retry-After", "1");
        return r;
    }
    if (request.Method == HttpMethod.Post && path.EndsWith("/records"))
        return Reply(200, "{\"published\":1,\"schema_rejected\":0,\"schema_dropped\":0,\"correlation_id\":\"c-1\",\"correlation_ids\":[\"c-1\"]}");
    if (path.EndsWith("/records"))
        return Reply(200, "{\"records\":[{\"topic\":\"orders\",\"partition\":0,\"offset\":1,\"timestamp_ms\":2,\"key\":null,\"headers\":{},\"payload\":\"aGk=\",\"schema_id\":0}]}");
    if (request.Method == HttpMethod.Post)
        return Reply(201, "{\"subject\":\"orders-value\",\"version\":1,\"schema_ref_id\":9,\"deduplicated\":false}");
    if (path.Contains("/versions/"))
        return Reply(200, "{\"subject\":\"orders-value\",\"version\":1,\"schema_ref_id\":9,\"content_hash\":\"h\",\"created_at_ms\":3,\"schema_text\":\"{}\"}");
    return Reply(200, "{\"subject\":\"orders-value\",\"schema_type\":\"json_schema\",\"version\":1,\"schema_id\":9,\"derived\":false,\"schema\":\"{}\"}");
});

static HttpResponseMessage Reply(int status, string body) =>
    new((HttpStatusCode)status) { Content = new StringContent(body, Encoding.UTF8, "application/json") };

using var client = new TentaBusClient("http://node", "good", handler);
var target = new Target("acme", "tentabus-0a1b2c3d", "orders");

var published = await client.PublishAsync(target, new[] { new BusRecord(null, B("hi")) }, true, "c-1");
Eq(1L, published.Published, "stub publish result");
Eq("c-1", published.CorrelationId, "stub correlation id");
Eq("POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&create_if_missing=true auth=Bearer good ct=application/x-ndjson body={\"payload_b64\":\"aGk=\"}\n",
    seen, "publish request");
Check(handler.LastRequestHadHeader("X-Correlation-Id", "c-1"), "correlation header sent");

var consumed = await client.ConsumeAsync(target, "k:u.w", 10, 0);
Eq(1, consumed.Count, "stub consume");
Eq("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&group=k%3Au.w&max_records=10&wait_ms=0&commit=manual auth=Bearer good ct= body=",
    seen, "consume request (manual by default)");
Check(!seen.Contains("/commit"), "a manual consume sends no commit by itself");
await client.ConsumeAsync(target, "g", 0, -1, CommitMode.Auto);
Eq("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/records?org_id=acme&group=g&commit=auto auth=Bearer good ct= body=",
    seen, "auto consume request");

var done = await client.CommitAsync(target, "k:u.w", new[] { new CommittedOffset(1, 7), new CommittedOffset(0, 4294967296L + 5) });
Eq("POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/commit?org_id=acme&group=k%3Au.w auth=Bearer good ct=application/json body=" +
   "{\"offsets\":[{\"partition\":1,\"offset\":7},{\"partition\":0,\"offset\":4294967301}]}", seen, "commit request");
Eq(2, done.Count, "commit result count");
Eq(new CommittedOffset(0, 9007199254740993L), done[1], "commit result keeps 64-bit offsets");
Eq(seen.Substring(seen.IndexOf("body=") + 5).Length.ToString(), handler.LastContentLength, "Content-Length equals the body length");
Check(!handler.LastChunked, "commit is not chunked");
await client.CommitRecordsAsync(target, "g", consumed);
Check(seen.EndsWith("body={\"offsets\":[{\"partition\":0,\"offset\":2}]}"), "commit of a batch: " + seen);
await new TentaBusClient("http://node", "good", handler).CommitAsync(target with { InstanceId = null }, "g",
    new[] { new CommittedOffset(0, 1) });
Check(seen.StartsWith("POST /v1/bus/topics/orders/commit?org_id=acme&group=g "), "instance-less commit url: " + seen);

var registered = await client.RegisterSchemaAsync("acme", "tentabus-0a1b2c3d", "orders-value", "json_schema", "{}");
Eq(201, registered.HttpStatus, "register status"); Eq(9L, registered.SchemaRefId, "register ref id");
Check(seen.StartsWith("POST /v1/bus/instances/tentabus-0a1b2c3d/schemas/subjects/orders-value/versions?org_id=acme auth=Bearer good ct=application/json body={\"schema_type\":\"json_schema\""), "register request: " + seen);
Eq("{}", (await client.GetSchemaAsync("acme", "tentabus-0a1b2c3d", "orders-value")).SchemaText, "get schema");
Eq("GET /v1/bus/instances/tentabus-0a1b2c3d/schemas/subjects/orders-value/versions/latest?org_id=acme auth=Bearer good ct= body=", seen, "get schema request");
Eq("json_schema", (await client.GetRecordSchemaAsync(target, 9)).SchemaType, "record schema");
Check(seen.StartsWith("GET /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/schemas/9?org_id=acme"), "record schema request: " + seen);

async Task<TentaBusException> Fail(Func<Task> call)
{
    try { await call(); }
    catch (TentaBusException e) { return e; }
    Check(false, "expected a TentaBusException");
    return TentaBusException.Local("none", "none");
}

using var badClient = new TentaBusClient("http://node", "bad", handler);
var bad = await Fail(() => badClient.PublishAsync(target, new[] { new BusRecord(null, B("x")) }));
Eq(401, bad.HttpStatus, "bad key status"); Eq("invalid_api_key", bad.Code, "bad key code");
var missing = await Fail(() => client.ConsumeAsync(target with { Topic = "missing" }, "g"));
Eq("bus_instance_not_found", missing.Code, "flat error mapped"); Eq(404, missing.HttpStatus, "flat error status");
var busy = await Fail(() => client.ConsumeAsync(target with { Topic = "busy" }, "g"));
Eq(503, busy.HttpStatus, "503 status"); Eq(1L, busy.RetryAfterSeconds, "503 retry-after"); Eq("bus_not_leader", busy.Code, "503 code");

var one = new[] { new CommittedOffset(0, 1) };
var paused = await Fail(() => client.CommitAsync(target with { Topic = "paused" }, "g", one));
Eq(409, paused.HttpStatus, "paused status"); Eq("bus_group_paused", paused.Code, "paused code");
var unknown = await Fail(() => client.CommitAsync(target with { Topic = "unknown" }, "g", one));
Eq(504, unknown.HttpStatus, "504 status"); Eq("bus_forward_outcome_unknown", unknown.Code, "504 code");
Eq(-1L, unknown.RetryAfterSeconds, "504 has no retry-after");
var leaderless = await Fail(() => client.CommitAsync(target with { Topic = "leaderless" }, "g", one));
Eq(503, leaderless.HttpStatus, "commit 503 status"); Eq(1L, leaderless.RetryAfterSeconds, "commit 503 retry-after");
Eq("bus_not_leader", leaderless.Code, "commit 503 code");

using var down = new TentaBusClient("http://127.0.0.1:9", "k") { Timeout = TimeSpan.FromSeconds(3) };
var transport = await Fail(() => down.ConsumeAsync(target, "g", 1, 0));
Eq(0, transport.HttpStatus, "transport status"); Eq("client_transport", transport.Code, "transport code");

// ---- retry policy -----------------------------------------------------------
Eq(3000, RetryPolicy.RetryDelayMs(429, "rate_limit_error", 3, 0, false), "429 honours Retry-After");
Eq(7000, RetryPolicy.RetryDelayMs(503, "bus_not_leader", 7, 2, false), "503 honours Retry-After");
Eq(1000, RetryPolicy.RetryDelayMs(503, null, -1, 0, false), "absent Retry-After waits 1 s");
Eq(30000, RetryPolicy.RetryDelayMs(429, "", 3600, 0, false), "one wait is capped at 30 s");
Eq(1000, RetryPolicy.RetryDelayMs(503, "", 1, 4, false), "fifth retry still allowed");
Eq(-1, RetryPolicy.RetryDelayMs(503, "", 1, 5, false), "gives up after 5 retries");
foreach (var status in new[] { 400, 401, 403, 404, 409, 413, 500, 502 })
    Eq(-1, RetryPolicy.RetryDelayMs(status, "", 1, 0, true), $"no retry for {status}");
Eq(-1, RetryPolicy.RetryDelayMs(504, "", 1, 0, false), "504 is not retried for a publish or read");
Eq(1000, RetryPolicy.RetryDelayMs(504, "", 1, 0, true), "504 is retried for a commit");
foreach (var status in new[] { 500, 503, 429, 504 })
{
    Eq(-1, RetryPolicy.RetryDelayMs(status, PartialPublish.Code, 1, 0, false), $"a partly stored publish is final, {status}");
    Eq(-1, RetryPolicy.RetryDelayMs(status, PartialPublish.Code, 1, 0, true), $"a partly stored publish is final, {status}");
}
// The form of earlier releases still answers by the status alone.
#pragma warning disable CS0618
Eq(1000, RetryPolicy.RetryDelayMs(503, 1, 0, false), "old form: 503");
Eq(3000, RetryPolicy.RetryDelayMs(429, 3, 0, false), "old form: 429");
Eq(-1, RetryPolicy.RetryDelayMs(504, -1, 0, false), "old form: 504 of a publish");
Eq(1000, RetryPolicy.RetryDelayMs(504, -1, 0, true), "old form: 504 of a commit");
Eq(-1, RetryPolicy.RetryDelayMs(500, 1, 0, false), "old form: 500");
Eq(-1, RetryPolicy.RetryDelayMs(503, 1, 5, false), "old form: the sixth refusal");
#pragma warning restore CS0618

// ---- a partly stored publish ----------------------------------------------------
// Answers a node gave (clients/bus/test/answers).
var answers = Path.Combine(SourceDir(), "..", "..", "test", "answers");
foreach (var (file, cause, causeStatus, want) in new[]
{
    ("split.json", "bus_not_leader", 503, "Stored,NotStored,Stored"),
    ("uncertain.json", "bus_ack_timeout", 504, "Stored,Uncertain,Stored"),
    ("dlq.json", "bus_not_leader", 503, "Stored,Diverted,NotStored"),
    ("dedup.json", "rate_limit_error", 429, "Stored,Duplicate,NotStored"),
})
{
    var partly = TentaBusException.FromResponse(500, File.ReadAllText(Path.Combine(answers, file)), null);
    Eq(PartialPublish.Code, partly.Code, $"{file}: code");
    Eq(-1, RetryPolicy.RetryDelayMs(partly.HttpStatus, partly.Code, partly.RetryAfterSeconds, 0, false),
        $"{file}: the 500 itself is final");
    var count = want.Split(',').Length;
    var fates = PartialPublish.From(partly, count)!;
    Eq(cause, fates.Cause, $"{file}: cause");
    Eq(causeStatus, fates.CauseStatus, $"{file}: cause status");
    Eq(want, string.Join(",", fates.Fates), $"{file}: fates");
    Eq(string.Join(",", Enumerable.Repeat("Uncertain", count + 1)),
        string.Join(",", PartialPublish.From(partly, count + 1)!.Fates),
        $"{file}: states that do not match the records sent leave all in doubt");
}
Eq(1000, RetryPolicy.RetryDelayMs(503, "bus_not_leader", -1, 0, false), "the records not stored may go again");
Eq(-1, RetryPolicy.RetryDelayMs(504, "bus_ack_timeout", -1, 0, false), "not after a timeout");
var unreadable = new TentaBusException(500, "", PartialPublish.Code, "", -1, "<html>");
Eq("Uncertain,Uncertain", string.Join(",", PartialPublish.From(unreadable, 2)!.Fates), "an unreadable body leaves all in doubt");
Eq(0, PartialPublish.From(unreadable, 2)!.CauseStatus, "and nothing to retry by");
Check(PartialPublish.From(TentaBusException.FromResponse(503, "{\"error\":{\"code\":\"bus_not_leader\"}}", "1"), 1) is null,
    "any other error is no partial publish");

static string SourceDir([System.Runtime.CompilerServices.CallerFilePath] string path = "") =>
    Path.GetDirectoryName(path)!;

// ---- TLS ----------------------------------------------------------------------
(X509Certificate2 Cert, string Pem) NewSelfSigned(string name)
{
    using var key = RSA.Create(2048);
    var request = new CertificateRequest($"CN={name}", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
    request.CertificateExtensions.Add(new X509BasicConstraintsExtension(true, false, 0, true));
    var names = new SubjectAlternativeNameBuilder();
    names.AddIpAddress(IPAddress.Loopback);
    names.AddDnsName("localhost");
    request.CertificateExtensions.Add(names.Build());
    using var created = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddDays(2));
    // Re-import from PFX: SslStream needs a key that the platform can use.
    var withKey = new X509Certificate2(created.Export(X509ContentType.Pfx));
    return (withKey, created.ExportCertificatePem());
}

// A minimal HTTPS node: answers every request with an empty record list.
(int Port, CancellationTokenSource Stop) StartTlsNode(X509Certificate2 serverCert)
{
    var listener = new TcpListener(IPAddress.Loopback, 0);
    listener.Start();
    var stop = new CancellationTokenSource();
    _ = Task.Run(async () =>
    {
        try
        {
            while (!stop.IsCancellationRequested)
            {
                var tcp = await listener.AcceptTcpClientAsync(stop.Token);
                _ = Task.Run(async () =>
                {
                    using (tcp)
                    {
                        try
                        {
                            using var ssl = new SslStream(tcp.GetStream());
                            await ssl.AuthenticateAsServerAsync(serverCert);
                            var seen = new StringBuilder();
                            var one = new byte[1];
                            while (!seen.ToString().EndsWith("\r\n\r\n", StringComparison.Ordinal) &&
                                   await ssl.ReadAsync(one) == 1)
                                seen.Append((char)one[0]);
                            var body = "{\"records\":[]}";
                            await ssl.WriteAsync(Encoding.ASCII.GetBytes(
                                $"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n{body}"));
                            await ssl.FlushAsync();
                        }
                        catch (Exception)
                        {
                            // a client that refused the certificate ends the handshake
                        }
                    }
                });
            }
        }
        catch (OperationCanceledException)
        {
        }
        finally
        {
            listener.Stop();
        }
    });
    return (((IPEndPoint)listener.LocalEndpoint).Port, stop);
}

var (nodeCert, nodePem) = NewSelfSigned("tentabus-test-node");
var (_, otherPem) = NewSelfSigned("some-other-ca");
var tmp = Path.Combine(Path.GetTempPath(), "tentabus-tls-" + Guid.NewGuid().ToString("N"));
Directory.CreateDirectory(tmp);
var caFile = Path.Combine(tmp, "ca.pem");
var otherCaFile = Path.Combine(tmp, "other.pem");
var garbageFile = Path.Combine(tmp, "garbage.pem");
File.WriteAllText(caFile, nodePem);
File.WriteAllText(otherCaFile, otherPem);
File.WriteAllText(garbageFile, "this is not a certificate\n");
var (tlsPort, tlsStop) = StartTlsNode(nodeCert);
var tlsUrl = $"https://127.0.0.1:{tlsPort}";
var tlsTarget = new Target("acme", "tentabus-0a1b2c3d", "orders");

async Task<TentaBusException?> TlsRead(TlsOptions? options)
{
    using var c = options is null
        ? new TentaBusClient(tlsUrl, "k") { Timeout = TimeSpan.FromSeconds(10) }
        : new TentaBusClient(tlsUrl, "k", options) { Timeout = TimeSpan.FromSeconds(10) };
    try
    {
        var records = await c.ConsumeAsync(tlsTarget, "g", 1, 0);
        Eq(0, records.Count, "tls read answer");
        return null;
    }
    catch (TentaBusException e)
    {
        return e;
    }
}

try
{
    var untrusted = await TlsRead(null);
    Check(untrusted is { Code: "client_transport" }, "default client refuses a self-signed certificate");
    var trusted = await TlsRead(new TlsOptions(CaFile: caFile));
    Check(trusted is null, $"CA-file client trusts the node's certificate: {trusted?.Message}");
    var wrong = await TlsRead(new TlsOptions(CaFile: otherCaFile));
    Check(wrong is { Code: "client_transport" }, "a client with another CA refuses the certificate");
    var insecure = await TlsRead(new TlsOptions(Insecure: true));
    Check(insecure is null, $"insecure client accepts any certificate: {insecure?.Message}");
}
finally
{
    tlsStop.Cancel();
}

// The validation callback itself: chain to the given roots only.
var rootsOk = TlsOptions.LoadRoots(caFile);
var rootsOther = TlsOptions.LoadRoots(otherCaFile);
using var probe = new HttpRequestMessage();
Check(TlsOptions.CreateValidator(rootsOk)(probe, nodeCert, null, SslPolicyErrors.RemoteCertificateChainErrors),
    "validator accepts a certificate that is its own root");
Check(!TlsOptions.CreateValidator(rootsOther)(probe, nodeCert, null, SslPolicyErrors.RemoteCertificateChainErrors),
    "validator rejects a certificate that does not chain to the roots");
Check(!TlsOptions.CreateValidator(rootsOk)(probe, nodeCert, null, SslPolicyErrors.RemoteCertificateNameMismatch),
    "validator keeps the host-name check");
Check(!TlsOptions.CreateValidator(rootsOk)(probe, null, null, SslPolicyErrors.RemoteCertificateNotAvailable),
    "validator rejects a missing certificate");

// Configuration errors are local, typed errors.
foreach (var (file, what) in new[] { (Path.Combine(tmp, "absent.pem"), "missing"), (garbageFile, "garbage") })
{
    try
    {
        using var broken = new TentaBusClient(tlsUrl, "k", new TlsOptions(CaFile: file));
        Check(false, $"{what} CA file is rejected");
    }
    catch (TentaBusException e)
    {
        Eq("client_tls_config", e.Code, $"{what} CA file error code");
        Eq(0, e.HttpStatus, $"{what} CA file is a local error");
    }
}

Directory.Delete(tmp, true);

if (failures > 0)
{
    Console.Error.WriteLine($"{failures} check(s) failed");
    return 1;
}

Console.WriteLine("csharp client: all unit tests passed");
return 0;

sealed class StubHandler(Func<HttpRequestMessage, Task<HttpResponseMessage>> respond) : HttpMessageHandler
{
    private HttpRequestMessage? _last;
    public string LastContentLength { get; private set; } = "";
    public bool LastChunked { get; private set; }

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        _last = request;
        LastContentLength = request.Content?.Headers.ContentLength?.ToString() ?? "";
        LastChunked = request.Headers.TransferEncodingChunked == true;
        return await respond(request);
    }

    public bool LastRequestHadHeader(string name, string value) =>
        _last is not null && _last.Headers.TryGetValues(name, out var v) && v.Contains(value);
}
