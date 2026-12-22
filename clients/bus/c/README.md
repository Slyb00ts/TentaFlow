# TentaBus C client

`tentabus.h` / `tentabus.c`: a thin client for the TentaBus REST API (`/v1/bus`).
Depends only on the C standard library and libcurl (`curl-config` must be on the PATH).

Build and run the unit tests (no node needed):

    make -C clients/bus/c test

`make -C clients/bus/c` (target `all`) builds `build/libtentabus.o`, `build/example`
and `build/test_tentabus`; `make test` builds the same and then runs the tests, so
it leaves `build/example` in place (`run-interop.sh` with `SKIP_BUILD=1` relies on
that). Link your program with `build/libtentabus.o` and `$(curl-config --libs)`.

Example (`build/example`) reads `TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`,
`TENTABUS_INSTANCE`, `TENTABUS_TOPIC`, plus optional `TENTABUS_GROUP` (consumer
group; a general API key must use `k:<key uid>` or `k:<key uid>.<name>`),
`TENTABUS_CREATE` (publish with `create_if_missing`), `TENTABUS_COMMIT`
(`manual` default, or `auto`; `consume --commit manual|auto` overrides it),
`TENTABUS_CA_FILE` (PEM CA to trust, see TLS) and `TENTABUS_INSECURE=1`
(development only, see TLS). With
no arguments it publishes three records and reads them back; other commands:
`publish`, `consume`, `reread --tag T --group G [--timeout S] [--wait-ms N]`,
`badkey`, `record-schema <id>`, `schema-register <subject> <type> <text>
[compat]`, `schema-get <subject> [version]`. In manual mode `consume` commits
after every poll that returned records and prints `COMMITTED
<partition>=<offset>[,...]`. `reread` polls twice without committing (`READ1`,
`READ2`, `SAME`), commits the first batch (`COMMITTED`), polls again (`READ3`,
`OVERLAP`); it fails with `client_empty` when the first poll is empty. The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).

API summary: `tb_publish` (NDJSON batch), `tb_consume` (stateless long-poll, manual
or auto commit), `tb_commit`, `tb_commit_records`, `tb_get_record_schema`,
`tb_schema_register`, `tb_schema_get`. Every call returns a `tb_status`;
`TB_ERR_HTTP` fills `tb_error` with the HTTP status, `error.code` (nested or flat
error shape), the message and `Retry-After`. An uninitialised
`tb_error` is fine: it is overwritten by each call, so call
`tb_error_clear` after an error. One `tb_client` per thread.

## Delivery modes

`tb_consume` takes a `tb_commit_mode` and always sends `commit=manual` or
`commit=auto`:

- `TB_COMMIT_MANUAL`: the read commits nothing, so the same records come back
  until you commit. This is **at-least-once**: duplicates are possible after a
  lost reply, a lost commit or a leader change. Commit what you processed before
  the next poll, and do not pipeline polls in one group.
- `TB_COMMIT_AUTO`: the node commits the offsets before it replies. This is
  **at-most-once**: if the reply is lost, the records are gone for the group on
  any node.

At-least-once across a leader failover also needs the topic to use `acks=quorum`
or `acks=all`. With `acks=leader` the records the old leader had not replicated
can be skipped after a failover (this affects the auto mode too).

Every call that takes a `tb_error *err` initialises it first (also on an argument
error), so an uninitialised struct is fine; call `tb_error_clear` afterwards.
`curl_global_init` runs once via `pthread_once` on POSIX; on Windows call it
yourself before the first `tb_client_new`.

## TLS

Nodes commonly serve HTTPS with a certificate issued by their own CA, which the
system store does not know. Trust that CA explicitly:

    tb_client_set_ca_file(c, "/path/to/node-ca.pem");   /* CURLOPT_CAINFO */

`TB_ERR_ARG` for a NULL client or an empty path; a wrong path shows up as a
`TB_ERR_TRANSPORT` on the first request. `tb_client_set_insecure(c, 1)` turns
certificate and host name verification off. **It is for development only**: it
removes all protection against a man in the middle, so never use it against a
production node (the example prints a warning when `TENTABUS_INSECURE=1`).
`tb_client_tls_settings` reads the settings back.

