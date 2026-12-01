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
