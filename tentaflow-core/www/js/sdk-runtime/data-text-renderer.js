// =============================================================================
// Plik: sdk-runtime/data-text-renderer.js
// Opis: Renderery komponentów tekstowych §4 Data Display - chunk 3.3d-1:
//   - Text       (0x0201) - single-string z TextStyle + tone + align + max_lines
//   - Heading    (0x0202) - semantic <h1>..<h6> z level + tone + align
//   - Paragraph  (0x0203) - multi-line z markdown subset (bold/italic/code/link)
//   - RichText   (0x0204) - markdown z allowed_blocks/marks
//   - MonoBlock  (0x0205) - preformatted text + word_wrap + copyable
//   - CodeBlock  (0x0206) - code with the language in data-language
//
// **Bezpieczeństwo:** ŻADEN renderer NIE używa innerHTML z user input'em.
// Markdown parsing tworzy DOM tree przez document.createElement + textContent.
// Linki w Paragraph/RichText przechodzą walidator (https-only schemat).
//
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/data/text.rs.
// =============================================================================

import {
  registerComponentRenderer,
  lookupComponentRenderer,
  registerComponentUpdater,
  lookupComponentUpdater,
  componentDeepEqual,
  createCleanupScope,
  fieldMapEqualExcept,
} from './component-renderer.js';
import { setText } from '../lib/dom-patch.js';
import { resolveBindRef, subscribeBindRef, formatValue, assertValueFormat } from './bind-resolver.js';
import { I18n } from '../i18n.js';
import { TONES } from './data-chart-shared.js';
import { checkLimits } from './ui-limits.js';

// =============================================================================
// Walidatory
// =============================================================================

const TEXT_STYLES = new Set([
  'display', 'title', 'h1', 'h2', 'h3', 'h4',
  'body_lg', 'body', 'body_strong', 'caption', 'caption_strong', 'overline',
  'code', 'mono', 'quote', 'body_sm', 'body_sm_strong', 'body_xs', 'body_xs_strong',
  'caption_semibold',
]);
const TEXT_ALIGNS = new Set(['start', 'center', 'end', 'justify']);
const TEXT_WRAPS = new Set(['wrap', 'nowrap', 'balance', 'pretty']);
const MARKDOWN_MARKS = new Set(['bold', 'italic', 'code', 'link']);
const MARKDOWN_BLOCKS = new Set(['heading', 'list', 'code_block', 'blockquote', 'table']);
// Safe link schemes - https only per spec security model (NavigateExternal).
const SAFE_LINK_RE = /^https:\/\/[^\s<>"']+$/;
// Valid language ident dla CodeBlock - [a-z0-9_-]+ length 1..=32.
const LANGUAGE_RE = /^[a-z0-9_-]{1,32}$/;

function requireEnum(v, set, ctx) {
  if (typeof v !== 'string' || !set.has(v)) {
    throw new TypeError(`${ctx}: expected one of ${[...set].join('/')}, got ${JSON.stringify(v)}`);
  }
  return v;
}
function requireBool(v, ctx) {
  if (typeof v !== 'boolean') throw new TypeError(`${ctx}: expected boolean, got ${typeof v}`);
  return v;
}
function requireU8(v, ctx) {
  if (typeof v === 'bigint') {
    if (v < 0n || v > 0xFFn) throw new TypeError(`${ctx}: expected u8, got ${v}`);
    return Number(v);
  }
  if (!Number.isInteger(v) || v < 0 || v > 0xFF) throw new TypeError(`${ctx}: expected u8, got ${v}`);
  return v;
}
function requireU16(v, ctx) {
  if (typeof v === 'bigint') {
    if (v < 0n || v > 0xFFFFn) throw new TypeError(`${ctx}: expected u16, got ${v}`);
    return Number(v);
  }
  if (!Number.isInteger(v) || v < 0 || v > 0xFFFF) throw new TypeError(`${ctx}: expected u16, got ${v}`);
  return v;
}
function requireU32(v, ctx) {
  if (typeof v === 'bigint') {
    if (v < 0n || v > 0xFFFFFFFFn) throw new TypeError(`${ctx}: expected u32, got ${v}`);
    return Number(v);
  }
  if (!Number.isInteger(v) || v < 0 || v > 0xFFFFFFFF) throw new TypeError(`${ctx}: expected u32, got ${v}`);
  return v;
}
function requireString(v, ctx) {
  if (typeof v !== 'string') throw new TypeError(`${ctx}: expected string`);
  return v;
}
function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}

