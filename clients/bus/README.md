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
