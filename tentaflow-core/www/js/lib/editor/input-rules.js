// =============================================================================
// File: lib/editor/input-rules.js
// Purpose: Markdown shortcuts of the visual mode (NOTATKI_PLAN §7.1): typing
//          `# `..`### `, `- `, `1. `, `> `, `[ ] `, "```" or `---` turns the
//          line into that block; `**x**`, `*x*`, `_x_`, `` `x` ``, `~~x~~` and
//          `==x==` format x; `#tag`, `@name` and `[[Title]]` become the
//          dialect's atoms. Tag and mention rules are the converter's
//          (`tentaflow-richdoc/src/markdown/syntax.rs`), so what the editor
//          makes is what a markdown round trip keeps. All rules work on the
//          typed text only, inside one transaction (Backspace undoes a rule).
// Example: plugins.push(buildInputRules(vendor, schema));
// =============================================================================

import { HEADING_LEVELS } from './commands.js';
import { wikiTarget } from './wikilinks.js';

const MAX_TAG_CHARS = 64;
const MAX_MENTION_CHARS = 64;

/// Body of a tag typed after `#`: tag characters, no trailing `/`, at least
/// one letter (syntax.rs `tag_body`).
function tagBody(run) {
  const kept = run.replace(/\/+$/, '');
  if (!kept || [...kept].length > MAX_TAG_CHARS || !/\p{L}/u.test(kept)) return null;
  return kept;
}

/// Name of a mention typed after `@` (syntax.rs `mention_body`).
function mentionBody(run) {
  if (!/^\p{L}/u.test(run)) return null;
  const kept = run.replace(/[-_.]+$/, '');
  return kept && [...kept].length <= MAX_MENTION_CHARS ? kept : null;
}

/// `#tag` and `@name`: a boundary, the sigil and the run, as regex source.
function atomPatterns(n) {
  return [
    {
      source: '(^|[\\s(])#([\\p{L}\\p{N}_/-]+)',
      make: (match) => {
        const name = tagBody(match[2]);
        return name && name === match[2] ? n.tag.create({ name }) : null;
      },
    },
    {
      source: '(^|[\\s(])@(\\p{L}[\\p{L}\\p{N}._-]*)',
      make: (match) => {
        const name = mentionBody(match[2]);
        return name && name === match[2] ? n.mention.create({ name }) : null;
      },
    },
  ];
}

/// A `#tag` or `@name` typed last before Enter never saw the space that
/// closes it: the transaction turning it into its atom, or null.
export function closeAtomAtCaret(state, schema) {
  const { $from, empty } = state.selection;
  if (!empty || !$from.parent.isTextblock || $from.parent.type.spec.code) return null;
  const before = $from.parent.textBetween(0, $from.parentOffset, null, '\ufffc');
  for (const atom of atomPatterns(schema.nodes)) {
    const match = new RegExp(`${atom.source}$`, 'u').exec(before);
    const node = match && atom.make(match);
    if (node) return state.tr.replaceWith($from.pos - match[0].length + match[1].length, $from.pos, node);
  }
  return null;
}

