// ===== File: lib/stream-fault.js - an answer stream that carries an error instead of an answer =====

// The two tags stream_handlers.rs puts in front of a failed stream's error text.
// Exact names, so an answer that merely starts with "[Warning error] ..." stays an answer.
const FAULT_PREFIX = /^\s*\[(?:routing|stream) error\]\s/;

/** Whether `delta` is the text of an error: it names internals and is never part of the answer. */
export const isStreamFault = (delta) => FAULT_PREFIX.test(delta);