/// `Text.highlights` -> sorted, merged [start, end) pairs over `length`
/// Unicode scalar values. Ranges past the text are clipped; an entry that is
/// not a pair of non-negative integers, or covers nothing, is skipped.
function highlightRanges(raw, length) {
  if (!Array.isArray(raw)) return [];
  const ranges = [];
  for (const entry of raw) {
    if (!Array.isArray(entry) || entry.length !== 2) continue;
    // Bound state delivers integers as BigInt; any range past the text is
    // clipped below, so a huge value converts safely.
    const [start, len] = entry.map((v) => (typeof v === 'bigint' ? Number(v) : v));
    if (!Number.isInteger(start) || !Number.isInteger(len) || start < 0 || len <= 0) continue;
    const end = Math.min(start + len, length);
    if (start < end) ranges.push([start, end]);
  }
  ranges.sort((a, b) => a[0] - b[0]);
  const merged = [];
  for (const r of ranges) {
    const last = merged[merged.length - 1];
    if (last && r[0] <= last[1]) last[1] = Math.max(last[1], r[1]);
    else merged.push(r);
  }
  return merged;
}

/// Writes `text` with the ranges wrapped in <mark>, all through text nodes.
function writeHighlighted(element, text, raw) {
  const chars = Array.from(text);
  const ranges = highlightRanges(raw, chars.length);
  if (ranges.length === 0) { setText(element, text); return; }
  // A suffix edit must not detach a highlight under the pointer. The
  // merged ranges alternate <mark> and plain text, so a cursor suffices.
  let cursor = element.firstChild;
  const write = (value, highlighted) => {
    if (highlighted) {
      if (cursor?.localName === 'mark') {
        setText(cursor, value);
        cursor = cursor.nextSibling;
      } else {
        const mark = document.createElement('mark');
        mark.className = 'tf-text__mark';
        mark.textContent = value;
        element.insertBefore(mark, cursor);
      }
    } else if (cursor?.nodeType === 3) {
      if (cursor.data !== value) cursor.data = value;
      cursor = cursor.nextSibling;
    } else {
      element.insertBefore(document.createTextNode(value), cursor);
    }
  };
  let at = 0;
  for (const [start, end] of ranges) {
    if (start > at) write(chars.slice(at, start).join(''), false);
    write(chars.slice(start, end).join(''), true);
    at = end;
  }
  if (at < chars.length) write(chars.slice(at).join(''), false);
  while (cursor) {
    const stale = cursor;
    cursor = cursor.nextSibling;
    stale.remove();
  }
}

/// Reactive textContent. Gdy ValueFormat set, formatuje wartość przez Intl.
/// `highlightsBind` (Text only) marks ranges of the text as shown, so they
/// apply after formatting.
function applyReactiveText(element, bindRef, ctx, valueFormat, highlightsBind = null) {
  const apply = () => {
    const raw = resolveBindRef(bindRef, ctx.store);
    let text = '';
    if (raw != null && valueFormat != null) {
      try {
        text = formatValue(raw, valueFormat, ctx.locale);
      } catch {
        text = String(raw);
      }
    } else if (raw != null) {
      text = String(raw);
    }
    if (highlightsBind == null) setText(element, text);
    else writeHighlighted(element, text, resolveBindRef(highlightsBind, ctx.store));
  };
  apply();
  ctx.registerCleanup(subscribeBindRef(bindRef, ctx.store, apply));
  if (highlightsBind != null) ctx.registerCleanup(subscribeBindRef(highlightsBind, ctx.store, apply));
}

