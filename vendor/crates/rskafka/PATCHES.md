# Local patches to rskafka 0.6.0

This directory is `rskafka` 0.6.0 as published on crates.io (copied from the Cargo registry), plus the
changes below. The workspace uses it through `[patch.crates-io.rskafka]` in the root `Cargo.toml`; the
only user is `tentaflow-core` (`bus/bridge/kafka/`), outside iOS and Android. Every patch is marked in
the code with `// TentaFlow patch Pn: <why>` and has a test in the crate.

`scripts/check-vendored-rskafka.py` compares this directory with the registry copy and fails on any
difference outside the files listed here.

Differences that are not patches:

- Removed: `tests/` (upstream integration tests need a live broker and the dev dependencies `rdkafka`,
  `j4rs`, `criterion`, `dotenvy`, `uuid`), `benches/`, `rust-toolchain.toml` (a standalone `cargo test` here
  would install Rust 1.85), `.circleci/`, `.github/`.
- Added: `tests/tentaflow_live.rs`, the live checks of the patches (see "Live check" below).
- `Cargo.toml` and `Cargo.toml.orig`: `compression-lz4` uses `lz4_flex` (patch P6), `socket2` is added for TCP
  keep-alive (patch P1); the dev dependencies and `[[test]]`/`[[bench]]`
  tables of the removed files and the `[profile.*]` tables (ignored in a dependency) are dropped.
- `Cargo.lock` is not part of the vendored files (it is ignored by git; a standalone test run creates it).

## How to run the tests

The directory is excluded from the workspace (`exclude = ["vendor", ...]`), so it is tested on its own,
with the shared target directory of the repository (run from the repository root):

```sh
cargo test -j 2 --manifest-path vendor/crates/rskafka/Cargo.toml --lib --features transport-tls
```

The default features (all four compression codecs) stay on. Without `TENTAFLOW_KAFKA_BOOTSTRAP` the live
tests do nothing. All 184 unit tests of the crate pass (the upstream ones that need no broker plus the tests
of the patches).

## Online checks before vendoring (K0, 5 December 2026)

Done with `curl` against public APIs, no personal data sent.

### 1. Versions and maintenance

