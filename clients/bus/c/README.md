# TentaBus C client

`tentabus.h` / `tentabus.c`: a thin client for the TentaBus REST API (`/v1/bus`).
Depends only on the C standard library and libcurl (`curl-config` must be on the PATH).

Build the library object, the example and run the unit tests (no node needed):

    make -C clients/bus/c test

`make -C clients/bus/c` builds `build/example` only. Link your program with
`build/libtentabus.o` and `$(curl-config --libs)`.

Example (`build/example`) reads `TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`,
`TENTABUS_INSTANCE`, `TENTABUS_TOPIC`, plus optional `TENTABUS_GROUP` (consumer
group; a general API key must use `k:<key uid>` or `k:<key uid>.<name>`),
`TENTABUS_CREATE` (publish with `create_if_missing`) and `TENTABUS_COMMIT`
(`manual` default, or `auto`; `consume --commit manual|auto` overrides it). With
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