// =============================================================================
// Markdown subset parsing (SAFE - DOM tree construction)
// =============================================================================

/// Parser inline marks: **bold**, _italic_, `code`, [text](https://url).
/// Tworzy listę {kind, value, href?} segmentów dla danego allowed_marks setu.
/// Nieparsowalne sekwencje pozostają jako plain text (escaped przez
/// textContent w renderer'ze).
function parseInlineMarks(text, allowedMarks) {
  const allowBold = allowedMarks.has('bold');
  const allowItalic = allowedMarks.has('italic');
  const allowCode = allowedMarks.has('code');
  const allowLink = allowedMarks.has('link');
  const out = [];
  let buf = '';
  let i = 0;
  const flush = () => {
    if (buf.length > 0) { out.push({ kind: 'text', value: buf }); buf = ''; }
  };
  while (i < text.length) {
    const ch = text[i];
    // **bold**
    if (allowBold && ch === '*' && text[i + 1] === '*') {
      const end = text.indexOf('**', i + 2);
      if (end > i + 2) {
        flush();
        out.push({ kind: 'bold', value: text.slice(i + 2, end) });
        i = end + 2;
        continue;
      }
    }
    // _italic_ - wymaga word-boundary po stronie open (nie wpośrodku snake_case).
    if (allowItalic && ch === '_') {
      const before = i === 0 ? '' : text[i - 1];
      if (!/[A-Za-z0-9_]/.test(before)) {
        const end = text.indexOf('_', i + 1);
        if (end > i + 1) {
          const after = text[end + 1];
          if (after === undefined || !/[A-Za-z0-9_]/.test(after)) {
            flush();
            out.push({ kind: 'italic', value: text.slice(i + 1, end) });
            i = end + 1;
            continue;
          }
        }
      }
    }
    // `code`
    if (allowCode && ch === '`') {
      const end = text.indexOf('`', i + 1);
      if (end > i + 1) {
        flush();
        out.push({ kind: 'code', value: text.slice(i + 1, end) });
        i = end + 1;
        continue;
      }
    }
    // [text](url)
    if (allowLink && ch === '[') {
      const closeBracket = text.indexOf(']', i + 1);
      if (closeBracket > i + 1 && text[closeBracket + 1] === '(') {
        const closeParen = text.indexOf(')', closeBracket + 2);
        if (closeParen > closeBracket + 2) {
          const label = text.slice(i + 1, closeBracket);
          const url = text.slice(closeBracket + 2, closeParen);
          if (SAFE_LINK_RE.test(url)) {
            flush();
            out.push({ kind: 'link', value: label, href: url });
            i = closeParen + 1;
            continue;
          }
        }
      }
    }
    buf += ch;
    i++;
  }
  flush();
  return out;
}

/// Renderuje listę inline-mark segmentów do DocumentFragment. SAFE -
/// wszystkie wartości przez textContent.
function renderInlineMarks(segments) {
  const frag = document.createDocumentFragment();
  for (const seg of segments) {
    let node;
    switch (seg.kind) {
      case 'bold':
        node = document.createElement('strong');
        node.textContent = seg.value;
        break;
      case 'italic':
        node = document.createElement('em');
        node.textContent = seg.value;
        break;
      case 'code':
        node = document.createElement('code');
        node.textContent = seg.value;
        break;
      case 'link':
        node = document.createElement('a');
        node.setAttribute('href', seg.href);
        node.setAttribute('rel', 'noopener noreferrer');
        node.setAttribute('target', '_blank');
        node.textContent = seg.value;
        break;
      case 'text':
      default:
        node = document.createTextNode(seg.value);
        break;
    }
    frag.appendChild(node);
  }
  return frag;
}

