// Runnable TentaBus C# example, also a driver for run-interop.sh. Same commands,
// environment and output lines as ../c/example.c. Environment: TENTABUS_URL,
// TENTABUS_KEY, TENTABUS_ORG, TENTABUS_INSTANCE, TENTABUS_TOPIC; optional
// TENTABUS_GROUP (general keys: "k:<key uid>[.name]", the uid is the key_id
// returned at key creation), TENTABUS_CREATE and TENTABUS_COMMIT=manual|auto
// (default manual; --commit on the consume command overrides it).
// TLS: TENTABUS_CA_FILE (PEM of the node's CA or self-signed certificate) and, for
// development only, TENTABUS_INSECURE=1 (no certificate verification at all).
// 429/503 (and 504 for a commit) are retried up to 5 times, waiting Retry-After. A publish
// that failed with 500 bus_partially_published is never repeated whole: only the records no
// node stored are sent again, and records of uncertain partitions are left to the caller.
using System.Diagnostics;
using System.Text;
using TentaBus;

const string Lang = "csharp";
// zażółć \"q\" \\ end  (the backslashes are part of the JSON text)
const string Text = "zażółć \\\"q\\\" \\\\ end";

static string Env(string name, string? def = null)
{
    var v = Environment.GetEnvironmentVariable(name);
    if (!string.IsNullOrEmpty(v)) return v;
    if (def is not null) return def;
    Console.Error.WriteLine($"missing environment variable {name}");
    Environment.Exit(64);
    return "";
}

static string B64(string s) => Convert.ToBase64String(Encoding.UTF8.GetBytes(s));

static void PrintError(TentaBusException e) =>
    Console.WriteLine($"ERROR status={e.HttpStatus} code={e.Code} message={e.ErrorMessage} retry_after={e.RetryAfterSeconds}");

static TlsOptions Tls()
{
    var tls = TlsOptions.FromEnvironment();
    if (tls.Insecure)
        Console.Error.WriteLine("WARNING: TENTABUS_INSECURE=1 disables certificate verification (development only)");
    return tls;
}

// Runs one request, repeating it on 429/503 (504 too for a commit) after Retry-After.
static async Task<T> WithRetry<T>(Func<Task<T>> call, bool isCommit = false)
{
    for (var attempt = 0; ; attempt++)
    {
        try
        {
            return await call();
        }
        catch (TentaBusException e)
        {
            var wait = RetryPolicy.RetryDelayMs(e.HttpStatus, e.Code, e.RetryAfterSeconds, attempt, isCommit);
            if (wait < 0) throw;
            Console.Error.WriteLine($"RETRY status={e.HttpStatus} wait_ms={wait}");
            await Task.Delay(wait);
        }
    }
}

var url = Env("TENTABUS_URL");
var target = new Target(Env("TENTABUS_ORG"), Env("TENTABUS_INSTANCE", ""), Env("TENTABUS_TOPIC"));
var cmd = args.Length > 0 ? args[0] : "demo";

if (cmd == "badkey")
{
    using var bad = new TentaBusClient(url, "tfk_invalid_key_for_interop_test", Tls());
    try
    {
        await bad.PublishAsync(target, new[] { new BusRecord(null, new byte[] { (byte)'x' }) });
    }
    catch (TentaBusException e) when (e.HttpStatus is 401 or 403)
    {
        PrintError(e);
        return 0;
    }
    catch (TentaBusException)
    {
    }

    Console.WriteLine("UNEXPECTED");
    return 2;
}

using var client = new TentaBusClient(url, Env("TENTABUS_KEY"), Tls());

