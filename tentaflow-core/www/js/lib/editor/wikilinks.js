// =============================================================================
// File: lib/editor/wikilinks.js
// Purpose: Wiki links in the rich note editor. Typing `[[` opens suggestions
//          computed in the tab from the panel's collection (RichEditor
//          `link_collection_id` / `link_title_field`): no addon round trip per
//          keystroke. Picking a note, or the "link to <query>" row for a title
//          that does not exist yet, puts a `wiki_link` atom in place of
//          `[[query`. `wikiTarget` splits `Title#Heading|label` exactly as the
//          converter does (`tentaflow-richdoc/src/markdown/syntax.rs`);
//          `noteByTitle` resolves a clicked link's title to one note id in
//          the same collection.
// Example: plugins.push(wikiLinkPlugin(vendor, host, schema, {
//            t, enabled: () => true, collection: () => coll, titleField: () => 'title',
//            currentId: () => noteId }));
// =============================================================================

import { typeaheadPlugin } from './suggest.js';

const MAX_TARGET_CHARS = 256;
const SUGGESTIONS = 8;

/// `{target, anchor, label}` of the text inside `[[...]]`, or null.
export function wikiTarget(inner) {
  const bar = inner.indexOf('|');
  const targetPart = bar < 0 ? inner : inner.slice(0, bar);
  const label = bar < 0 ? null : inner.slice(bar + 1).trim() || null;
  const hash = targetPart.indexOf('#');
  const target = (hash < 0 ? targetPart : targetPart.slice(0, hash)).trim();
  const anchor = hash < 0 ? null : targetPart.slice(hash + 1).trim() || null;
  if (!target || [...target].length > MAX_TARGET_CHARS) return null;
  return { target, anchor, label };
}

/// Id of the one note of `coll` titled `title` (trimmed, case-insensitive),
/// or null when none or several are: the addon then resolves the link.
export function noteByTitle(coll, field, title) {
  const wanted = typeof title === 'string' ? title.trim().toLowerCase() : '';
  if (!coll || !field || !wanted) return null;
  const { ids } = coll.query({ text_fields: [field], text: title.trim() });
  let found = null;
  for (const id of ids) {
    const own = coll.item(id)?.[field];
    if (typeof own !== 'string' || own.trim().toLowerCase() !== wanted) continue;
    if (found !== null) return null;
    found = id;
  }
  return found;
}

/**
 * @param {object} opts
 * @param {(key: string, vars?: object) => string} opts.t - editor texts
 * @param {() => boolean} opts.enabled
 * @param {() => object|null} opts.collection - collection-store collection
 * @param {() => string|null} opts.titleField
 * @param {() => string|null} opts.currentId - id of the open note (left out)
 */
export function wikiLinkPlugin(vendor, host, schema, opts) {
  const wikiLink = schema.nodes.wiki_link;

  const titles = (query) => {
    const coll = opts.collection();
    const field = opts.titleField();
    if (!coll || !field) return [];
    const { ids } = coll.query({
      text_fields: [field],
      text: query,
      sort: [{ field, direction: 'asc' }],
    });
    const out = [];
    const current = opts.currentId();
    for (const id of ids) {
      if (id === current) continue;
      const title = coll.item(id)?.[field];
      if (typeof title === 'string' && title.trim()) out.push(title);
      if (out.length >= SUGGESTIONS) break;
    }
    return out;
  };

  return typeaheadPlugin(vendor, host, {
    name: 'wikilink',
    trigger: '[[',
    opensAfter: () => true,
    maxQuery: MAX_TARGET_CHARS,
    queryChars: /^[^[\]\n\ufffc]*$/,
    enabled: opts.enabled,
    t: opts.t,
    items(query) {
      const typed = query.trim();
      const found = titles(typed);
      const items = found.map((title) => ({ label: title, icon: 'file-text', title, exact: true, match: typed }));
      if (typed && !found.some((title) => title.toLowerCase() === typed.toLowerCase())) {
        items.push({ label: opts.t('rich_editor_wiki_link_to', { title: typed }), icon: 'plus', title: typed });
      }
      return { items, heading: opts.t('rich_editor_wiki_heading') };
    },
    pick(view, item, range) {
      // A note's title is the target as it is; typed text may carry `#` / `|`.
      const attrs = item.exact ? { target: item.title, anchor: null, label: null } : wikiTarget(item.title);
      if (!attrs) return;
      view.dispatch(view.state.tr.replaceWith(range.from, range.to, wikiLink.create(attrs)).scrollIntoView());
    },
  });
}