/// Renderuje RichText markdown z blokami. Bardzo prosty parser:
///   - heading: `# ` / `## ` / `### ` na początku linii
///   - blockquote: `> ` na początku linii
///   - list: `- ` / `* ` na początku linii (flat, brak nestingu)
///   - code_block: ```lang\n...\n```
///   - paragraf w pozostałych przypadkach
/// Wszystkie tekstowe wartości przez textContent (XSS-safe).
function renderRichTextBlocks(source, allowedBlocks, allowedMarks) {
  const root = document.createDocumentFragment();
  if (typeof source !== 'string') return root;
  const lines = source.split('\n');
  let i = 0;
  let currentList = null;
  const flushList = () => { currentList = null; };
  while (i < lines.length) {
    const line = lines[i];
    // ```lang code block
    if (allowedBlocks.has('code_block') && line.startsWith('```')) {
      flushList();
      const lang = line.slice(3).trim();
      const buf = [];
      i++;
      while (i < lines.length && !lines[i].startsWith('```')) {
        buf.push(lines[i]);
        i++;
      }
      const pre = document.createElement('pre');
      pre.classList.add('tf-richtext__code');
      if (lang.length > 0 && LANGUAGE_RE.test(lang)) pre.setAttribute('data-language', lang);
      pre.textContent = buf.join('\n');
      root.appendChild(pre);
      if (i < lines.length) i++;  // skip closing ```
      continue;
    }
    // # heading
    if (allowedBlocks.has('heading') && /^#{1,6}\s/.test(line)) {
      flushList();
      const m = line.match(/^(#{1,6})\s+(.*)$/);
      const level = m[1].length;
      const tag = `h${level}`;
      const h = document.createElement(tag);
      h.appendChild(renderInlineMarks(parseInlineMarks(m[2], allowedMarks)));
      root.appendChild(h);
      i++;
      continue;
    }
    // > blockquote
    if (allowedBlocks.has('blockquote') && line.startsWith('> ')) {
      flushList();
      const bq = document.createElement('blockquote');
      const p = document.createElement('p');
      p.appendChild(renderInlineMarks(parseInlineMarks(line.slice(2), allowedMarks)));
      bq.appendChild(p);
      root.appendChild(bq);
      i++;
      continue;
    }
    // - list
    if (allowedBlocks.has('list') && /^[-*]\s/.test(line)) {
      if (currentList == null) {
        currentList = document.createElement('ul');
        root.appendChild(currentList);
      }
      const li = document.createElement('li');
      li.appendChild(renderInlineMarks(parseInlineMarks(line.slice(2), allowedMarks)));
      currentList.appendChild(li);
      i++;
      continue;
    }
    flushList();
    // empty line skip
    if (line.trim() === '') { i++; continue; }
    // paragraph
    const p = document.createElement('p');
    p.appendChild(renderInlineMarks(parseInlineMarks(line, allowedMarks)));
    root.appendChild(p);
    i++;
  }
  return root;
}

// =============================================================================
// Text (0x0201)
// =============================================================================

export const TEXT_TAG = 0x0201;
const TEXT_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8]);

const textBindings = new WeakMap();

function updateText(prev, next, el, ctx) {
  // A document switch often changes only the path behind a label.
  if (!fieldMapEqualExcept(prev.fields, next.fields, 0)) return ctx.rehost(next);
  const content = ctx.readField(next.fields, 0);
  if (content == null) throw new TypeError('Text.content is required (BindRef)');
  if (!componentDeepEqual(content, ctx.readField(prev.fields, 0))) textBindings.get(el)(content);
  return true;
}