| What | Result | Source |
|---|---|---|
| `rskafka` latest release | 0.6.0, 2025-03-20, MSRV 1.85 (workspace has 1.88), `MIT OR Apache-2.0`, not yanked. Older: 0.5.0 (2023-08-11). Nothing newer to vendor. | https://crates.io/api/v1/crates/rskafka |
| `rskafka` repository | `main` is alive: last commit 2026-11-23 (`chrono` to `jiff`, #312), last push 2026-11-30; unreleased commits since 0.6.0 include `ClientBuilder::tcp_nodelay` (#306), invalidation of cached metadata without a leader (#303), request timeout that includes the send (#300), `zstd` 0.14 (#301), `parking_lot` 0.13 (#307). No release was cut, so 0.6.0 is the vendored base; `main` was not taken (it moves `chrono` to `jiff` and bumps dependencies that the lockfile does not have). | https://github.com/influxdata/rskafka/commits/main |
| `rskafka` open items that touch us | PR #297 (control batch records are wrapped in a `Record` envelope; same defect as patch P4, `Unknown control batch record version: 8192`); PR #313 and issue #309 (`lz4_flex` instead of `lz4`; same change as P6); issue #304 (TLS 1.2: requests hang when rustls exhausts AES-GCM keys, no proactive reconnect; applies to TLS 1.2 only, TLS 1.3 is the rustls default of our config); issue #285 (no TCP keep-alive). No open issue or PR about Kafka 4.x. | https://github.com/influxdata/rskafka/issues , https://github.com/influxdata/rskafka/pull/297 , https://github.com/influxdata/rskafka/pull/313 |
| `rsasl` latest release | 2.3.1, 2026-04-23, MSRV 1.65, `Apache-2.0 OR MIT`, not yanked (2.3.0 the same day, 2.2.1 2026-02-10, 2.2.0 2024-10-15). Locked: 2.3.1. | https://crates.io/api/v1/crates/rsasl |
| `rsasl` repository | Moved from GitHub (archived mirror) to Codeberg in 2026-04; active: commits 2026-08-31 port PLAIN, SCRAM-SHA-* and ANONYMOUS to the v3 setup (development branch); 15 open issues, the newest from 2024-10, none about SCRAM-SHA-256/512 or PLAIN. | https://codeberg.org/dequbed/rsasl , https://codeberg.org/api/v1/repos/dequbed/rsasl |

### 2. Protocol versions in Kafka 4.x and the plan for 5.0

rskafka uses Produce 3-7, Fetch 4, Metadata 0-4 (now 0-8, P7), ListOffsets 0-3, SaslHandshake,
SaslAuthenticate, ApiVersions (negotiated: the highest version both sides know).

- KIP-896 (Kafka 4.0, status adopted) removed Produce v0-2, Fetch v0-3 and ListOffsets v0. It removed no
  Metadata version. https://cwiki.apache.org/confluence/display/KAFKA/KIP-896%3A+Remove+old+client+protocol+API+versions+in+Kafka+4.0
- `validVersions` in the message schemas, tag `4.4.0` and `trunk` (`gradle.properties`: `4.5.0-SNAPSHOT`),
  read from https://github.com/apache/kafka/tree/4.4.0/clients/src/main/resources/common/message and
  https://github.com/apache/kafka/tree/trunk/clients/src/main/resources/common/message :

  | API | 4.4.0 | trunk (4.5.0-SNAPSHOT) |
  |---|---|---|
  | Produce | 3-13 | 3-14 |
  | Fetch | 4-18 | 4-19 |
  | Metadata | 0-13 | 0-13 |
  | ListOffsets | 1-11 | 1-11 |
  | SaslHandshake | 0-1 | 0-1 |
  | SaslAuthenticate | 0-3 | 0-3 |
  | ApiVersions | 0-6 | 0-6 |

  No `deprecatedVersions` in any of these files.
- The KIP index (https://cwiki.apache.org/confluence/display/KAFKA/Kafka+Improvement+Proposals) lists no
  KIP that removes more protocol versions in 5.0 (the 5.0 items are KIP-1067 ReplicaVerificationTool,
  KIP-1244 streams-scala, KIP-1274 classic rebalance protocol for the consumer). The only recent protocol
  change is KIP-1313 (request header v3, new unstable versions of ApiVersions, Fetch, Produce; old versions
  stay).

**Conclusion:** Fetch v4, Metadata 0-4 and Produce 3-7 are valid in 4.4.0 and in trunk, ListOffsets v0 was
removed in 4.0 but rskafka negotiates v3. P4 therefore does **not** lift Fetch to v11. Fetch v4 stays the
only version; `log_start_offset` (v5+) is not read. Re-check when Kafka 5.0 is announced.

### 3. lz4 frame against the tools of Kafka

Round trip with Apache Kafka 4.4.0 (KRaft, one node, tarball from downloads.apache.org, JDK 27), done on
macOS arm64, with the patched crate (P6):

- `kafka-console-producer --compression-codec lz4` wrote 100 records to a topic (`kafka-dump-log`:
  `compresscodec: lz4`, `isvalid: true`); `PartitionClient::fetch` read all 100 with the right content.
- `PartitionClient::produce(.., Compression::Lz4)` wrote 50 records (`kafka-dump-log`: `compresscodec: lz4`,
  `isvalid: true`); `kafka-console-consumer --from-beginning` printed all 50 with their headers.
- Round trip of all five codecs (none, gzip, lz4, snappy, zstd) through the broker, 2 records each, one
  of 5000 bytes.

K-D2 condition met: no `lz4-sys` in the lockfile.

### 4. crc32c hardware instructions

`crc32c` 0.6.8 (locked) chooses at run time: `is_x86_feature_detected!("sse4.2")` on x86_64 and
`std::arch::is_aarch64_feature_detected!("crc")` on aarch64 (compiled in when `build.rs` finds rustc >= 1.80,
the toolchain here is 1.98), otherwise the table based software path. No compile-time-only selection.
Source: `crc32c-0.6.8/src/lib.rs:50-64`, `build.rs`. (0.6.9 exists since 2026-11-02; not needed.)

### 5. auto.create.topics.enable and Metadata `allow_auto_topic_creation`

- Default of the broker setting is `true` in Kafka 4.2 docs: https://kafka.apache.org/42/configuration/broker-configs/
- Kafka 4.4.0 `KafkaApis.scala` creates topics only when `metadataRequest.allowAutoTopicCreation &&
  config.autoCreateTopicsEnable` (lines 931 and 967), so the flag is honoured by the broker:
  https://github.com/apache/kafka/blob/4.4.0/core/src/main/scala/kafka/server/KafkaApis.scala
- Upstream rskafka writes `true` for `allow_auto_topic_creation: None` (`messages/metadata.rs`). Live, with
  `auto.create.topics.enable=true` and the patched client: a partition client and a metadata question for a
  missing topic returned `UnknownTopicOrPartition` and the topic did not exist afterwards (P3).

### 6. Redpanda

Redpanda 26.2.2 (2026-08-22, https://github.com/redpanda-data/redpanda/releases): Metadata `validVersions`
0-12 and the handler fills `topic_authorized_operations` when `include_topic_authorized_operations` is set
and honours `allow_auto_topic_creation` (`src/v/kafka/server/handlers/metadata.cc`, lines 336 and 464);
DeleteRecords 0-2; Fetch 0-13, Produce 0-8, ListOffsets 0-6, SaslAuthenticate 0-2
(`src/v/kafka/protocol/schemata/*_request.json`); SCRAM-SHA-256 and SCRAM-SHA-512 documented
(https://docs.redpanda.com/current/manage/security/authentication/). **Not run live:** there is no Redpanda
for macOS (K-D11, optional Linux profile, no verdict).

### 7. apache/kafka 4.4.0 image

Docker Hub registry, tag `4.4.0`: multi-arch index digest
`sha256:833b867a9585a141da455dc2b57431c65cbccb27f11c91f694444cca9f777e0f`; linux/amd64
`sha256:76af3d0116abbb33b4cd964af410d4921c33d1f663e7a95d5453a9c35a84869b`; linux/arm64
`sha256:77b56ddfb7104fc5814a3d0127fcff49983220c7c7ad9bfc1f0af4d439228329` (read with a pull token from
`registry-1.docker.io/v2/apache/kafka/manifests/4.4.0`). Several listeners with SASL through environment
variables are the documented way: the official examples `docker/examples/docker-compose-files/single-node/sasl_plaintext`
and `.../ssl` set `KAFKA_LISTENERS`, `KAFKA_ADVERTISED_LISTENERS`, `KAFKA_LISTENER_SECURITY_PROTOCOL_MAP`,
`KAFKA_SASL_ENABLED_MECHANISMS`, `KAFKA_OPTS` (JAAS file), two SASL listeners next to the controller
listener (https://github.com/apache/kafka/tree/4.4.0/docker/examples/docker-compose-files/single-node).
**Not run:** Docker is not available on this Mac; the digest pin is for the compose file of K7.

### 8. macOS

Homebrew formula `kafka` exists: stable 4.4.0, bottle, depends on `openjdk`, Apache-2.0
(https://formulae.brew.sh/api/formula/kafka.json). `redpanda` has no formula (404). The checks above used the
tarball `https://downloads.apache.org/kafka/4.4.0/kafka_2.13-4.4.0.tgz` (the formula is the same version).

## P1: connector hook, TCP_NODELAY, keep-alive, connect timeout

Files: `src/connection/transport.rs` (`Connector`, `ConnectOptions`, `Transport::connect`, keep-alive constants),
`src/connection.rs` (`Error::ConnectTimeout`, the timeout around `BrokerRepresentation::connect`, options passed through
`BrokerConnector`), `src/client/mod.rs` (`ClientBuilder::connector`, `ClientBuilder::connect_timeout`,
`pub use Connector`).

Upstream does `TcpStream::connect(broker_str)`: DNS in tokio, no address guard, no TCP_NODELAY, no time
limit. Now `ClientBuilder::connector(Arc<dyn Fn(&str) -> BoxFuture<'static, io::Result<TcpStream>>>)` replaces
the connect for every broker (bootstrap and addresses from the metadata), the function gets the broker as
`host:port` (`[v6]:port` for IPv6). Every stream gets `TCP_NODELAY` (Nagle only adds delayed-ACK latency to
request/response) and TCP keep-alive (first probe after 30 s, then every 10 s; without it a peer that vanishes is
never noticed on an idle connection). `connect_timeout` is one limit around the **whole** opening of a broker
connection: TCP (also the connector), TLS handshake, ApiVersions and SASL, for the bootstrap brokers and for the brokers
learned from the metadata; it fails with `Error::ConnectTimeout`. The TentaFlow closure calls
`addr_guard::resolve_checked` and connects to the first allowed address.

Tests: `transport.rs`: `connector_receives_the_broker_name_and_replaces_the_tcp_connect` (the name does not
resolve, only the connector can connect), `connector_errors_are_returned_as_io_errors`, `connect_sets_tcp_nodelay`,
`connect_enables_tcp_keepalive`. `connection.rs`: `connect_timeout_covers_api_versions_of_a_silent_plaintext_server`
and `connect_timeout_covers_the_tls_handshake_of_a_silent_server` (a server that accepts TCP and stays silent, TLS
configured: times out at the limit). Live: the connector saw `127.0.0.1:19092` for the bootstrap and the metadata broker.

## P2: TLS server name and IPv6

Rule for the name (answer to review item N5): `ClientBuilder::tls_server_name` replaces the name for **every** broker,
including those learned from the metadata, so it is only right when all brokers share one certificate name or are reached
through an address their certificates do not name. When it is **not set**, each connection uses the host of its own
broker, which is the right behaviour for a cluster with one certificate per broker. The TentaFlow driver must therefore
set it only when `tls.server_name` is configured, and the configuration text must say that it applies to all brokers.

Files: `src/connection/transport.rs` (`broker_host`, `tls_server_name`, `wrap_tls`, lines 230-262),
`src/connection/topology.rs` (`Display for Broker`, line 24), `src/client/mod.rs`
(`ClientBuilder::tls_server_name`).

Upstream took the TLS name from `broker.split(':').next()`, which cuts an IPv6 literal at the first colon.
Now the name is `tls_server_name` when configured, otherwise the host of `host:port`, `[v6]:port` or `[v6]`
(a string with several colons and no brackets is one bare IPv6 literal). An IP literal becomes
`ServerName::IpAddress`, so no SNI is sent (rustls rule). A broker from the metadata with an IPv6 host is
written as `[v6]:port` so the connector and the TLS name get an unambiguous string.

Tests: `transport.rs::tls_name::*` (DNS name, IPv4, bracketed and bare IPv6, configured name wins,
malformed input), `transport.rs::sni::*` (an in-process rustls server records the server name of the client hello that
`Transport::connect` really sends: broker host, configured name for DNS, IPv4 and IPv6 brokers, no SNI for IP literals)
and `topology.rs::tests::display_*`.

## P3: no automatic topic creation

Files: `src/connection.rs` (`build_metadata_request`, line 433).

Upstream sends `allow_auto_topic_creation: None`, written as `true` on the wire, so a broker with
`auto.create.topics.enable=true` creates a topic when only asked about it (connection test, destination
template). Every metadata request now carries `Some(false)` (Metadata v4+).

Tests: `connection.rs::tests::metadata_requests_never_allow_topic_auto_creation`,
`metadata_v4_wire_carries_allow_auto_topic_creation_false` (last wire byte `0`, and the upstream `None`
gives `1`). Live: the topic stayed missing (`tentaflow_live::metadata_questions_do_not_create_topics`).

## P4: next offset past control batches, aborted transactions, control batch parsing

Files: `src/client/partition.rs` (`FetchedRecords`, `PartitionClient::fetch`, `extract_records`, lines 108-125,
272-300, 879-960), `src/protocol/record.rs` (`ControlBatchRecord`, lines 246-300).

1. `PartitionClient::fetch(offset, bytes, max_wait_ms) -> FetchedRecords { records, high_watermark,
   last_stable_offset, next_offset }`. `next_offset` is the end of the last batch of the response, control
   and aborted batches included, and never below the requested offset. Upstream derived the next offset
   from the last returned record, so a fetch that hit only a transaction marker returned nothing and stayed
   there. `fetch_records` keeps its signature and calls `fetch`. `StreamConsumer` (unused by TentaFlow)
   still has the old behaviour.
2. The fetch already asks for `ReadCommitted`. `aborted_transactions` (producer id, first offset), parsed but
   unused upstream, now drops the records of aborted transactions with the rule of the Java consumer: a
   producer is aborted from the batch that reaches a listed first offset until its abort marker, and only
   transactional batches of it are dropped.
3. Defect found while testing against a real broker (the same as upstream PR #297): a control batch is a
   `Record` whose key holds version and type; upstream read them straight from the stream and took the
   length of the envelope for the version (`Unknown control batch record version: 8192`), so any topic with
   a transaction marker failed to fetch. `ControlBatchRecord::read` now reads the `Record` and parses its key. Like
   the Java consumer it accepts a key of 4 bytes or more and any non-negative version, and an unknown marker type
   (`ControlBatchRecord::Other`, for example a Raft leader change) is a marker that is skipped, not an error that would
   stall the partition for good. Only an abort marker (type 0) ends the dropping of a producer.
4. `next_offset` is bounded by the `high_watermark` of the same response: a batch whose `last_offset_delta` is negative
   or reaches the high watermark is an `InvalidResponse` error, not a silent skip over the rest of the partition.

Fetch v4 stays (see check 2 above), so no version lift.

Tests (`partition.rs::tests`): `next_offset_follows_a_response_that_holds_only_a_marker`,
`next_offset_is_the_end_of_the_last_batch`, `next_offset_is_the_request_offset_without_batches_and_never_goes_back`,
`records_of_an_aborted_transaction_are_dropped`, `a_producer_is_only_dropped_between_its_first_offset_and_its_abort_marker`,
`a_fetch_that_starts_inside_an_aborted_transaction_drops_the_rest_of_it`,
`non_transactional_batches_of_the_same_producer_id_are_kept`,
`unfinished_aborted_transactions_are_dropped_up_to_the_end_of_the_response`,
`the_fetch_request_asks_for_read_committed`, `a_batch_that_ends_beyond_the_high_watermark_is_an_error`,
`an_unknown_marker_type_is_skipped_and_does_not_abort_the_producer`; (`record.rs::tests`)
`test_control_batch_record_reads_the_record_envelope`, `..._negative_version_is_malformed`, `..._newer_version_and_unknown_type_are_accepted`,
`..._key_longer_than_four_bytes`,
`..._without_key_or_with_short_key`, `test_control_record_batch_from_a_broker_is_decoded`.
Live (`transactional_producer_markers_do_not_stall_the_fetch`, `kafka-producer-perf-test` with a transactional
id, 300 records in 5 committed transactions, offsets 0-304): one fetch returned the 300 records with
`next_offset 305`, a fetch at the last marker (304) returned 0 records and `next_offset 305`. Aborted
transactions were covered by the unit tests only (no tool of the distribution aborts a transaction).

## P5: lossy non-UTF-8 header keys

Files: `src/protocol/record.rs` (`RecordHeader::read`, line 54).

Upstream: `String::from_utf8(..).map_err(Malformed)`, so one record with a header key that is not UTF-8
fails the whole fetch of the partition, and the reader meets it again on every retry. Now `from_utf8_lossy`.
Two keys that differ only in the invalid bytes can collapse into one (the high-level record keeps headers
in a `BTreeMap`, which already merges duplicate names).

Test: `record.rs::tests::test_record_header_with_a_key_that_is_not_utf8`.

## P6: lz4 through `lz4_flex::frame`

Files: `src/protocol/record.rs` (decoder line 638, encoder line 867), `Cargo.toml` (`compression-lz4 = ["lz4_flex"]`).

`compression-lz4` used the `lz4` crate, which builds liblz4 through `lz4-sys` (C). It now uses `lz4_flex`
0.13 (`std`, `frame`, `safe-encode`, `safe-decode`), already in the lockfile, with `BlockMode::Independent`
(the only mode Kafka accepts). The feature name is unchanged. Same change as upstream PR #313.

Tests: `record.rs::tests::test_decode_fixture_lz4` (upstream fixture written by rdkafka, still passes),
`test_lz4_frame_is_standard_and_independent_blocks` (magic, version 1, independent blocks, end mark),
`test_lz4_roundtrip_of_a_batch_larger_than_one_frame_block`. Live interop in both directions with the tools
of Kafka 4.4.0 (check 3). `cargo tree -i lz4-sys` finds no package.

## P7: Metadata v8 with topic authorized operations

Files: `src/protocol/messages/metadata.rs` (request and response up to v8, lines 17-60 and 150-300),
`src/connection.rs` (`request_metadata_with_authorized_operations`, line 292), `src/client/mod.rs`
(`Client::topic_authorized_operations`, `AuthorizedOperations`, `TopicAuthorizedOperations`), `src/client/metadata_cache.rs`
(test literals only).

`MetadataRequest::API_VERSION_RANGE` goes from 0-4 to 0-8 (the last version without flexible encoding). New
request fields `include_cluster_authorized_operations`, `include_topic_authorized_operations` (v8; `true`
at a lower version is an error), new response fields `cluster_authorized_operations`, per topic
`topic_authorized_operations` (v8), per partition `leader_epoch` (v7) and `offline_replicas` (v5). A broker
that speaks Metadata 0-7 only makes `topic_authorized_operations` return an error. `i32::MIN` means "not
reported" and maps to `None`. `AuthorizedOperations` exposes `can_read`, `can_write`, `can_describe` (ACL
operation codes 3, 4, 8).

Every metadata request now uses v8 when the broker has it (the new fields are `false` unless asked for).

Tests: `metadata.rs::tests::*` (v8 request bytes, v4 request unchanged, version range, v8 response with all new
fields and no leftover bytes, v4 response), `client/mod.rs::tests::operations_are_read_from_the_bit_field`.
Live: Kafka 4.4.0 without an authorizer reports the bit field `3576` (READ, WRITE, CREATE, DELETE, ALTER,
DESCRIBE, DESCRIBE_CONFIGS, ALTER_CONFIGS) for an existing topic and, with `error: UnknownTopicOrPartition`,
the same for a missing one, so the caller must look at `error` first. The behaviour with an authorizer that
denies is **not** tested live (needs ACL setup; K7).

## P8: connections per broker

Files: `src/connection.rs` (`ConnectionPool`, `DedicatedConnections`, `BrokerConnector::connect`, `connect_dedicated`,
`invalidate_broker`), `src/client/partition.rs` (`PartitionClient::get_from`, `FetchConnection`, the `fetch_broker`
slot), `src/messenger.rs` (`Messenger::is_poisoned`, `Messenger::poison`), `src/client/mod.rs`
(`Client::invalidate_broker`).

Upstream `BrokerConnector::connect(broker_id)` opened a new connection with a full SASL exchange for every
`PartitionClient` and for every use after a break. Now there are two kinds of connection to a broker:

- **Pooled** (one per broker, shared, replaced when poisoned or when the metadata moved the broker): produce,
  list_offsets, delete_records and the leader check of every partition client. The messenger multiplexes requests by
  correlation id. The slot of a broker is locked while it connects, so concurrent callers share one attempt.
- **Dedicated to a partition client** (as upstream): the fetches. A Kafka broker handles the requests of one connection
  one after the other, in order, so long-polling fetches (`max_wait_ms`) on one shared connection would queue behind
  each other (64 idle partitions x 500 ms = 32 s per round) and delay produce requests. One fetching partition
  therefore has its own connection, which matches one prefetch task per partition (plan 18.3). The cost is one SASL
  login per fetching partition and per reconnect for the fetch path only; the pool still saves the logins of produce,
  offsets and leader checks, and the driver can drop the connections of a broker at once with `invalidate_broker`.
  Not chosen: a pool of N connections per broker (an N that is right for the idle case is wrong for 64 busy ones) and
  one multi-partition Fetch per broker (changes the consumer model: one slow partition holds the others, and the
  per-partition cursor and error handling of the plan would have to be redone).

`Client::invalidate_broker(broker_id, reason)` (`Messenger::poison`) fails the requests in flight on the pooled and on
every dedicated connection of the broker at once, stops their reader task and removes the pooled one, so the next
request connects again. It is for a connection that hangs without an error (`kill -STOP` of the broker, packets lost
silently), which poisoning on an I/O error never sees. The driver calls it when a request times out (plan 18.2, 18.6).
TCP keep-alive (P1) additionally ends a connection to a vanished peer after about a minute.

Tests: `connection.rs::tests::pool_shares_one_connection_per_broker`, `pool_connects_once_for_concurrent_callers`,
`pool_replaces_a_poisoned_connection`, `pool_replaces_the_connection_when_the_broker_moved`,
`pool_does_not_keep_a_failed_connect`, `invalidate_poisons_and_removes_the_pooled_connection`,
`invalidate_poisons_the_dedicated_connections_of_the_broker_only`;
`messenger.rs::tests::test_is_poisoned_reports_a_failed_connection`, `test_poison_fails_requests_in_flight`.
Live (`tentaflow_live`): `concurrent_fetches_of_an_idle_partition_wait_in_parallel` (2 and 4 concurrent fetches with
`max_wait_ms=500` finish in about 500 ms, not 1000/2000 ms; a produce is not delayed by a long poll),
`invalidate_broker_drops_pooled_and_dedicated_connections` (a long poll in flight is failed and retried on new
connections), and the connection counts asserted in `every_compression_round_trips_and_metadata_v8_reports_operations`
(6 partition clients: no new connection; 5 fetching partitions: 5 dedicated connections).

Not covered: a hung connection is only dropped when the caller calls `invalidate_broker`.

## P9: the brokers of the metadata, the partitions of a topic, the errors of a failed connect

Files: `src/client/mod.rs` (`BrokerInfo`, `Client::brokers`, `Client::connect_broker`,
`TopicAuthorizedOperations::partitions`), `src/connection.rs` (`BrokerConnector::known_brokers`, `MultiError::errors`),
`src/connection/topology.rs` (`Broker::host` and `Broker::port` are public inside the crate), `src/lib.rs`
(`pub use connection::MultiError`).

The driver of TentaFlow needs three things the public API did not give:

- The connection test must open one connection to **every** broker the metadata announces, because the usual
  configuration mistake of Kafka is an advertised listener that the client cannot reach, and nothing else shows it
  before the first message. `Client::brokers()` lists what the last metadata answer held (no request), `Client::connect_broker(id)`
  opens the pooled connection of one of them with the connect limit (P1) and SASL.
- The `places` step needs the partition count of a topic from the same metadata question that carries the
  authorized operations (P7), so `TopicAuthorizedOperations::partitions` holds the listed partitions (also those
  with an error of their own); `list_topics` would ask for every topic of the cluster.
- A failed connect is `BackoffError::DeadlineExceded` around a `MultiError` that holds the error of every broker
  tried, and `MultiError` was not nameable, so the cause (a refused login, a certificate, a refused address) could
  not be read. `MultiError::errors()` and the re-export make it reachable.

Tests: `client/mod.rs::tests::partitions_are_listed_also_when_one_has_an_error`,
`a_broker_address_brackets_an_ipv6_literal`, `brokers_are_empty_before_any_metadata_and_an_unknown_broker_is_an_error`;
`connection.rs::tests::multi_error_exposes_the_errors_of_the_round`, `known_brokers_are_sorted_by_id`. Live: the connection test of the
driver against Kafka 4.4.0 (K2).

## P10: the metadata connection, one refused password, Metadata below v8, a redacted password

Files: `src/connection.rs` (`BrokerConnector::drop_metadata_connection`, `is_sasl_authentication_failure`, the round
of `connect_to_a_broker_with_retry`), `src/client/mod.rs` (`Client::drop_metadata_connection`,
`Client::topic_authorized_operations`), `src/connection/transport/sasl.rs` (`Credentials`).

- `invalidate_broker` (P8) is keyed by broker id and the connection that serves the metadata questions is not, so a
  metadata question that hangs kept its connection for ever. `drop_metadata_connection` poisons and forgets it; the
  next question connects again. A connection that is being opened holds the cache lock and is not dropped.
- A connect round tried every bootstrap broker, so one wrong password was sent once per broker. The round now stops
  on `SaslAuthenticationFailed` (the other brokers would get the same password).
- `topic_authorized_operations` needs Metadata v8. The request writer refuses the field below that, before anything
  is sent; the call now repeats the question as a plain request and returns `operations: None`.
- `Credentials` printed its password through the derived `Debug`; the implementation prints `<redacted>`.

Tests: `connection.rs::tests::a_refused_password_ends_the_round_after_one_broker`,
`other_failures_still_try_every_broker`, `only_a_refused_password_is_an_authentication_failure`,
`dropping_the_metadata_connection_of_a_connector_without_one_drops_nothing`;
`client/mod.rs::tests::only_the_refused_operations_field_selects_the_plain_request`;
`sasl.rs::tests::debug_output_hides_the_password`. The poisoned-and-reconnected path and the fallback run against a
mock broker in `tentaflow-core` (`kafka_tests`).

## P11: a produce that the broker accepted is never sent again

Files: `src/client/partition.rs` (`PartitionClient::produce`, `produce_throttle`), `src/throttle.rs` (`throttle_of`).

Since KIP-219 a broker reports `throttle_time_ms` on a produce it has **already stored**. `produce` called
`maybe_throttle` before it looked at the answer, so the retry loop slept and sent the same batch again, once per
throttle (the throttle branch of `retry_with_backoff` ignores the deadline), until the caller's timeout. The answer
is now processed first. The throttle is kept as a time in the client (`produce_throttle`) and the **next** produce of
that `PartitionClient` waits for it before it is sent: the throttle is honoured afterwards, and a produce that
succeeded returns at once.

The other callers of `maybe_throttle` are left as they are, because sending them again is harmless: fetch, list
offsets and delete records (`partition.rs`) are idempotent (delete records to the same offset twice is the same
state), the controller calls (`controller.rs`) change nothing a repeat could double, and the version exchange and the
metadata request (`messenger.rs`, `connection.rs`) only read.

Tests: `throttle.rs::tests::a_throttle_is_a_positive_time_and_nothing_else`. The wire path (answer with
`error_code=0, throttle_time_ms=50`, exactly one Produce received, the next one delayed) runs against a mock broker
in `tentaflow-core` (`kafka_tests::connection::a_throttled_produce_is_stored_once`).

## P12: poison the connection of one partition client

Files: `src/client/partition.rs` (`PartitionClient::poison_connection`).

A produce that gets no answer is cancelled by the caller's timeout, which leaves the connection (and the request the
broker never answered) in the pool: the next produce would wait on it again. `Client::invalidate_broker` needs the
id of the leader, which a `PartitionClient` does not tell, and dropping every connection of the client also kills the
requests in flight to the brokers that answer. `poison_connection` fails the requests in flight on the connection
the partition client writes to and forgets it; the pool skips a poisoned connection, so the next request connects
again. Nothing else is touched.

Tests: the `tentaflow-core` mock broker (`kafka_tests::connection::a_hung_leader_does_not_take_the_requests_of_another_broker_with_it`)
and `a_produce_without_an_answer_times_out_and_the_next_one_gets_a_new_connection`; the poisoning itself is
`Messenger::poison`, tested in `messenger.rs`.

## P13: poison only the fetch connection of one partition client

Files: `src/client/partition.rs` (`PartitionClient::poison_fetch_connection`).

P12 fails the connection a partition client **writes** to (`current_broker`, the pooled one). A fetch runs on the
dedicated connection of P8 (`fetch_broker`), so a fetch without an answer was cut by its timeout and then P12 failed
the produces in flight on the pooled connection of the same broker, while the hung fetch connection stayed in the
slot. `poison_fetch_connection` does P12's work for the fetch slot only: the requests in flight on it fail, it is
forgotten, and the next fetch connects again. `poison_connection` is unchanged and stays for produce and list offsets.

Tests: the `tentaflow-core` mock broker (`kafka_tests::connection::a_fetch_without_an_answer_leaves_a_produce_in_flight_alone`).

## P14: a typed error for a leader the metadata lost, and the leader epochs

Files: `src/client/error.rs` (`Error::LeaderNotFound`), `src/client/partition.rs` (`get_from`),
`src/client/mod.rs` (`TopicAuthorizedOperations::leader_epochs`).

`PartitionClient::get_from` answered a leader id that the metadata does not list among its brokers (a broker that is
gone before the cluster gave its partitions to another one) with `Error::InvalidResponse("Partition leader N not found
in metadata response")`, and the caller could only tell it from a malformed answer by matching the text. It is now
`Error::LeaderNotFound(i32)` (the `Display` text is the same, the metadata cache is invalidated as before).

`Client::topic_authorized_operations` listed the partitions of a topic and dropped the leader epoch that Metadata v7
already decodes (P7). `TopicAuthorizedOperations::leader_epochs` maps each partition that reports a non-negative epoch
to it (empty below Metadata v7). A topic that is made again starts at epoch 0 again, so an epoch below one seen before
says the topic is another one, without a fetch.

Tests: `client::mod::tests::the_leader_epochs_are_listed_for_the_partitions_that_report_one`; the typed error is
exercised through the real `get_from` path by `tentaflow-core` (`kafka_tests::connection::a_leader_the_metadata_lost_is_an_election_not_a_protocol_error`).

## P15: `Bytes` in a record, no intermediate buffers on write, no zero fill on read

Files: `src/record.rs`, `src/protocol/record.rs`, `src/protocol/primitives.rs` (`Records::write`),
`src/protocol/vec_builder.rs`, `src/protocol/frame.rs`, and the test records of `src/client/consumer.rs`,
`src/client/producer.rs`, `src/client/producer/aggregator.rs`, `src/client/partition.rs`.

Measured in the G-K1 bridge bench (M5-K9b): a produce of 1 KiB records cost about 17 KiB of heap traffic and 51 heap
calls per message, most of it in this crate.

- `Record::key`, `Record::value`, the header values of `Record` and of the protocol `Record`/`RecordHeader` are
  `Bytes` (were `Vec<u8>`). A producer that holds its payload as `Bytes` (TentaBus does) hands it over by a counter
  increment instead of a copy, and a retry of a failed produce clones the records instead of copying them. Header names
  stay `String`. A fetched record's key and value are the `Vec` that was read, turned into `Bytes` without a copy.
- `Record::write` (protocol) computes the length of the record first (`body_len`) and writes the fields straight to the
  writer. Upstream wrote them to a `Vec` of its own, which grew by doubling (several reallocations for a 1 KiB value),
  and then copied it.
- `RecordBatch::write` and `Records::write` size their buffers from the records (`encoded_len_hint`: exact without
  compression, an upper bound with it) so the 1 MB request is not grown by doubling. Not removed: a batch is still
  copied twice on the way out (batch body into the `Records` buffer, that buffer into the request, as upstream, whose
  TODO says the same), and the length of a record is computed up to three times (the hint of `Records::write`, the hint
  of `RecordBatch::write`, and the write itself); `Record::body_len` is about 2% of the profile.
- `VecBuilder::read_exact` reads into the spare capacity it reserved (`Read::take` and `read_to_end`) instead of
  zero-filling the bytes and overwriting them; `AsyncMessageRead::read_message` reads a response into a `Vec` with
  capacity (`AsyncReadExt::read_buf` on a `take`) instead of `vec![0; len]`. A short read is still `UnexpectedEof`.

The wire format is unchanged. Tests: `protocol::record::tests::test_record_written_length_matches_the_computed_one`
(the length prefix at the sizes where a varint grows a byte), the round trips and the batch tests of the crate (the
proptest strategies for the `Bytes` fields are in `protocol/record.rs`), and the mock broker of `tentaflow-core`.

## Live check

`tests/tentaflow_live.rs`, against Apache Kafka 4.4.0 (KRaft, single node, `auto.create.topics.enable=true`):

```sh
TENTAFLOW_KAFKA_BOOTSTRAP=127.0.0.1:19092 \
TENTAFLOW_KAFKA_LZ4_TOPIC=<topic written by kafka-console-producer --compression-codec lz4> \
TENTAFLOW_KAFKA_LZ4_OUT_TOPIC=<new topic for the records of rskafka> \
TENTAFLOW_KAFKA_TXN_TOPIC=<topic written by kafka-producer-perf-test --transactional-id ...> \
TENTAFLOW_KAFKA_EXPECTED=<visible records> \
cargo test -j 2 --manifest-path vendor/crates/rskafka/Cargo.toml --features transport-tls \
    --test tentaflow_live -- --test-threads=1 --nocapture
```

Not run live: TLS and SASL handshakes with the patched transport (the K2 tests of the driver cover them),
several brokers and a leader change, Redpanda.
