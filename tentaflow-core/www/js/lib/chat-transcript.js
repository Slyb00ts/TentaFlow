// =============================================================================
// File: lib/chat-transcript.js - timing of the live audio transcript: which
// words of the answer an audio chunk speaks and when each of them starts. Pure
// functions, so the maths is testable without an AudioContext.
// =============================================================================

export function splitWords(text) {
  return String(text || '').split(/\s+/).filter(Boolean);
}

/**
 * Start offset (ms from the beginning of the chunk's audio) of every word.
 * The audio chunk's real duration is known, the position of each word inside it
 * is not: it is estimated by weighting words by their length plus a constant
 * for the pause a word costs, which tracks speech rate closely enough for a
 * highlight that moves word by word.
 */
export function wordOffsets(words, durationMs) {
  if (words.length === 0) return [];
  const weights = words.map((w) => w.length + 2);
  const total = weights.reduce((a, b) => a + b, 0);
  let at = 0;
  return weights.map((w) => {
    const start = Math.round(at);
    at += (durationMs * w) / total;
    return start;
  });
}

/**
 * The answer's words [from, to) that an audio chunk speaks, and the raw-text
 * position the next chunk is looked for from.
 *
 * The TTS cuts the answer on its own terminators (";", a newline, "np."), so
 * the k-th chunk is not the k-th sentence. A chunk's text is a verbatim slice of
 * the raw answer, so it is found there exactly, from `at` on (a chunk the TTS
 * dropped, e.g. one holding only markdown marks, just leaves a gap), and its
 * bounds become word indices by counting the plain-text words before them.
 * `countWords(raw)` renders raw text the way the transcript shows it.
 */
export function chunkRange(raw, at, chunk, countWords) {
  const start = raw.indexOf(chunk, at);
  if (start < 0) {
    // The text is behind its audio: the words follow what is shown so far.
    const from = countWords(raw);
    return { from, to: from + countWords(chunk), next: at };
  }
  const end = start + chunk.length;
  return { from: countWords(raw.slice(0, start)), to: countWords(raw.slice(0, end)), next: end };
}