function renderText(component, ctx) {
  assertOnlyKnownFields(component.fields, TEXT_FIELD_KEYS, 'Text');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('Text.content is required (BindRef)');
  const style = requireEnum(ctx.readField(component.fields, 1), TEXT_STYLES, 'Text.style');
  const toneRaw = ctx.readField(component.fields, 2);
  const tone = toneRaw == null ? null : requireEnum(toneRaw, TONES, 'Text.tone');
  const alignRaw = ctx.readField(component.fields, 3);
  const align = alignRaw == null ? null : requireEnum(alignRaw, TEXT_ALIGNS, 'Text.align');
  const wrapRaw = ctx.readField(component.fields, 4);
  const wrap = wrapRaw == null ? null : requireEnum(wrapRaw, TEXT_WRAPS, 'Text.wrap');
  const maxLinesRaw = ctx.readField(component.fields, 5);
  const maxLines = maxLinesRaw == null ? null : requireU8(maxLinesRaw, 'Text.max_lines');
  checkLimits('Text', { max_lines: maxLines });
  const format = ctx.readField(component.fields, 6);
  assertValueFormat(format, 'Text.format', ctx.locale);
  // streaming: Option<BindRef> - while the bound flag is truthy the renderer
  // shows a semantic blinking caret (`.sdk-text--streaming`), so the addon
  // declares "this text is mid-stream" instead of animating its own cursor.
  const streaming = ctx.readField(component.fields, 7);
  const highlights = ctx.readField(component.fields, 8) ?? null;

  const el = ctx.host ?? document.createElement('span');
  el.classList.add('tf-text');
  el.classList.add(`tf-text--style-${style}`);
  if (tone) el.classList.add(`tf-text--tone-${tone}`);
  if (align) el.classList.add(`tf-text--align-${align}`);
  if (wrap) el.classList.add(`tf-text--wrap-${wrap}`);
  if (maxLines != null) {
    el.classList.add('tf-text--clamp');
    el.style.setProperty('--tf-text-max-lines', String(maxLines));
  }
  const scope = createCleanupScope();
  const own = { store: ctx.store, locale: ctx.locale, registerCleanup: (fn) => scope.add(fn) };
  const bind = (ref) => {
    scope.dispose();
    applyReactiveText(el, ref, own, format, highlights);
  };
  ctx.registerCleanup(() => scope.dispose());
  textBindings.set(el, bind);
  bind(content);

  if (streaming != null) {
    const applyStreaming = () => {
      const on = resolveBindRef(streaming, ctx.store) === true;
      el.classList.toggle('sdk-text--streaming', on);
    };
    applyStreaming();
    ctx.registerCleanup(subscribeBindRef(streaming, ctx.store, applyStreaming));
  } else if (ctx.host) {
    // A caret enabled by a later state change isn't part of the initial classes.
    el.classList.toggle('sdk-text--streaming', false);
  }
  return el;
}

// =============================================================================
// Heading (0x0202)
// =============================================================================

export const HEADING_TAG = 0x0202;
const HEADING_FIELD_KEYS = new Set([0, 1, 2, 3]);

function renderHeading(component, ctx) {
  assertOnlyKnownFields(component.fields, HEADING_FIELD_KEYS, 'Heading');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('Heading.content is required');
  const level = requireU8(ctx.readField(component.fields, 1), 'Heading.level');
  checkLimits('Heading', { level });
  const toneRaw = ctx.readField(component.fields, 2);
  const tone = toneRaw == null ? null : requireEnum(toneRaw, TONES, 'Heading.tone');
  const alignRaw = ctx.readField(component.fields, 3);
  const align = alignRaw == null ? null : requireEnum(alignRaw, TEXT_ALIGNS, 'Heading.align');

  const el = document.createElement(`h${level}`);
  el.classList.add('tf-heading');
  el.classList.add(`tf-heading--level-${level}`);
  if (tone) el.classList.add(`tf-heading--tone-${tone}`);
  if (align) el.classList.add(`tf-heading--align-${align}`);
  applyReactiveText(el, content, ctx, null);
  return el;
}

// =============================================================================
// Paragraph (0x0203)
// =============================================================================

export const PARAGRAPH_TAG = 0x0203;
const PARAGRAPH_FIELD_KEYS = new Set([0, 1, 2, 3, 4]);