export function buildInputRules(vendor, schema) {
  const { InputRule, inputRules, textblockTypeInputRule, wrappingInputRule } = vendor.inputrules;
  const n = schema.nodes;
  const m = schema.marks;
  const rules = [];

  // Blocks: only at the start of a paragraph (textblock rules check that).
  const maxLevel = HEADING_LEVELS[HEADING_LEVELS.length - 1];
  rules.push(textblockTypeInputRule(new RegExp(`^(#{1,${maxLevel}})\\s$`), n.heading, (match) => ({ level: match[1].length })));
  rules.push(wrappingInputRule(/^\s*>\s$/, n.blockquote));
  rules.push(wrappingInputRule(/^\s*([-+*])\s$/, n.bullet_list));
  // `2. ` typed at the start of an item the list already numbers: the list
  // marker says it, so the typed one goes (Backspace brings it back).
  rules.push(new InputRule(/^(\d+)\.\s$/, (state, _match, start, end) => {
    const $start = state.doc.resolve(start);
    const depth = $start.depth;
    if (depth < 2 || $start.index(depth - 1) !== 0) return null;
    if ($start.node(depth - 1).type !== n.list_item || $start.node(depth - 2).type !== n.ordered_list) return null;
    return state.tr.delete(start, end);
  }));
  rules.push(wrappingInputRule(
    /^(\d+)\.\s$/,
    n.ordered_list,
    (match) => ({ order: Number(match[1]) }),
    (match, node) => node.childCount + node.attrs.order === Number(match[1]),
  ));
  // `[ ] ` / `[x] `: a task list, checked for `[x]`.
  const taskRule = wrappingInputRule(/^\[( |x|X)\]\s$/, n.task_list);
  rules.push(new InputRule(taskRule.match, (state, match, start, end) => {
    const tr = taskRule.handler(state, match, start, end);
    if (!tr || match[1] === ' ') return tr;
    const $pos = tr.selection.$from;
    for (let d = $pos.depth; d > 0; d -= 1) {
      if ($pos.node(d).type === n.task_item) return tr.setNodeMarkup($pos.before(d), null, { checked: true });
    }
    return tr;
  }));
  rules.push(textblockTypeInputRule(/^```([a-zA-Z0-9_+-]*)\s$/, n.code_block, (match) => ({ language: match[1] || '' })));
  // `---` alone on a top-level line: a divider, the caret on a new line below.
  rules.push(new InputRule(/^(?:---|\*\*\*|___)$/, (state, _match, start, end) => {
    const $start = state.doc.resolve(start);
    if ($start.depth !== 1 || $start.parent.type !== n.paragraph || end !== $start.end()) return null;
    const hr = n.horizontal_rule.create();
    const tr = state.tr.replaceWith($start.before(), $start.after(), [hr, n.paragraph.create()]);
    return tr.setSelection(vendor.state.TextSelection.create(tr.doc, $start.before() + hr.nodeSize + 1));
  }));

  // Inline marks: the delimiters go, the text between keeps the mark.
  const markRule = (pattern, type) => new InputRule(pattern, (state, match, start, end) => {
    const text = match[2];
    if (!text || /^\s|\s$/.test(text)) return null;
    const from = start + match[1].length;
    const $from = state.doc.resolve(from);
    if ($from.parent.type.spec.code) return null;
    const tr = state.tr.replaceWith(from, end, schema.text(text, [...$from.marks(), type.create()]));
    return tr.removeStoredMark(type);
  });
  rules.push(markRule(/(^|[^*])\*\*([^*]+)\*\*$/, m.strong));
  rules.push(markRule(/(^|[^*\w])\*([^*]+)\*$/, m.em));
  rules.push(markRule(/(^|[^_\w])_([^_]+)_$/, m.em));
  rules.push(markRule(/(^|[^`])`([^`]+)`$/, m.code));
  rules.push(markRule(/(^|[^~])~~([^~]+)~~$/, m.strike));
  rules.push(markRule(/(^|[^=])==([^=]+)==$/, m.highlight));

  // Atoms. The character before `#` / `@` must be a boundary (syntax.rs
  // `is_boundary`: start, whitespace or `(`); the rule fires on the space.
  for (const atom of atomPatterns(n)) {
    rules.push(new InputRule(new RegExp(`${atom.source}(\\s)$`, 'u'), (state, match, start, end) => {
      const $start = state.doc.resolve(start);
      if ($start.parent.type.spec.code) return null;
      const node = atom.make(match);
      if (!node) return null;
      return state.tr.replaceWith(start + match[1].length, end, [node, schema.text(match[3])]);
    }));
  }
  rules.push(new InputRule(/\[\[([^[\]\n]+)\]\]$/, (state, match, start, end) => {
    const $start = state.doc.resolve(start);
    if ($start.parent.type.spec.code) return null;
    const attrs = wikiTarget(match[1]);
    return attrs ? state.tr.replaceWith(start, end, n.wiki_link.create(attrs)) : null;
  }));

  return inputRules({ rules });
}
