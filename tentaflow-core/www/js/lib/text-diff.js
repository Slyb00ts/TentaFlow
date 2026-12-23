// ===== File: lib/text-diff.js - what changed between two texts, line by line =====
//
// Rows for <tf-diff>: `{ kind: ctx|add|del, oldLn, newLn, text }`.

// Above this many comparisons the changed middle is shown as one block taken out
// and one put in: exact, only less fine.
const MAX_CELLS = 4_000_000;

const linesOf = (text) => (text === '' ? [] : text.split(/\r?\n/));

/** Which lines of `before` and `after` belong together: pairs of indexes, in order. */
function commonLines(before, after) {
  const width = after.length + 1;
  if ((before.length + 1) * width > MAX_CELLS) return [];
  const longest = new Uint32Array((before.length + 1) * width);
  for (let i = before.length - 1; i >= 0; i -= 1) {
    for (let j = after.length - 1; j >= 0; j -= 1) {
      longest[i * width + j] = before[i] === after[j]
        ? longest[(i + 1) * width + j + 1] + 1
        : Math.max(longest[(i + 1) * width + j], longest[i * width + j + 1]);
    }
  }
  const pairs = [];
  let i = 0;
  let j = 0;
  while (i < before.length && j < after.length) {
    if (before[i] === after[j]) {
      pairs.push([i, j]);
      i += 1;
      j += 1;
    } else if (longest[(i + 1) * width + j] >= longest[i * width + j + 1]) i += 1;
    else j += 1;
  }
  return pairs;
}

/** Every line of both texts, in reading order, with the two line counts of the change. */
export function lineDiff(beforeText, afterText) {
  const before = linesOf(beforeText);
  const after = linesOf(afterText);
  let start = 0;
  while (start < before.length && start < after.length && before[start] === after[start]) start += 1;
  let end = 0;
  while (end < before.length - start && end < after.length - start
    && before[before.length - 1 - end] === after[after.length - 1 - end]) end += 1;

  const rows = [];
  let i = 0;
  let j = 0;
  const upTo = (oldEnd, newEnd) => {
    for (; i < oldEnd; i += 1) rows.push({ kind: 'del', oldLn: i + 1, newLn: null, text: before[i] });
    for (; j < newEnd; j += 1) rows.push({ kind: 'add', oldLn: null, newLn: j + 1, text: after[j] });
  };
  const same = () => {
    rows.push({ kind: 'ctx', oldLn: i + 1, newLn: j + 1, text: before[i] });
    i += 1;
    j += 1;
  };
  while (i < start) same();
  const middle = commonLines(before.slice(start, before.length - end), after.slice(start, after.length - end));
  for (const [oldAt, newAt] of middle) {
    upTo(start + oldAt, start + newAt);
    same();
  }
  upTo(before.length - end, after.length - end);
  while (i < before.length) same();
  const count = (kind) => rows.filter((row) => row.kind === kind).length;
  return { rows, added: count('add'), removed: count('del') };
}