function renderParagraph(component, ctx) {
  assertOnlyKnownFields(component.fields, PARAGRAPH_FIELD_KEYS, 'Paragraph');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('Paragraph.content is required');
  // §4 0x0203 default: style = body.
  const styleRaw = ctx.readField(component.fields, 1);
  const style = styleRaw === undefined
    ? 'body'
    : requireEnum(styleRaw, TEXT_STYLES, 'Paragraph.style');
  const allowedMarksRaw = ctx.readField(component.fields, 2);
  const allowedMarksArr = allowedMarksRaw == null ? [] : (() => {
    if (!Array.isArray(allowedMarksRaw)) {
      throw new TypeError('Paragraph.allowed_marks: expected Array<MarkdownMark>');
    }
    return allowedMarksRaw.map((m, i) => requireEnum(m, MARKDOWN_MARKS, `Paragraph.allowed_marks[${i}]`));
  })();
  const allowedMarks = new Set(allowedMarksArr);
  const allowLinks = requireBool(ctx.readField(component.fields, 3), 'Paragraph.allow_links');
  // Jeśli allow_links=false, usuwamy 'link' z allowed_marks niezależnie od
  // tego co addon zadeklarował.
  if (!allowLinks) allowedMarks.delete('link');
  const maxLinesRaw = ctx.readField(component.fields, 4);
  const maxLines = maxLinesRaw == null ? null : requireU8(maxLinesRaw, 'Paragraph.max_lines');
  checkLimits('Paragraph', { max_lines: maxLines });

  const el = document.createElement('p');
  el.classList.add('tf-paragraph');
  el.classList.add(`tf-paragraph--style-${style}`);
  if (maxLines != null) {
    el.classList.add('tf-paragraph--clamp');
    el.style.setProperty('--tf-text-max-lines', String(maxLines));
  }

  const apply = () => {
    const raw = resolveBindRef(content, ctx.store);
    const text = raw == null ? '' : String(raw);
    el.replaceChildren();
    if (allowedMarks.size > 0) {
      const segs = parseInlineMarks(text, allowedMarks);
      el.appendChild(renderInlineMarks(segs));
    } else {
      // Bez allowed_marks: plain textContent (escape XSS).
      el.textContent = text;
    }
  };
  apply();
  ctx.registerCleanup(subscribeBindRef(content, ctx.store, apply));
  return el;
}

// =============================================================================
// RichText (0x0204)
// =============================================================================

export const RICH_TEXT_TAG = 0x0204;
const RICH_TEXT_FIELD_KEYS = new Set([0, 1, 2, 3]);

function renderRichText(component, ctx) {
  assertOnlyKnownFields(component.fields, RICH_TEXT_FIELD_KEYS, 'RichText');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('RichText.content is required');
  const allowedBlocksRaw = ctx.readField(component.fields, 1);
  const allowedBlocksArr = allowedBlocksRaw == null ? [] : (() => {
    if (!Array.isArray(allowedBlocksRaw)) {
      throw new TypeError('RichText.allowed_blocks: expected Array<MarkdownBlock>');
    }
    return allowedBlocksRaw.map((b, i) => requireEnum(b, MARKDOWN_BLOCKS, `RichText.allowed_blocks[${i}]`));
  })();
  const allowedBlocks = new Set(allowedBlocksArr);
  const allowedMarksRaw = ctx.readField(component.fields, 2);
  const allowedMarksArr = allowedMarksRaw == null ? [] : (() => {
    if (!Array.isArray(allowedMarksRaw)) {
      throw new TypeError('RichText.allowed_marks: expected Array<MarkdownMark>');
    }
    return allowedMarksRaw.map((m, i) => requireEnum(m, MARKDOWN_MARKS, `RichText.allowed_marks[${i}]`));
  })();
  const allowedMarks = new Set(allowedMarksArr);
  const maxHeightRaw = ctx.readField(component.fields, 3);
  const maxHeightPx = maxHeightRaw == null ? null : requireU16(maxHeightRaw, 'RichText.max_height_px');
  checkLimits('RichText', { max_height_px: maxHeightPx });

  const el = document.createElement('div');
  el.classList.add('tf-richtext');
  if (maxHeightPx != null) {
    el.classList.add('tf-richtext--bounded');
    el.style.maxHeight = `${maxHeightPx}px`;
    el.style.overflowY = 'auto';
  }

  const apply = () => {
    const raw = resolveBindRef(content, ctx.store);
    const text = raw == null ? '' : String(raw);
    el.replaceChildren();
    el.appendChild(renderRichTextBlocks(text, allowedBlocks, allowedMarks));
  };
  apply();
  ctx.registerCleanup(subscribeBindRef(content, ctx.store, apply));
  return el;
}

