// ===== File: modules/tables/runner.js - one query while it runs =====
//
// The server keeps a query only while somebody asks for its answer: a page that
// stops asking for 15 seconds has its query stopped. So a run asks for the next
// part as soon as the last one came, until the query has ended, and a page that
// is left stops its runs.

import { downloadUrl } from '/js/lib/download.js';

/**
 * Starts `what` (`{ Sql: { sql } }`, `{ Rows: { look } }`, `{ Count: { look } }`). `onChange(state)` follows every
 * part. `state`: `{ sql, columns, rows, csv, bytes, ended, ms }`; `csv` holds the pieces of the file when one was asked for.
 */
export function startRun(api, what, { csv = false, onChange = () => {}, now = () => Date.now() } = {}) {
  const began = now();
  const state = { runId: '', sql: '', columns: null, rows: [], csv: [], bytes: 0, ended: null, ms: 0 };
  let stopAsked = false;

  const stop = async () => {
    stopAsked = true;
    if (state.runId && !state.ended) await api.stop(state.runId).catch(() => {});
  };

  const done = (async () => {
    const { runId, sql } = await api.query(what, csv);
    Object.assign(state, { runId, sql });
    if (stopAsked) await stop();
    onChange(state);
    while (!state.ended) {
      const part = await api.part(runId);
      if (part.columns) state.columns = part.columns;
      if (csv && part.csv) {
        state.csv.push(part.csv);
        state.bytes += part.csv.length;
      } else if (part.rows?.length) {
        state.rows.push(...part.rows);
      }
      state.ended = part.ended || null;
      state.ms = now() - began;
      onChange(state);
    }
    return state;
  })();

  return { state, done, stop };
}

/** The first number of a counting query's answer; `null` when it gave none. */
export function countOf(state) {
  const value = state.rows?.[0]?.[0];
  const n = value == null ? NaN : Number(value);
  return Number.isFinite(n) ? n : null;
}

/** A file of the rows: the pieces the server sent, as one download. */
export function saveFile(name, pieces) {
  const url = URL.createObjectURL(new Blob(pieces, { type: 'text/csv;charset=utf-8' }));
  downloadUrl(url, name);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** "badania-2026-12-24.csv": a name every system takes. */
export function fileName(base) {
  const day = new Date().toISOString().slice(0, 10);
  const safe = String(base || 'wynik').replace(/ł/g, 'l').replace(/Ł/g, 'L').normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/[^A-Za-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '') || 'wynik';
  return `${safe}-${day}.csv`;
}
