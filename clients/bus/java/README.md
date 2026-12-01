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
`TENTABUS_TOPIC`, optionally `TENTABUS_COMMIT` (`manual`, the default, or `auto`;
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