// =============================================================================
// MonoBlock (0x0205)
// =============================================================================

export const MONO_BLOCK_TAG = 0x0205;
const MONO_BLOCK_FIELD_KEYS = new Set([0, 1, 2, 3]);

function renderMonoBlock(component, ctx) {
  assertOnlyKnownFields(component.fields, MONO_BLOCK_FIELD_KEYS, 'MonoBlock');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('MonoBlock.content is required');
  const maxHeightRaw = ctx.readField(component.fields, 1);
  const maxHeightPx = maxHeightRaw == null ? null : requireU16(maxHeightRaw, 'MonoBlock.max_height_px');
  checkLimits('MonoBlock', { max_height_px: maxHeightPx });
  const wordWrap = requireBool(ctx.readField(component.fields, 2), 'MonoBlock.word_wrap');
  const copyable = requireBool(ctx.readField(component.fields, 3), 'MonoBlock.copyable');

  const wrapper = document.createElement('div');
  wrapper.classList.add('tf-monoblock');
  if (wordWrap) wrapper.classList.add('tf-monoblock--wrap');

  const pre = document.createElement('pre');
  pre.classList.add('tf-monoblock__content');
  if (maxHeightPx != null) {
    pre.style.maxHeight = `${maxHeightPx}px`;
    pre.style.overflow = 'auto';
  }
  applyReactiveText(pre, content, ctx, null);
  wrapper.appendChild(pre);

  if (copyable) {
    const btn = document.createElement('button');
    btn.setAttribute('type', 'button');
    btn.classList.add('tf-monoblock__copy');
    btn.setAttribute('aria-label', I18n.t('sdk_runtime.copy_aria'));
    btn.textContent = I18n.t('common.copy');
    const onClick = async (e) => {
      e.preventDefault();
      try {
        if (globalThis.navigator && globalThis.navigator.clipboard) {
          await globalThis.navigator.clipboard.writeText(pre.textContent);
          btn.textContent = I18n.t('common.copied');
          setTimeout(() => { btn.textContent = I18n.t('common.copy'); }, 1500);
        }
      } catch {}
    };
    btn.addEventListener('click', onClick);
    ctx.registerCleanup(() => btn.removeEventListener('click', onClick));
    wrapper.appendChild(btn);
  }

  return wrapper;
}

// =============================================================================
// CodeBlock (0x0206)
// =============================================================================

export const CODE_BLOCK_TAG = 0x0206;
const CODE_BLOCK_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5]);

