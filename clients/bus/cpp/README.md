# TentaBus C++ client

`tentabus.hpp`: a header-only C++17 RAII wrapper over the C client in `../c`.
Needs a C and a C++ compiler and libcurl; nothing else.

Build the example and run the unit tests (no node needed):

    make -C clients/bus/cpp test

`make -C clients/bus/cpp` builds `build/example` only. In your own project compile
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
`SAME`, `OVERLAP` lines). The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).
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
