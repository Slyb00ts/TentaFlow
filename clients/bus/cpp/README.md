# TentaBus C++ client

`tentabus.hpp`: a header-only C++17 RAII wrapper over the C client in `../c`.
Needs a C and a C++ compiler and libcurl; nothing else.

Build and run the unit tests (no node needed):

    make -C clients/bus/cpp test

`make -C clients/bus/cpp` (target `all`) builds `build/example` and
`build/test_tentabus`; `make test` builds the same and then runs the tests, so it
leaves `build/example` in place (`run-interop.sh` with `SKIP_BUILD=1` relies on
that). In your own project compile
`../c/tentabus.c` as C, include `tentabus.hpp` and link libcurl.

`tentabus::Client` offers `publish`, `consume` (one long-poll read), `commit`,
`commit_records`, `record_schema`, `register_schema` and `get_schema`. Failures throw `tentabus::Error` with `http_status`, `code`
(`error.code`, nested or flat error shape), `message` and `retry_after_s`;
`code` is `client_*` and `http_status` 0 for local failures.

The example reads `TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`,
`TENTABUS_INSTANCE`, `TENTABUS_TOPIC` and optionally `TENTABUS_GROUP` (a general
API key must use `k:<key uid>` or `k:<key uid>.<name>`) and `TENTABUS_CREATE`;
commands, `TENTABUS_COMMIT=manual|auto` (default manual), `consume --commit
manual|auto` and `reread` are the same as in `../c` (same `COMMITTED`, `READ1..3`,
`SAME`, `OVERLAP` lines), as are `TENTABUS_CA_FILE` and `TENTABUS_INSECURE=1`
(development only, see TLS). The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).
## Delivery modes

`consume(target, group, max_records, wait_ms, CommitMode mode = CommitMode::Manual)`
always sends `commit=manual` or `commit=auto`:

- `CommitMode::Manual`: the read commits nothing; the same records come back
  until you commit. **At-least-once**: duplicates are possible after a lost
  reply, a lost commit or a leader change. Commit what you processed before the
  next poll; do not pipeline polls in one group.
- `CommitMode::Auto`: the node commits before it replies. **At-most-once**: a
  lost reply loses the records for the group on any node.

At-least-once across a leader failover also needs the topic to use `acks=quorum`
or `acks=all`. With `acks=leader` the records the old leader had not replicated
can be skipped after a failover (this affects the auto mode too).

## TLS

Nodes commonly serve HTTPS with a certificate issued by their own CA, which the
system store does not know. Trust that CA explicitly:

    client.set_ca_file("/path/to/node-ca.pem");

An empty path throws `std::invalid_argument`; a wrong path shows up as a
transport `Error` on the first request. `client.set_insecure(true)` turns
certificate and host name verification off. **It is for development only**: it
removes all protection against a man in the middle, so never use it against a
production node (the example prints a warning when `TENTABUS_INSECURE=1`).
`client.tls_settings()` reads the settings back.

## Rate limits and retries

HTTP 429 `rate_limit_exceeded` (per-key limit) and 503 (`bus_not_leader`,
`bus_not_enough_replicas`, `bus_partition_unavailable`; nothing was applied)
carry `Retry-After` (`Error::retry_after_s`); a commit that answers 504 may be
repeated because it is idempotent. `RetryDelayMs(status, code, retry_after_s,
attempt, idempotent)` returns how long to wait before retry number `attempt` (0 =
first) or -1 for "do not retry": 1 s when no `Retry-After` is given, one wait
capped at 30 s, at most 5 retries; 504 only when `idempotent`; never for
400/403/404/409/500, and never for the code `bus_partially_published` whatever
its status. The example loops (publish, consume, commit) use it and log `RETRY
status=N wait_ms=M` to stderr. A publish that ended in 504 is not retried: its
outcome is unknown, and repeating it may store the records twice even on a topic
with an idempotency key. The overload of earlier releases without `code` is kept,
marked `[[deprecated]]`; it goes by the status alone.

A publish can fail after part of it was stored: some partitions stored their
records, a record the topic schema rejected was written to the topic's DLQ, or
the topic's idempotency key dropped a record as a duplicate. The node answers
500 `bus_partially_published` without `Retry-After`.
`ParsePartialPublish(error, count)` reads `error.record_states` into the fate of
each of the `count` records sent (`RecordFate::Stored`, `NotStored`,
`Uncertain`, `Diverted` to the DLQ, `Duplicate`), plus `cause` and `cause_status` of the step
that failed. Send only the `NotStored` records again, and only when
`RetryDelayMs(cause_status, cause, -1, attempt, false)` allows it; the example
does this and prints `PARTIAL ...` on stderr. A `Diverted` record is never sent
again: its copy is in the DLQ (the example prints `DLQ n`). Nor is a `Duplicate`
record: its key is already stored or an earlier record of the call carries it,
and a resend can reach a partition leader whose dedup store lacks the key (the
example prints `DUPLICATE n`). `Uncertain` records
are left to the caller: sending them again may store them twice, and the topic's
idempotency key does not cover them (the example prints `UNCERTAIN n` and exits
with 5).

Committing:

    std::vector<PartitionOffset> Client::commit(const Target&, const std::string& group,
                                                const std::vector<PartitionOffset>&);
    std::vector<PartitionOffset> Client::commit_records(const Target&, const std::string& group,
                                                        const std::vector<ConsumedRecord>& batch);
    std::vector<PartitionOffset> OffsetsFromRecords(const std::vector<ConsumedRecord>&);

`PartitionOffset::offset` is the next offset to read (last processed + 1),
64-bit. `commit` sends 1..1024 offsets (each partition once) and returns the
committed offset per partition. It is idempotent: repeat it after 503
(`retry_after_s`) or 504 (`bus_forward_outcome_unknown`); 409 `bus_group_paused`
means the group is paused. `OffsetsFromRecords` computes max(offset)+1 per
partition, ascending; `commit_records` commits exactly what a batch contained
(an empty batch sends nothing).

Request bodies always carry a `Content-Length`. Keep the client timeout
(`set_timeout`, default 30 s) above `wait_ms` plus about 5 s.
