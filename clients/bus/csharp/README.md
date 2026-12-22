# TentaBus C# client

`TentaBus/` is a `net8.0` library (`TentaBusClient` on `HttpClient`, BCL only);
`Example/` is a console program; `Tests/` is a dependency-free test program.
The example and tests set `RollForward=LatestMajor` so they also run where only a
newer .NET runtime is installed.

Build everything:

    dotnet build clients/bus/csharp/TentaBus.sln

Run the unit tests (no node needed; they use a stub `HttpMessageHandler`):

    dotnet run --project clients/bus/csharp/Tests

Run the example:

    dotnet run --project clients/bus/csharp/Example

It reads `TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`, `TENTABUS_INSTANCE`,
`TENTABUS_TOPIC`, optionally `TENTABUS_GROUP` (a general API key must use
`k:<key uid>` or `k:<key uid>.<name>`) and `TENTABUS_CREATE`. Commands are the same
as in `../c`. The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).

Example extras: `TENTABUS_COMMIT=manual|auto` (default `manual`; `--commit` on
`consume` overrides it). In manual mode `consume` commits after every poll that
returned records and prints `COMMITTED <partition>=<offset>[,...]`. The `reread
--group G [--wait-ms N]` command polls twice without committing (`READ1`, `READ2`,
`SAME 1` when both polls returned the same records), commits the first poll, polls
again (`READ3`, `OVERLAP <k>`, normally 0).

`TentaBusClient` offers `PublishAsync`, `ConsumeAsync`, `CommitAsync`,
`CommitRecordsAsync`, `GetRecordSchemaAsync`, `RegisterSchemaAsync` and
`GetSchemaAsync`. Failures throw `TentaBusException` with `HttpStatus` (0 for local
failures), `Code` (`error.code`, nested or flat error shape; `client_*` locally),
`ErrorMessage` and `RetryAfterSeconds`.

## Auto and manual commit

`ConsumeAsync(target, group, maxRecords, waitMs, commit)` always states `commit=`
on the wire. The default here is `CommitMode.Manual` (the server's own default is
`auto`).

- `CommitMode.Auto`: the server commits the returned records before it answers
  (at-most-once). A reply that never reaches the client loses those records for
  the group, on any node.
- `CommitMode.Manual`: the read commits nothing, so the same records come back
  until you commit (at-least-once). Duplicates are possible after a lost reply,
  a lost commit, or a leader change. Commit what you processed before the next
  poll; there is no pipelining within one group.

`CommitAsync(target, group, offsets)` posts `CommittedOffset(partition, nextOffset)`
pairs (next offset = last processed + 1, 1..1024 partitions, each once) and returns
the group's committed offset per partition after the call. A commit is idempotent
(a stale or repeated one changes nothing), so repeat it with the same offsets
after a 503 or a 504. `TentaBusClient.OffsetsToCommit(records)` computes
max(offset)+1 per partition (ordered by partition) and `CommitRecordsAsync` commits
exactly a consumed batch. A paused group answers 409 `bus_group_paused`. During a
rolling upgrade a manual read or commit may answer 503 `bus_not_leader` until all
nodes run the new build.

At-least-once across a leader failover needs the topic to use `acks=quorum` or
`acks=all`. With `acks=leader`, records that had not yet reached a replica can
be skipped after a failover (this affects `commit=auto` too).

Body requests always carry `Content-Length` (never chunked). Keep the read timeout
(`Timeout`, default 30 s) above `wait_ms` plus about 5 s.

## TLS

Nodes usually serve HTTPS with a self-signed certificate, which the default
client refuses. Give it the certificate to trust:

```csharp
using var client = new TentaBusClient(url, key, new TlsOptions(CaFile: "ca.pem"));
```

`CaFile` is a PEM file with the node's CA certificate(s) or its own self-signed
certificate. The server chain must end in one of those roots; the host name is
still checked and revocation is not. An unreadable or empty file throws
`TentaBusException` with code `client_tls_config`.

`new TlsOptions(Insecure: true)` accepts any certificate. **Development only**:
it removes protection against a man in the middle. The example reads
`TENTABUS_CA_FILE` and `TENTABUS_INSECURE=1` (it warns on stderr when insecure);
`run-interop.sh` passes both through.

## Rate limits and retries (429, 503, 504)

`429 rate_limit_exceeded` and `503` (`bus_not_leader`, `bus_not_enough_replicas`,
`bus_partition_unavailable`) mean nothing was done, so any request can simply be
repeated after the `Retry-After` the exception carries (`RetryAfterSeconds`, -1
when absent). `504 bus_forward_outcome_unknown` may have been carried out: only a
commit (idempotent) is repeated; repeating a publish may store the records twice,
even on a topic with an idempotency key. `RetryPolicy.RetryDelayMs(status, code,
retryAfterSeconds, attempt, isCommit)` makes that decision (wait the header value,
1 s when absent, at most 30 s, at most 5 retries; -1 = do not retry; never for the
code `bus_partially_published`, whatever its status). The example wraps publish,
consume and commit in that loop and logs `RETRY status=.. wait_ms=..` to stderr.
The overload of earlier releases without `code` is kept, marked `[Obsolete]`; it
goes by the status alone.

A publish can fail after part of it was stored: some partitions stored their
records, a record the topic schema rejected was written to the topic's DLQ, or
the topic's idempotency key dropped a record as a duplicate. The node answers
500 `bus_partially_published` without `Retry-After`.
`PartialPublish.From(exception, count)` reads `error.record_states` into the fate
of each of the `count` records sent (`RecordFate.Stored`, `NotStored`,
`Uncertain`, `Diverted` to the DLQ, `Duplicate`), plus `Cause` and `CauseStatus` of the step
that failed. Send only the `NotStored` records again, and only when
`RetryPolicy.RetryDelayMs(CauseStatus, Cause, -1, attempt, false)` allows it; the
example does this and prints `PARTIAL ...` on stderr. A `Diverted` record is never
sent again: its copy is in the DLQ (the example prints `DLQ n`). Nor is a
`Duplicate` record: its key is already stored or an earlier record of the call
carries it, and a resend can reach a partition leader whose dedup store lacks
the key (the example prints `DUPLICATE n`). `Uncertain`
records are left to the caller: sending them again may store them twice, and the
topic's idempotency key does not cover them (the example prints `UNCERTAIN n` and
exits with 5).