async Task<int> Publish(string tag, int count)
{
    var records = new List<BusRecord>();
    for (var i = 1; i <= count; i++)
    {
        var payload = $"{{\"tag\":\"{tag}\",\"lang\":\"{Lang}\",\"seq\":{i},\"text\":\"{Text}\"}}";
        records.Add(new BusRecord(Encoding.UTF8.GetBytes($"{Lang}-{i}"), Encoding.UTF8.GetBytes(payload),
            new[] { new BusHeader("lang", Encoding.UTF8.GetBytes(Lang)) }));
    }

    // 429/503 repeat the call. A 500 bus_partially_published is never repeated whole: stored
    // records, records sent to the topic's DLQ and records the topic's idempotency key dropped
    // as duplicates (another partition leader may not know their key) are not sent again; only
    // the records no node stored are, when the cause allows a retry. Uncertain records are not sent again: they may
    // or may not be stored, sending them again may store them twice (the topic's idempotency
    // key does not cover them), so they are left to the caller.
    var create = Environment.GetEnvironmentVariable("TENTABUS_CREATE") is not null;
    IReadOnlyList<BusRecord> pending = records;
    long stored = 0;
    var uncertain = 0;
    var diverted = 0;
    var duplicates = 0;
    for (var attempt = 0; ; attempt++)
    {
        int wait;
        try
        {
            stored += (await client.PublishAsync(target, pending, create)).Published;
            break;
        }
        catch (TentaBusException e)
        {
            var partial = PartialPublish.From(e, pending.Count);
            if (partial is null)
            {
                wait = RetryPolicy.RetryDelayMs(e.HttpStatus, e.Code, e.RetryAfterSeconds, attempt, false);
            }
            else
            {
                var resend = new List<BusRecord>();
                for (var i = 0; i < pending.Count; i++)
                {
                    switch (partial.Fates[i])
                    {
                        case RecordFate.Stored: stored++; break;
                        case RecordFate.Uncertain: uncertain++; break;
                        case RecordFate.Diverted: diverted++; break;
                        case RecordFate.Duplicate: duplicates++; break;
                        case RecordFate.NotStored: resend.Add(pending[i]); break;
                    }
                }

                Console.Error.WriteLine($"PARTIAL stored={stored} resend={resend.Count} dlq={diverted} duplicate={duplicates} uncertain={uncertain} cause={partial.Cause}");
                pending = resend;
                if (pending.Count == 0) break;
                wait = RetryPolicy.RetryDelayMs(partial.CauseStatus, partial.Cause, -1, attempt, false);
            }

            if (wait < 0)
            {
                PrintError(e);
                return 1;
            }

            Console.Error.WriteLine($"RETRY status={partial?.CauseStatus ?? e.HttpStatus} wait_ms={wait}");
            await Task.Delay(wait);
        }
    }

    Console.WriteLine($"PUBLISHED {stored}");
    if (diverted > 0) Console.WriteLine($"DLQ {diverted}");
    if (duplicates > 0) Console.WriteLine($"DUPLICATE {duplicates}");
    if (uncertain > 0)
    {
        // the caller decides: check them, or send them again and accept duplicates
        Console.WriteLine($"UNCERTAIN {uncertain}");
        return 5;
    }

    return 0;
}

static string CommittedLine(IEnumerable<CommittedOffset> offsets) =>
    "COMMITTED " + string.Join(",", offsets.OrderBy(o => o.Partition).Select(o => $"{o.Partition}={o.Offset}"));

static CommitMode ParseMode(string text) => text switch
{
    "manual" => CommitMode.Manual,
    "auto" => CommitMode.Auto,
    _ => throw new ArgumentException($"--commit must be manual or auto, got '{text}'"),
};

async Task<int> Consume(string group, string tag, int expect, int timeoutSeconds, CommitMode mode)
{
    var needle = $"\"tag\":\"{tag}\"";
    var found = 0;
    var clock = Stopwatch.StartNew();
    while (found < expect && clock.Elapsed < TimeSpan.FromSeconds(timeoutSeconds))
    {
        var batch = await WithRetry(() => client.ConsumeAsync(target, group, 100, 2000, mode));
        foreach (var r in batch)
        {
            var payload = Encoding.UTF8.GetString(r.Payload);
            if (!payload.Contains(needle, StringComparison.Ordinal)) continue;
            var hdr = r.Headers.Where(h => h.Name == "lang").Select(h => Encoding.UTF8.GetString(h.Value)).FirstOrDefault() ?? "";
            var key = r.Key is null ? "" : Encoding.UTF8.GetString(r.Key);
            Console.WriteLine($"REC key={key} hdr={hdr} payload_b64={Convert.ToBase64String(r.Payload)}");
            found++;
        }

        // Commit what this poll returned (tagged or not) before the next poll.
        if (mode == CommitMode.Manual && batch.Count > 0)
            Console.WriteLine(CommittedLine(await WithRetry(() => client.CommitRecordsAsync(target, group, batch), true)));
    }

    Console.WriteLine($"COUNT {found}");
    return found >= expect ? 0 : 3;
}

