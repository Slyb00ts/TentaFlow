# TentaBus Java client

Package `tentabus`: `TentaBusClient` on `java.net.http`, JDK only (Java 17+; no
Maven or Gradle). Publish is NDJSON; consume is a stateless long-poll, committed
automatically or manually (see below).

Build with `javac` and run the unit tests (no node needed; they use a local
`com.sun.net.httpserver` stub):

    make -C clients/bus/java test

`make -C clients/bus/java` compiles to `out/classes`. Run the example:

    java -cp clients/bus/java/out/classes example.Example

It reads `TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`, `TENTABUS_INSTANCE`,
`TENTABUS_TOPIC`, optionally `TENTABUS_CA_FILE` / `TENTABUS_INSECURE` (see TLS), `TENTABUS_COMMIT` (`manual`, the default, or `auto`;
also `--commit` on `consume`), `TENTABUS_GROUP` (a general API key must use
`k:<key uid>` or `k:<key uid>.<name>`) and `TENTABUS_CREATE`. Commands are the same
as in `../c`. The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).

Failures throw `TentaBusException` with `httpStatus()` (0 for local failures),
`code()` (`error.code`, nested or flat error shape; `client_*` locally),
`errorMessage()` and `retryAfterSeconds()`.

## Commit modes

`consume(target, group, maxRecords, waitMs)` reads in `CommitMode.MANUAL` (the
default of this client; `consume(..., CommitMode.AUTO)` selects the other). The
query always carries `commit=manual` or `commit=auto` (the server's own default
is `auto`).

- **auto**: the server commits the returned offsets before it replies
  (at-most-once). A reply that never reaches the client loses those records
  for the group, on any node.
- **manual**: nothing is committed by the read; the same records come back
  until committed (at-least-once). Duplicates are possible after a lost reply,
  a lost commit, or a leader change. Commit what you processed before the next
  poll: there is no pipelining within one group.

`commit(target, group, offsets)` posts `{"offsets":[{"partition","offset"}]}`
(`offset` = last processed + 1) and returns the group's committed offsets after
the call. `TentaBusClient.offsetsToCommit(records)` computes max offset + 1 per
partition (sorted by partition) and `commitRecords(target, group, records)`
commits exactly that. A commit is idempotent (a stale offset is a no-op), so
repeat it with the same offsets after a 503 or 504. Errors include 409
`bus_group_paused` and 400 for an offset beyond the readable end.

At-least-once across a leader failover needs the topic to use `acks=quorum` or
`acks=all`. With `acks=leader`, records that had not yet reached a replica can
be skipped after a failover (this affects `commit=auto` too).

Body requests always carry `Content-Length` (never chunked). Keep the read
timeout (`setTimeout`) above `wait_ms` plus about 5 s (cluster forwarding
margin); the default is 30 s.

The example `consume` command in manual mode commits after every poll that
returned records and prints `COMMITTED <partition>=<offset>[,...]`. The
`reread --group G [--wait-ms N]` command polls twice without committing, commits
the first poll, polls again, and prints `READ1/READ2/SAME/COMMITTED/READ3/OVERLAP`.

## TLS

Nodes serve HTTPS, usually with a self-signed certificate; the JDK trust store
rejects it (`PKIX path building failed`, reported as `client_transport`). Pass
`TlsOptions` to the constructor:

    new TentaBusClient(url, key, TlsOptions.caFile("/path/node-ca.pem"));

`caFile` trusts exactly the certificates in that PEM file (the CA, or the node's
own certificate) and still checks the host name, so the certificate must name the
host used in the URL. An unreadable or non-PEM file throws `TentaBusException`
with code `client_tls_config`. `TlsOptions.insecure()` accepts any certificate
for any host: **development only**, it protects against nothing. The example
reads `TENTABUS_CA_FILE` (PEM path) and, for development only, `TENTABUS_INSECURE=1`
(prints a warning on stderr).

## Rate limits and transient errors

A node answers 429 `rate_limit_exceeded` (per-key limit) and 503 (no leader, too
few replicas, cluster upgrade) with `Retry-After`; nothing was done, so repeat the
request after that many seconds. `Retry.delayMs(status, code, retryAfterSeconds,
retriesDone, isCommit)` returns the wait in milliseconds (1 s when the header is
absent, one wait capped at 30 s) or -1 when the status is final; at most
`Retry.MAX_RETRIES` (5) retries. A 504 is retried only for a commit (idempotent):
repeating a publish after it may store the records twice, even on a topic with an
idempotency key. The code `bus_partially_published` is never retried, whatever
its status. The example's publish, consume and commit calls do this and print
`RETRY status=N wait_ms=M` on stderr. The overload of earlier releases without
`code` is kept, marked `@Deprecated`; it goes by the status alone.

A publish can fail after part of it was stored: some partitions stored their
records, a record the topic schema rejected was written to the topic's DLQ, or
the topic's idempotency key dropped a record as a duplicate. The node answers
500 `bus_partially_published` without `Retry-After`.
`PartialPublish.of(exception, count)` reads `error.record_states` into the fate
of each of the `count` records sent (`STORED`, `NOT_STORED`, `UNCERTAIN`,
`DIVERTED` to the DLQ, `DUPLICATE`), plus `cause()` and `causeStatus()` of the step that
failed. Send only the `NOT_STORED` records again, and only when
`Retry.delayMs(causeStatus, cause, -1, retriesDone, false)` allows it; the
example does this and prints `PARTIAL ...` on stderr. A `DIVERTED` record is
never sent again: its copy is in the DLQ (the example prints `DLQ n`). Nor is a
`DUPLICATE` record: its key is already stored or an earlier record of the call
carries it, and a resend can reach a partition leader whose dedup store lacks
the key (the example prints `DUPLICATE n`). `UNCERTAIN` records are left to the caller: sending them again may store them
twice, and the topic's idempotency key does not cover them (the example prints
`UNCERTAIN n` and exits with 5).