## Rate limits and retries

HTTP 429 `rate_limit_exceeded` (per-key limit) and 503 (`bus_not_leader`,
`bus_not_enough_replicas`, `bus_partition_unavailable`; nothing was applied)
carry `Retry-After`; a commit that answers 504 may be repeated because it is
idempotent. `tb_error_retry_delay_ms(status, code, retry_after_s, attempt,
idempotent)` returns how long to wait before retry number `attempt` (0 = first)
or -1 for "do not retry": 1 s when no `Retry-After` is given, one wait capped
at 30 s, at most 5 retries; 504 only when `idempotent`; never for
400/403/404/409/500, and never for the code `bus_partially_published` whatever
its status. The example loops (publish, consume, commit) use it and log `RETRY
status=N wait_ms=M` to stderr. A publish that ended in 504 is not retried: its
outcome is unknown, and repeating it may store the records twice even on a
topic with an idempotency key. `tb_retry_delay_ms(status, retry_after_s,
attempt, idempotent)` of earlier releases keeps its signature and answer: it
goes by the status alone and cannot tell a partly stored publish from a plain
503, so new code calls `tb_error_retry_delay_ms`.

A publish can fail after part of it was stored: some partitions stored their
records, a record the topic schema rejected was written to the topic's DLQ, or
the topic's idempotency key dropped a record as a duplicate. The node answers
500 `bus_partially_published` without `Retry-After`.
`tb_parse_partial_publish(err, count, &out)` reads `error.record_states` into
the fate of each of the `count` records sent (`TB_RECORD_STORED`,
`TB_RECORD_NOT_STORED`, `TB_RECORD_UNCERTAIN`, `TB_RECORD_DIVERTED` to the
DLQ, `TB_RECORD_DUPLICATE`), plus `cause` and `cause_status` of the step that failed. Send only the
`TB_RECORD_NOT_STORED` records again, and only when
`tb_error_retry_delay_ms(out.cause_status, out.cause, -1, attempt, 0)` allows
it; the example does this and prints `PARTIAL ...` on stderr. A
`TB_RECORD_DIVERTED` record is never sent again: its copy is in the DLQ (the
example prints `DLQ n`). Nor is a `TB_RECORD_DUPLICATE` record: its key is
already stored or an earlier record of the call carries it, and a resend can
reach a partition leader whose dedup store lacks the key (the example prints
`DUPLICATE n`). `TB_RECORD_UNCERTAIN` records are left to the caller:
sending them again may store them twice, and the topic's idempotency key does
not cover them (the example prints `UNCERTAIN n` and exits with 5).

Committing:

    tb_status tb_commit(tb_client *c, const tb_target *t, const char *group,
                        const tb_offset *offsets, size_t count,
                        tb_commit_result *out, tb_error *err);
    tb_status tb_commit_records(tb_client *c, const tb_target *t, const char *group,
                                const tb_consume_result *batch,
                                tb_commit_result *out, tb_error *err);
    tb_status tb_offsets_from_records(const tb_record_out *records, size_t count,
                                      tb_offset **out, size_t *out_count);

`tb_offset.offset` is the next offset to read (last processed + 1), 64-bit.
`tb_commit` sends 1..1024 offsets, each partition once, and returns the committed
offset per partition (`tb_commit_result_clear` frees it). A commit is idempotent:
repeat the same call after 503 (`Retry-After`) or 504
(`bus_forward_outcome_unknown`); 409 `bus_group_paused` means the group is paused.
`tb_offsets_from_records` computes max(offset)+1 per partition, ascending by
partition (free `*out`); `tb_commit_records` commits exactly what a batch
contained and sends nothing for an empty batch.

Request bodies are always sent with a `Content-Length` (never chunked). Set the
client timeout (`tb_client_set_timeout`, default 30 s) above `wait_ms` plus about
5 s.