static string Id(ConsumedRecord r) => $"{r.Partition}:{r.Offset}";

async Task<int> Reread(string group, int waitMs)
{
    var first = await WithRetry(() => client.ConsumeAsync(target, group, 100, waitMs, CommitMode.Manual));
    var second = await WithRetry(() => client.ConsumeAsync(target, group, 100, waitMs, CommitMode.Manual));
    Console.WriteLine($"READ1 {first.Count}");
    Console.WriteLine($"READ2 {second.Count}");
    Console.WriteLine($"SAME {(first.Select(Id).SequenceEqual(second.Select(Id)) ? 1 : 0)}");
    if (first.Count == 0)
    {
        Console.WriteLine("ERROR status=0 code=client_empty message=nothing to reread");
        return 3;
    }

    Console.WriteLine(CommittedLine(await WithRetry(() => client.CommitRecordsAsync(target, group, first), true)));
    var third = await WithRetry(() => client.ConsumeAsync(target, group, 100, waitMs, CommitMode.Manual));
    var seenFirst = first.Select(Id).ToHashSet();
    Console.WriteLine($"READ3 {third.Count}");
    Console.WriteLine($"OVERLAP {third.Count(r => seenFirst.Contains(Id(r)))}");
    return 0;
}

try
{
    switch (cmd)
    {
        case "publish" or "consume" or "demo" or "reread":
            string tag = "demo", group = Env("TENTABUS_GROUP", "example");
            int n = 3, timeout = 30, waitMs = 500;
            var mode = ParseMode(Env("TENTABUS_COMMIT", "manual"));
            for (var i = 1; i + 1 < args.Length; i += 2)
            {
                switch (args[i])
                {
                    case "--tag": tag = args[i + 1]; break;
                    case "--count" or "--expect": n = int.Parse(args[i + 1]); break;
                    case "--group": group = args[i + 1]; break;
                    case "--timeout": timeout = int.Parse(args[i + 1]); break;
                    case "--wait-ms": waitMs = int.Parse(args[i + 1]); break;
                    case "--commit": mode = ParseMode(args[i + 1]); break;
                }
            }

            if (cmd == "publish") return await Publish(tag, n);
            if (cmd == "consume") return await Consume(group, tag, n, timeout, mode);
            if (cmd == "reread") return await Reread(group, waitMs);
            var rc = await Publish(tag, 3);
            return rc != 0 ? rc : await Consume(group, tag, 3, timeout, mode);
        case "record-schema":
        {
            var s = await client.GetRecordSchemaAsync(target, uint.Parse(args[1]));
            Console.WriteLine($"RECSCHEMA subject={s.Subject} type={s.SchemaType} version={s.Version} id={s.SchemaId} derived={(s.Derived ? 1 : 0)}");
            Console.WriteLine($"TEXT_B64 {B64(s.Schema)}");
            return 0;
        }
        case "schema-register":
        {
            var r = await client.RegisterSchemaAsync(target.OrgId, target.InstanceId!, args[1], args[2], args[3],
                args.Length > 4 ? args[4] : null);
            Console.WriteLine($"REGISTERED subject={r.Subject} version={r.Version} ref_id={r.SchemaRefId} dedup={(r.Deduplicated ? 1 : 0)} status={r.HttpStatus}");
            return 0;
        }
        case "schema-get":
        {
            var s = await client.GetSchemaAsync(target.OrgId, target.InstanceId!, args[1], args.Length > 2 ? args[2] : "latest");
            Console.WriteLine($"SCHEMA subject={s.Subject} version={s.Version} ref_id={s.SchemaRefId}");
            Console.WriteLine($"TEXT_B64 {B64(s.SchemaText)}");
            return 0;
        }
        default:
            Console.Error.WriteLine($"unknown command '{cmd}'");
            return 64;
    }
}
catch (TentaBusException e)
{
    PrintError(e);
    return 1;
}