function renderCodeBlock(component, ctx) {
  assertOnlyKnownFields(component.fields, CODE_BLOCK_FIELD_KEYS, 'CodeBlock');

  const content = ctx.readField(component.fields, 0);
  if (content == null) throw new TypeError('CodeBlock.content is required');
  const language = requireString(ctx.readField(component.fields, 1), 'CodeBlock.language');
  const showLineNumbers = requireBool(ctx.readField(component.fields, 2), 'CodeBlock.show_line_numbers');
  const copyable = requireBool(ctx.readField(component.fields, 3), 'CodeBlock.copyable');
  const maxHeightRaw = ctx.readField(component.fields, 4);
  const maxHeightPx = maxHeightRaw == null ? null : requireU16(maxHeightRaw, 'CodeBlock.max_height_px');
  checkLimits('CodeBlock', { max_height_px: maxHeightPx });
  const highlightLinesRaw = ctx.readField(component.fields, 5);
  const highlightLines = highlightLinesRaw == null ? [] : (() => {
    if (!Array.isArray(highlightLinesRaw)) {
      throw new TypeError('CodeBlock.highlight_lines: expected Array<u32>');
    }
    return highlightLinesRaw.map((n, i) => requireU32(n, `CodeBlock.highlight_lines[${i}]`));
  })();
  const highlightSet = new Set(highlightLines);

  const wrapper = document.createElement('div');
  wrapper.classList.add('tf-codeblock');
  if (showLineNumbers) wrapper.classList.add('tf-codeblock--lineno');
  wrapper.setAttribute('data-language', language);

  const pre = document.createElement('pre');
  pre.classList.add('tf-codeblock__content');
  if (maxHeightPx != null) {
    pre.style.maxHeight = `${maxHeightPx}px`;
    pre.style.overflow = 'auto';
  }

  const apply = () => {
    const raw = resolveBindRef(content, ctx.store);
    const text = raw == null ? '' : String(raw);
    pre.replaceChildren();
    if (showLineNumbers || highlightSet.size > 0) {
      const lines = text.split('\n');
      for (let i = 0; i < lines.length; i++) {
        const lineNo = i + 1;
        const lineEl = document.createElement('div');
        lineEl.classList.add('tf-codeblock__line');
        if (highlightSet.has(lineNo)) {
          lineEl.classList.add('tf-codeblock__line--highlighted');
        }
        if (showLineNumbers) {
          const gut = document.createElement('span');
          gut.classList.add('tf-codeblock__gutter');
          gut.setAttribute('aria-hidden', 'true');
          gut.textContent = String(lineNo);
          lineEl.appendChild(gut);
        }
        const code = document.createElement('code');
        code.classList.add('tf-codeblock__code');
        code.textContent = lines[i];
        lineEl.appendChild(code);
        pre.appendChild(lineEl);
      }
    } else {
      const code = document.createElement('code');
      code.classList.add('tf-codeblock__code');
      code.textContent = text;
      pre.appendChild(code);
    }
  };
  apply();
  ctx.registerCleanup(subscribeBindRef(content, ctx.store, apply));
  wrapper.appendChild(pre);

  if (copyable) {
    const btn = document.createElement('button');
    btn.setAttribute('type', 'button');
    btn.classList.add('tf-codeblock__copy');
    btn.setAttribute('aria-label', I18n.t('sdk_runtime.copy_code_aria'));
    btn.textContent = I18n.t('common.copy');
    const onClick = async (e) => {
      e.preventDefault();
      try {
        if (globalThis.navigator && globalThis.navigator.clipboard) {
          const raw = resolveBindRef(content, ctx.store);
          await globalThis.navigator.clipboard.writeText(raw == null ? '' : String(raw));
          btn.textContent = I18n.t('common.copied');
          setTimeout(() => { btn.textContent = I18n.t('common.copy'); }, 1500);
        }
      } catch {}
    };
    btn.addEventListener('click', onClick);
    ctx.registerCleanup(() => btn.removeEventListener('click', onClick));
    wrapper.appendChild(btn);
  }

  return wrapper;
}

// =============================================================================
// Rejestracja
// =============================================================================

export function registerDataTextRenderers() {
  if (!lookupComponentRenderer(TEXT_TAG)) registerComponentRenderer(TEXT_TAG, renderText);
  if (!lookupComponentUpdater(TEXT_TAG)) registerComponentUpdater(TEXT_TAG, updateText);
  if (!lookupComponentRenderer(HEADING_TAG)) registerComponentRenderer(HEADING_TAG, renderHeading);
  if (!lookupComponentRenderer(PARAGRAPH_TAG)) registerComponentRenderer(PARAGRAPH_TAG, renderParagraph);
  if (!lookupComponentRenderer(RICH_TEXT_TAG)) registerComponentRenderer(RICH_TEXT_TAG, renderRichText);
  if (!lookupComponentRenderer(MONO_BLOCK_TAG)) registerComponentRenderer(MONO_BLOCK_TAG, renderMonoBlock);
  if (!lookupComponentRenderer(CODE_BLOCK_TAG)) registerComponentRenderer(CODE_BLOCK_TAG, renderCodeBlock);
}
