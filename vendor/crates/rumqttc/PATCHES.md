# Local patches to rumqttc 0.25.1

This directory is `rumqttc` 0.25.1 as published on crates.io, copied verbatim, plus
the changes below. The workspace uses it through `[patch.crates-io.rumqttc]` in
the root `Cargo.toml`. Upstream `main` still has the code that patch 1 changes
(`eventloop.rs`, `next_request`), so a version upgrade does not remove the need.

Everything outside `src/eventloop.rs` and `src/v5/eventloop.rs` is untouched.
To see the exact diff, compare these two files with the crates.io 0.25.1 sources.

Measured on the AMD EPYC 7282 host (Fedora 43, Mosquitto 2.1.4 in Docker on the
same machine, release-fast profile), TentaFlow MQTT bridge, `bus_bridge_perf`
G-M1 (out route, 1 KiB messages, one subscriber). The host is shared, so single
numbers vary by 10 to 15 percent.

## Patch 1: no timer for a zero `pending_throttle`

Files: `src/eventloop.rs` and `src/v5/eventloop.rs`, function `next_request`.

`next_request` called `time::sleep(pending_throttle).await` for every request
taken from `pending` (the requests kept from a previous session and the ones a
caller pushes into `EventLoop::pending`). `pending_throttle` defaults to zero,
but `tokio::time::sleep(Duration::ZERO)` still goes through the timer wheel and
costs about 1.09 ms (1000 sleeps took 1.09 s; 1000 `yield_now` took 26 microseconds). The
sleep now runs only when the throttle is not zero. Behaviour with a non-zero
throttle is unchanged.

Why it matters: the TentaFlow MQTT driver hands publishes to the event loop
through `pending` (it needs to choose packet identifiers itself). With the
sleep, one connection could not exceed about 850 messages per second at any
window size.

Effect (QoS 1, window 1000, one subscriber, 100 000 to 200 000 messages):

| | msg/s |
|---|---|
| crates.io rumqttc 0.25.1 | 848 |
| patch 1 | 14 800 to 16 600 |

## Patch 2: write coalescing

Files: `src/eventloop.rs` and `src/v5/eventloop.rs`, the request branch of
`select`.

After the first request of a poll is written, the event loop keeps taking
requests that are already available (`pending` first, then
`requests_rx.try_recv()`) and writes them, up to `WRITE_BURST` (64) requests,
and flushes once at the end (the framed writer also flushes by itself when its
buffer passes 8 KiB, so with 1 KiB messages a flush happens about every 8
writes). Rules kept:

- A request from `pending` is taken whenever there is one (as the branch guard
  does). A request from the channel is taken only while the inflight window is
  not full and there is no packet identifier collision, checked again for every
  request (the guard only checks once per poll).
- The burst ends after a `Disconnect`, on an empty queue, or at the cap, so
  reads, acknowledgements and keep-alive are not starved.
- Events stay buffered in `state.events`, one is returned per poll as before.
- Errors from `handle_outgoing_packet`, `write` and `flush` end the poll with
  the same error as before. Timeouts are covered by patch 3.

Why it matters: without it each request is one `write` system call (the
network buffer is flushed after every request), which was about 44 percent of
the CPU time of a QoS 0 stream.

Effect (G-M1 out QoS 0, window 1000, one subscriber, 300 000 messages, two
runs each, TENTAFLOW_BRIDGE_M1_ONLY variants; `batch` is the route's
`max_inflight_msgs`):

| Variant | patch 1 only (msg/s) | patch 1 and 2 (msg/s) |
|---|---|---|
| QoS 0, batch 1000 | 37 585, 37 098 | 61 548, 61 447 |
| QoS 0, batch 10 000 | 53 075, 55 802, 62 245 | 63 044, 61 585, 60 848 |
| QoS 1, batch 1000 | 16 433, 12 954 | 15 391, 19 787 |
| QoS 1, batch 10 000 | 25 196, 25 592 | 26 005, 25 183 |

QoS 1 does not change within the noise (it waits for acknowledgements). Write
system calls of the process per second at QoS 0, batch 10 000: 65 107 without,
10 695 with the burst (measured from `/proc/<pid>/io`, `syscw`).

## Patch 3: one network timeout around the whole write burst

Files: `src/eventloop.rs` and `src/v5/eventloop.rs`, the request branch of
`select`.

Upstream v4 wrapped each flush in `time::timeout(network_timeout, flush)`, but
`Network::write` is `framed.feed`, which flushes by itself inside `poll_ready`
once the buffer passes its backpressure boundary (8 KiB), with no timeout. With
patch 2 many writes happen before the explicit flush, so a broker that stops
reading but keeps the TCP connection open would block the event loop forever
(keep-alive cannot fire while the branch is stuck). The first request, the
burst and the final flush now run under one `time::timeout(network_timeout, ...)`
that returns `ConnectionError::FlushTimeout` (v4) on expiry.

Upstream v5 had no flush timeout at all. Patch 3 adds one there too, taken from
`NetworkOptions::connection_timeout` (as v4 does), and a timeout maps to the
existing `ConnectionError::Timeout` of v5 (an `Elapsed`). This is a behaviour
change for v5 callers that never expected a write timeout: a write stuck for
longer than the connection timeout (10 s in the TentaFlow driver) is now an
error and the event loop reconnects.

Tests: `a_peer_that_stops_reading_ends_a_stuck_write_with_the_network_timeout`
(`bus/bridge/mqtt_tests.rs`: a fake broker that completes the handshake and then
reads nothing; the client must reconnect within the network timeout, both wire
versions) and, end to end against Mosquitto,
`a_frozen_broker_is_noticed_and_the_route_recovers_when_it_wakes`
(`tests/bus_bridge_mqtt_chaos.rs`, `docker pause`). Observed on rig26 during the
freeze: a connection with 4 MiB stuck in its send queue was gone about ten
seconds later and replaced. With the patch removed (the burst timeout replaced by one of 100 000 s) the driver test fails for v5 ("the client never reconnected after 15 s"); v3 was not run separately in that negative check.

## Keeping the copy honest

`python3 scripts/check-vendored-rumqttc.py` compares this directory with the
crates.io 0.25.1 sources and fails on any difference outside
`src/eventloop.rs`, `src/v5/eventloop.rs`, `PATCHES.md` and `LICENSE`.
