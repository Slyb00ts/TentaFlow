// =============================================================================
// File: lib/chat-tool-text.js - tool calls a model wrote as plain text at the
// start of its answer, where a runtime with native tools leaves them as text.
// They are told apart from the answer below them and never read as something
// that was done.
// =============================================================================

// Up to three spaces: a line set in further is a code example in markdown.
const LINE_START = /(?:[ \t]*\r?\n)* {0,3}(?=<tool_call>)/y;
const CALL = /<tool_call>([\s\S]*?)<\/tool_call>[ \t]*/y;
const LINE_END = /\r?\n|$/y;

function matchAt(pattern, text, at) {
  pattern.lastIndex = at;
  return pattern.exec(text);
}

function isCall(json) {
  try {
    const call = JSON.parse(json);
    return typeof call === 'object' && call !== null && !Array.isArray(call) && Object.keys(call).length > 0;
  } catch {
    return false;
  }
}

/**
 * Splits an answer after its leading lines that hold nothing but whole calls,
 * `<tool_call>{json object}</tool_call>`. Anything else - a sentence, a quote, a
 * code block, a cut or unreadable call, a call further down - belongs to `rest`,
 * and `notation + rest` is always the text as it came. While the text is still
 * `streaming`, its last line may go on, so it counts only once it has ended.
 */
export function splitToolText(text, { streaming = false } = {}) {
  let end = 0;
  let calls = 0;
  for (;;) {
    const start = matchAt(LINE_START, text, end);
    if (!start) break;
    let at = end + start[0].length;
    let found = 0;
    for (let call = matchAt(CALL, text, at); call && isCall(call[1]); call = matchAt(CALL, text, at)) {
      at += call[0].length;
      found += 1;
    }
    const newline = found > 0 && matchAt(LINE_END, text, at);
    if (!newline || (streaming && newline[0] === '')) break;
    end = at + newline[0].length;
    calls += found;
  }
  return { calls, notation: text.slice(0, end), rest: text.slice(end) };
}
