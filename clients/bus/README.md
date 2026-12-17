# TentaBus REST clients

Thin clients for the TentaBus REST API (`/v1/bus`, described in the node's
`/openapi.json` and `/docs`) in C, C++, Java and C#, each with a runnable example
and unit tests that need no node. See the README of each language.

`run-interop.sh` builds all four and, against a live node, makes every client
publish a tagged batch and every client read all batches back (exact content
check), the commit modes (every client reads with `commit=manual` and commits,
reads once with `commit=auto`, and an uncommitted manual read must repeat until
it is committed), plus one wrong-key request per client. Required environment:
`TENTABUS_URL`, `TENTABUS_KEY`, `TENTABUS_ORG`, `TENTABUS_INSTANCE`,
`TENTABUS_TOPIC`; optional `TENTABUS_GROUP` (a general API key must use
`k:<key uid>`), `TENTABUS_CREATE`, `TENTABUS_INTEROP_REGISTRY=1` (also cross-read
registry schemas; the key needs a `bus_schema_registry` read+write scope),
`INTEROP_LANGS`, `SKIP_BUILD=1`. The key uid is the `key_id` returned when the general key is created (also shown in the key list and in the TentaBus "key issued" window).

`test/fake_node.py` is an in-memory stand-in that follows the documented route
behaviour; it only smoke-tests the script and the clients, it is not the node.
`test/partial_publish.sh` runs every example's publish loop against it on a
publish answered 500 `bus_partially_published`: only the records no node stored
are sent again, and uncertain ones are left to the caller (no node needed).

## Wire notes

- Body requests (publish, commit, schema register, set compatibility) are sent with a
  `Content-Length` (never chunked); the server answers 411 `length_required`
  without it and 413 `request_too_large` above its request limit.
- Consume has two delivery modes, selected with `commit=` on the query. The
  clients default to `manual`: the read commits nothing, the client commits what
  it processed with the commit call (`POST .../commit`), and a read that was
  not committed returns the same records again (at-least-once; duplicates are
  possible after a lost reply, a lost commit or a leader change). `auto` (the
  wire default) commits before the response is sent: a response that does not
  reach the client loses those records for the group, on any node
  (at-most-once). In both modes keep the client read timeout above `wait_ms`
  plus about 5 s (cluster forwarding margin). No pipelining within one group:
  commit before the next poll.
- During a cluster upgrade a leader without the commit support makes `manual`
  reads and commits answer 503 `bus_not_leader` (with `Retry-After`) until all
  nodes are upgraded.
- 64-bit fields (`offset`, `timestamp_ms`, `schema_id` up to 4294967295) are
  parsed as 64-bit integers in all four clients.

## TLS

Nodes serve HTTPS, by default with a self-signed certificate. Every client has
a CA file option (a PEM file with the CA, or with the node's self-signed
certificate) and an explicit insecure option. The examples read them from
`TENTABUS_CA_FILE=<pem path>` and `TENTABUS_INSECURE=1`; `run-interop.sh`
passes them through. `TENTABUS_INSECURE=1` switches certificate verification
off and is for development only: the client then no longer checks who it talks
to, and the API key can be read by anything posing as the node.

## Rate limits and retries

The `/v1` gate answers 429 `rate_limit_exceeded` (with `Retry-After`) when a
key sends too many requests, and the cluster answers 503 (with `Retry-After`)
while a partition has no leader. The libraries expose `Retry-After` in the
error (`retry_after`); the examples wait that long (1 s when absent, at most
30 s per wait) and retry up to 5 times on 429 and 503, and on 504 for a commit
(a commit is idempotent). Publishing is not retried after a 504: its outcome is
unknown, and a repeat may store the records twice even on a topic with an
idempotency key.

A publish can fail after part of it was stored: some partitions stored their
records, a record the topic schema rejected was written to the topic's DLQ, or
the topic's idempotency key dropped a record as a duplicate. The node then
answers 500 `bus_partially_published` without `Retry-After`, and the retry
policies never repeat it. Each library reads the error into one fate per record
sent (stored, not stored, uncertain, diverted to the DLQ, duplicate) from
`error.record_states`, and the examples send again only the records no node
stored, when `error.cause_status` is 429 or 503. A record in the DLQ is never
sent again (that would write a second copy; the examples print `DLQ n`), and
neither is a duplicate: its key is already stored or an earlier record of the
call carries it, and a resend can reach a partition leader whose dedup store
lacks the key and store it twice (the examples print `DUPLICATE n`). A library
of an earlier release reads `duplicate` as uncertain and does not send it
again either. Uncertain records are left to the caller: sending them again may store them
twice, and the topic's idempotency key does not cover them. See
`docs/BUS_REST_INTEGRACJA.md` (Polish) for the full contract.

The retry helper of earlier releases, which goes by the status alone, is kept
for compatibility and marked deprecated (in C it keeps its old name
`tb_retry_delay_ms`; the form that takes the error code is
`tb_error_retry_delay_ms`).

`test/partial_publish.sh` runs every example against `test/fake_node.py`,
which replays the answers in `test/answers` recorded from a node by
`tentaflow-core`'s REST tests.
