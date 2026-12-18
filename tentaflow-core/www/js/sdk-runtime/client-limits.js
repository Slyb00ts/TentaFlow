// =============================================================================
// File: sdk-runtime/client-limits.js
// Purpose: Every limit of an addon client module in the browser, in one place
// (addon client/server SPEC §4.1, §4.2, §4.4, K14): fuel per segment and the
// cost of an import, the wall-clock rule that disables a module, queue and id
// caps, and the watchdogs of a server call. The ABI codes mirror
// `tentaflow-sdk-spec/src/protocol/ui/client_module.rs` and `client_abi.rs`.
// =============================================================================

/// Fuel the host sets through `__tf_fuel_set` before every entry into a module.
export const CLIENT_FUEL_PER_SEGMENT = 20_000_000n;
/// What one import costs before it does any work, plus one per byte in and out.
export const IMPORT_BASE_COST = 1000n;
/// `collection_query`: per element of the searched collection, charged up front
/// (sorting and filtering walk the whole collection).
export const COLLECTION_QUERY_ELEMENT_COST = 500n;

/// A segment longer than this counts towards the disable rule.
export const SLOW_SEGMENT_MS = 50;
/// Consecutive slow segments that disable the module (`trapped`).
export const SLOW_SEGMENTS_TO_TRAP = 3;

/// Client instances alive on one page; the next one destroys the oldest hidden one.
export const MAX_INSTANCES_PER_PAGE = 8;
/// Events waiting for `init`; the oldest beyond it is dropped with a toast.
export const MAX_QUEUED_EVENTS = 16;
/// `collection_query` calls in one segment.
export const MAX_QUERIES_PER_SEGMENT = 8;
/// `collection_query` limit range.
export const MAX_QUERY_ITEMS = 256;
/// Active timers and their range.
export const MAX_TIMERS = 16;
export const MIN_TIMER_MS = 10;
export const MAX_TIMER_MS = 60_000;
/// Active watches.
export const MAX_WATCHES = 32;
/// Watch wakes delivered in a row before the next one waits for the event
/// loop (a module that rewrites what it watches).
export const MAX_CHAINED_WATCH_WAKES = 16;
/// `random_bytes` per call.
export const MAX_RANDOM_BYTES = 256;
/// `log`: bytes per line and lines per second.
export const MAX_LOG_BYTES = 1024;
export const MAX_LOG_LINES_PER_SECOND = 100;
/// Finished calls whose idempotency key a `retry_of` may still reuse.
export const KEPT_FINISHED_CALLS = 64;
/// Outstanding server calls of one instance (a module flooding the lane gets
/// a refusal, not an unbounded wake map).
export const MAX_PENDING_CALLS = 64;

/// A server call answered by nothing: serial/latest after the same 30 s an
/// action ack waits for, stream after 150 s (K14).
export const SERVER_CALL_WATCHDOG_MS = 30_000;
export const STREAM_SERVER_CALL_WATCHDOG_MS = 150_000;

/// Longest silence of a client module download: the wait restarts with every
/// chunk that adds bytes, and a stream silent longer fails the load ('fetch'),
/// so a later shell with the same SHA-256 downloads again.
export const CLIENT_MODULE_IDLE_MS = 60_000;

/// `wire_rev` custom section every module carries exactly once (u32 LE).
export const WIRE_REV_SECTION = 'tentaflow.wire_rev';
/// Import module of a client module.
export const CLIENT_IMPORT_MODULE = 'tentaflow_client';
/// Export prefix of a client handler.
export const CLIENT_FN_EXPORT_PREFIX = 'tf_cli__';

/// Return code of a module export that succeeded; any other is logged.
export const FN_RC_OK = 0;

/// Return codes of an import (a positive id for the imports that issue one,
/// otherwise the negated code).
export const IMPORT_OK = 0;
export const IMPORT_REFUSED = 1;
export const IMPORT_NOT_FOUND = 2;
export const IMPORT_INVALID = 5;
export const IMPORT_OUTPUT_TOO_SMALL = 6;
export const IMPORT_LIMIT = 11;

/// `ClientWake.kind`.
export const WAKE_REPLY = 0;
export const WAKE_TIMER = 1;
export const WAKE_WATCH = 2;

/// `ServerOutcome` numbers (wire-numbers.lock).
export const OUTCOME = Object.freeze({
  Ok: 0,
  Superseded: 1,
  RateLimited: 2,
  Unavailable: 3,
  AddonUnloaded: 4,
  Disconnected: 5,
  QueueOverflowed: 6,
  StaleKey: 7,
  Protocol: 8,
  Rejected: 9,
  QueueExpired: 10,
  Error: 11,
});

/// Outcomes after which `retry_of` may repeat the call with its key.
export const RETRYABLE_OUTCOMES = new Set([OUTCOME.Disconnected, OUTCOME.QueueOverflowed, OUTCOME.QueueExpired]);

/// `ServerFnInfo.lane` of a function that gets the long watchdog.
export const LANE_STREAM = 'stream';
