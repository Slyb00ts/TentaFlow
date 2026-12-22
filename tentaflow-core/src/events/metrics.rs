// ===== File: events/metrics.rs - §2.7 timings, read back out of the log =====
//
// Every number here is a DIFFERENCE BETWEEN TWO STORED EVENTS. Nothing measures
// anything at run time and no adapter carries a stopwatch (invariant 5), so a
// timing can only ever be as good as the pair of rows it comes from - and when
// one of the pair is missing there is no number, not a zero.
//
// Two rules do the work.
//
// **Tools pair by `call_id`, never by name.** Once tools started running side by
// side, matching a start to an end by tool name joined one call's start to
// another call's end and produced a duration neither of them had.
//
// **An unclosed call is dropped when its turn closes.** A call whose result
// never arrived has no duration; counting it as zero flatters the tool and
// counting it as "until now" poisons the average of that tool permanently.
// Dropping it leaves a hole that can be seen, which is the honest failure mode.

use anyhow::{anyhow, Result};

use crate::db::DbPool;

/// One streaming step's two halves, both exactly as §2.7 defines them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLatency {
    pub node_id: String,
    /// Node type as recorded at the `step_start` this token belongs to; empty
    /// when that start was never seen.
    pub step: String,
    /// `request_started` → `first_token`. `None` when the run has no
    /// `request_started` row - a run whose opening was dropped by a lagging
    /// subscriber has no start to measure from, and the nearest step start is a
    /// different number wearing this one's name.
    pub ttft_ms: Option<i64>,
    /// `first_token` → `assistant_message` of the same node. `None` when the
    /// message never completed: the node failed (stored as `error`) or is still
    /// streaming. A decode time that was never finished has no value, and the
    /// log will not invent one.
    pub decode_ms: Option<i64>,
}

/// One tool call that completed inside its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDuration {
    pub call_id: String,
    pub tool: String,
    pub ms: i64,
}

/// TTFT and decode time per streaming step of one run.
///
/// One row per `first_token`, and every `first_token` gets one: the step label
/// and both durations are correlated subqueries rather than joins, so a token
/// whose step start, whose run opening or whose message is missing still
/// appears - with a hole where the missing half would have been, which is the
/// difference between "we do not know" and "it was zero".
pub fn step_latencies(pool: &DbPool, run_id: &str) -> Result<Vec<StepLatency>> {
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    let mut stmt = conn.prepare(
        "SELECT f.node_id, \
                (SELECT s.payload_json ->> '$.step' FROM run_events s \
                  WHERE s.run_id = f.run_id AND s.node_id = f.node_id \
                    AND s.kind = 'step_start' AND s.seq < f.seq \
                  ORDER BY s.seq DESC LIMIT 1)                        AS step, \
                f.at_ms - (SELECT r.at_ms FROM run_events r \
                            WHERE r.run_id = f.run_id \
                              AND r.kind = 'request_started' \
                            ORDER BY r.seq LIMIT 1)                   AS ttft_ms, \
                (SELECT a.at_ms FROM run_events a \
                  WHERE a.run_id = f.run_id AND a.node_id = f.node_id \
                    AND a.kind = 'assistant_message' AND a.seq > f.seq \
                  ORDER BY a.seq LIMIT 1) - f.at_ms                   AS decode_ms \
           FROM run_events f \
          WHERE f.run_id = ?1 AND f.kind = 'first_token' \
          ORDER BY f.seq",
    )?;
    let rows = stmt.query_map(rusqlite::params![run_id], |row| {
        Ok(StepLatency {
            node_id: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            step: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ttft_ms: row.get(2)?,
            decode_ms: row.get(3)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| anyhow!("step latencies of run {run_id}: {e}"))
}

/// Duration of every tool call of one run that closed before its turn did.
///
/// One row per `tool_call`, closed by the FIRST `tool_result` that carries the
/// same `call_id` after it - the same "first match wins" rule `step_latencies`
/// uses, and for the same reason. A joined form pairs a call with EVERY later
/// result of that id, so one `call_id` reused within a run (a retried call
/// replaying a model-supplied id) came back as duplicate rows plus a
/// cross-paired duration made of one call's start and another call's end. Where
/// two calls of one id are open at the same time the id is genuinely ambiguous
/// and the earlier call takes the earlier result; nothing in the log can do
/// better, and inventing a tie-break would be inventing a fact.
///
/// The `NOT EXISTS` excludes a result that arrived after the turn had already
/// closed, so a late answer cannot resurrect a call the run had given up on;
/// dropping the `NULL` durations is what excludes a call that never came back.
pub fn tool_durations(pool: &DbPool, run_id: &str) -> Result<Vec<ToolDuration>> {
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    let mut stmt = conn.prepare(
        "SELECT call_id, tool, ms FROM ( \
           SELECT c.seq                       AS seq, \
                  c.call_id                   AS call_id, \
                  c.payload_json ->> '$.name' AS tool, \
                  (SELECT r.at_ms FROM run_events r \
                    WHERE r.run_id = c.run_id AND r.call_id = c.call_id \
                      AND r.kind = 'tool_result' AND r.seq > c.seq \
                      AND NOT EXISTS (SELECT 1 FROM run_events t \
                                       WHERE t.run_id = c.run_id \
                                         AND t.kind = 'turn_end' \
                                         AND t.seq > c.seq AND t.seq < r.seq) \
                    ORDER BY r.seq LIMIT 1) - c.at_ms AS ms \
             FROM run_events c \
            WHERE c.run_id = ?1 AND c.kind = 'tool_call' \
         ) WHERE ms IS NOT NULL \
           ORDER BY seq",
    )?;
    let rows = stmt.query_map(rusqlite::params![run_id], |row| {
        Ok(ToolDuration {
            call_id: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            tool: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ms: row.get(2)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| anyhow!("tool durations of run {run_id}: {e}"))
}
