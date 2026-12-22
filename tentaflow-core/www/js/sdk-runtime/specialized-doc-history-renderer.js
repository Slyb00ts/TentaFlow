// =============================================================================
// File: sdk-runtime/specialized-doc-history-renderer.js
// Purpose: Renderer for DocHistory (0x0614) - the version timeline of a
//          collaborative note (N08). The versions never travel in panel
//          state: the renderer opens the same room entry as the note's
//          editor (`doc_path` = `{note_id, handle}`) and reads the list Core
//          pushes with `Versions`, newest first, grouped by day. Picking a
//          version writes its id under `version_path` (a `__ui` path), which
//          the editor's own `version_path` reads to show the comparison;
//          Escape clears it. "Mark version" names the current point. Core
//          lists versions only to a `Write` handle: with a `Read` one the
//          renderer offers no history at all, only the newest version number.
//          With `doc_id` (SPEC §2.4) the timeline follows the document the
//          browser opened for the panel's editor: it reads that store entry
//          (never opens one itself) and the picked version lives under
//          `<version_map_path>.<doc_id>`; `doc_path` is not read then.
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/specialized/text_io.rs (DocHistory),
//           docs/ADDON_UI_COMPONENT_CATALOG_v1.md §8 (0x0614).
// =============================================================================

import { registerComponentRenderer, lookupComponentRenderer, localSetState, componentDeepEqual } from './component-renderer.js';
import { resolveBindRef, subscribeBindRef } from './bind-resolver.js';
import {
  docRef, docIdOf, optionalPath, uiPath, versionPathOf,
} from './specialized-rich-editor-renderer.js';
import { docStore } from '../lib/collab/doc-store.js';
import { placeChildren, setAttr, setText } from '../lib/dom-patch.js';
import {
  versionAvatars, authorNames, versionKind, versionDetail, charsText, formatDate, formatTime, markVersionFlow,
} from '../lib/editor/version-actions.js';
import { I18n } from '../i18n.js';

const t = (key, vars) => I18n.t(`sdk_runtime.${key}`, vars);

export const DOC_HISTORY_TAG = 0x0614;
const DH_FIELD_KEYS = new Set([0, 1, 2, 3, 4]);
const DAY_MS = 86_400_000;

function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}

function startOfDay(ms) {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

function dayLabel(ms) {
  const date = formatDate(ms);
  const days = Math.round((startOfDay(Date.now()) - startOfDay(ms)) / DAY_MS);
  if (days === 0) return t('doc_history_today', { date });
  if (days === 1) return t('doc_history_yesterday', { date });
  return date;
}

function div(cls, text) {
  const el = document.createElement('div');
  el.className = cls;
  if (text != null) el.textContent = text;
  return el;
}

function renderDocHistory(component, ctx) {
  assertOnlyKnownFields(component.fields, DH_FIELD_KEYS, 'DocHistory');
  const docPath = optionalPath(ctx.readField(component.fields, 0), 'DocHistory.doc_path');
  if (docPath === null) throw new TypeError('DocHistory.doc_path is required');
  const fixedVersionPath = uiPath(ctx.readField(component.fields, 1), 'DocHistory.version_path');
  if (fixedVersionPath === null) throw new TypeError('DocHistory.version_path is required');
  const docIdBind = ctx.readField(component.fields, 2) ?? null;
  const handlesPath = optionalPath(ctx.readField(component.fields, 3), 'DocHistory.handles_path');
  const versionMapPath = uiPath(ctx.readField(component.fields, 4), 'DocHistory.version_map_path');
  const docMode = docIdBind != null;
  if (docMode && handlesPath === null) throw new TypeError('DocHistory.doc_id requires handles_path');
  const shownId = () => (docMode ? docIdOf(resolveBindRef(docIdBind, ctx.store)) : null);
  // With a version map the picked version is the shown document's own.
  const versionPath = () => {
    if (versionMapPath === null) return fixedVersionPath;
    const d = shownId();
    return d ? versionPathOf(versionMapPath, d) : null;
  };

  const el = div('tf-doc-history');
  el.dataset.componentId = component.id ?? '';
  let entry = null;
  let unsubscribe = null;
  let ref = null;
  let seq = 0;

  const read = (path) => {
    try {
      return ctx.store.read(path);
    } catch {
      return null;
    }
  };
  // A pick not yet in the store: keys pressed in quick succession step on
  // from it instead of from the store's older value.
  let picked;
  const selected = () => {
    const path = versionPath();
    const id = path ? read(path) : null;
    const stored = typeof id === 'string' ? id : null;
    if (picked !== undefined && picked !== stored) return picked;
    picked = undefined;
    return stored;
  };
  const select = (id) => {
    const path = versionPath();
    if (!path) return;
    picked = id;
    ctx.runLocal(localSetState(path, id), null);
  };

  const list = div('tf-doc-history__list');
  list.setAttribute('role', 'listbox');
  list.tabIndex = 0;
  list.setAttribute('aria-label', t('doc_history_label'));
  list.addEventListener('keydown', (event) => {
    const versions = entry?.versions ?? [];
    if (!versions.length) return;
    const at = versions.findIndex((v) => v.id === selected());
    let next = null;
    if (event.key === 'ArrowDown') next = Math.min(versions.length - 1, at + 1);
    else if (event.key === 'ArrowUp') next = Math.max(0, at < 0 ? 0 : at - 1);
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = versions.length - 1;
    else if (event.key === 'Escape' && at >= 0) {
      event.preventDefault();
      select(null);
      return;
    } else return;
    event.preventDefault();
    if (next !== at) select(versions[next].id);
  });
  list.addEventListener('click', (event) => {
    const row = event.target.closest?.('.tf-doc-history__ver');
    if (row && list.contains(row)) select(row.dataset.id);
  });

  const row = (version) => {
    const kind = versionKind(version);
    const r = div('tf-doc-history__ver');
    r.id = `tf-doc-history-${component.id ?? ''}-${version.id}`;
    r.dataset.id = version.id;
    r.dataset.kind = kind;
    r.setAttribute('role', 'option');
    r.append(div('tf-doc-history__dot'), versionAvatars(version.authors));
    const main = div('tf-doc-history__main');
    const top = div('tf-doc-history__top');
    const name = document.createElement('b');
    name.textContent = t('rich_editor_version', { n: version.number });
    top.append(name);
    const time = document.createElement('time');
    time.dateTime = new Date(version.createdMs).toISOString();
    time.textContent = formatTime(version.createdMs);
    top.append(time);
    const sub = div('tf-doc-history__sub');
    const k = document.createElement('span');
    k.className = 'tf-doc-history__kind';
    k.textContent = t(`version_kind_${kind}`);
    sub.append(k);
    const detail = versionDetail(t, version);
    if (detail) sub.append(` · ${detail}`);
    const meta = div('tf-doc-history__meta', `${authorNames(version.authors)} · ${charsText(t, version)}`);
    main.append(top, sub, meta);
    r.append(main);
    return { el: r, time, version };
  };

  const mark = document.createElement('tf-button');
  mark.setAttribute('variant', 'secondary');
  mark.setAttribute('size', 'sm');
  mark.setAttribute('icon', 'star');
  mark.textContent = t('version_mark');
  mark.addEventListener('click', () => {
    if (entry) markVersionFlow(entry, t);
  });
  const keys = document.createElement('span');
  keys.className = 'tf-doc-history__keys';
  for (const key of ['↑', '↓']) {
    const kbd = document.createElement('kbd');
    kbd.textContent = key;
    keys.append(kbd);
  }
  keys.append(` ${t('doc_history_keys')}`);
  const tools = div('tf-doc-history__tools');
  tools.append(mark, keys);
  const note = div('tf-doc-history__note', t('doc_history_note'));

  const chip = document.createElement('tf-chip');
  chip.setAttribute('status', 'accent');
  chip.textContent = t('doc_history_current');
  const empty = div('tf-doc-history__empty', t('doc_history_empty'));
  const readonly = div('tf-doc-history__readonly');
  let visible = false;
  let shown = null;
  let active = null;
  let rows = new Map();
  let days = new Map();

  const clearHistory = () => {
    shown = null;
    active = null;
    picked = undefined;
    rows.clear();
    days.clear();
    chip.remove();
    list.replaceChildren();
    setAttr(list, 'aria-activedescendant', null);
    el.replaceChildren();
  };

  const updateRows = (versions) => {
    const nextRows = new Map();
    const nextDays = new Map();
    const children = [];
    let day = null;
    for (const version of versions) {
      const d = startOfDay(version.createdMs);
      if (d !== day) {
        day = d;
        const label = days.get(day) ?? div('tf-doc-history__day');
        setText(label, dayLabel(day));
        nextDays.set(day, label);
        children.push(label);
      }
      let item = rows.get(version.id);
      if (!item || !componentDeepEqual(item.version, version)) {
        item = row(version);
        item.el.setAttribute('aria-selected', 'false');
      }
      nextRows.set(version.id, item);
      children.push(item.el);
    }
    const first = nextRows.get(versions[0]?.id);
    if (first && chip.nextSibling !== first.time) first.time.before(chip);
    if (!first) chip.remove();
    for (const [id, item] of rows) if (nextRows.get(id) !== item) item.el.remove();
    for (const [d, label] of days) if (!nextDays.has(d)) label.remove();
    rows = nextRows;
    days = nextDays;
    placeChildren(list, children);
    if (el.firstChild !== tools) el.replaceChildren(tools);
    if (versions.length && list.parentNode !== el) {
      empty.remove();
      el.append(list, note);
    } else if (!versions.length && empty.parentNode !== el) {
      list.remove();
      note.remove();
      el.append(empty);
    }
    shown = versions;
  };

  const render = () => {
    if (entry?.access !== 'write') {
      if (shown) clearHistory();
      if (entry?.access == null) {
        readonly.remove();
        return;
      }
      const head = entry.versionHead ? `${t('rich_editor_version', { n: entry.versionHead })}. ` : '';
      setText(readonly, `${head}${t('doc_history_read_only')}`);
      if (readonly.parentNode !== el) el.append(readonly);
      return;
    }
    // The room publishes versions even while another pane is selected.
    // Never build a hidden timeline just to discard it on the next switch.
    if (!visible && !shown) return;
    if (shown !== entry.versions) updateRows(entry.versions);
    const next = rows.get(selected())?.el ?? null;
    if (next === active) return;
    setAttr(active, 'aria-selected', 'false');
    active = next;
    setAttr(active, 'aria-selected', 'true');
    setAttr(list, 'aria-activedescendant', active?.id);
    active?.scrollIntoView?.({ block: 'nearest' });
  };

  ctx.effect(() => {
    const observer = new IntersectionObserver((changes) => {
      visible = changes[changes.length - 1].isIntersecting;
      if (visible) render();
    });
    observer.observe(el);
    return () => observer.disconnect();
  });

  const unbind = () => {
    if (unsubscribe) unsubscribe();
    unsubscribe = null;
    clearHistory();
    if (entry) {
      const held = entry;
      entry = null;
      if (!docMode) docStore().then((store) => store.release(held)).catch(() => {});
    }
  };

  if (docMode) {
    // The entry the editor's PanelDocs keeps; a new document starts with no
    // pick of its own carried over.
    let unwatch = null;
    let watched = null;
    const follow = (next) => {
      if (next === entry) return;
      unbind();
      entry = next;
      if (entry) unsubscribe = entry.subscribe(render);
      render();
    };
    const applyId = () => {
      const d = shownId();
      if (d === watched) return;
      watched = d;
      picked = undefined;
      const mine = ++seq;
      if (unwatch) unwatch();
      unwatch = null;
      follow(null);
      if (!d) return;
      docStore()
        .then((store) => {
          if (mine !== seq) return;
          unwatch = store.watch(ctx.store.addon_id, d, follow);
        })
        .catch((e) => console.error('[doc-history] store unavailable:', e?.message ?? e));
    };
    applyId();
    ctx.registerCleanup(subscribeBindRef(docIdBind, ctx.store, applyId));
    if (versionMapPath !== null) ctx.registerCleanup(ctx.store.subscribe(versionMapPath, render));
    ctx.registerCleanup(() => {
      seq += 1;
      if (unwatch) unwatch();
      unbind();
    });
    return el;
  }

  const applyDoc = () => {
    const next = docRef(read(docPath));
    if (next && ref && next.noteId === ref.noteId && next.handle === ref.handle) return;
    ref = next;
    const mine = ++seq;
    unbind();
    render();
    if (!next) return;
    docStore()
      .then((store) => {
        if (mine !== seq) return;
        entry = store.acquire(ctx.store.addon_id, next.noteId, next.handle);
        unsubscribe = entry.subscribe(render);
        render();
      })
      .catch((e) => console.error('[doc-history] open failed:', e?.message ?? e));
  };
  applyDoc();
  ctx.registerCleanup(ctx.store.subscribe(docPath, applyDoc));
  ctx.registerCleanup(ctx.store.subscribe(fixedVersionPath, render));
  ctx.registerCleanup(() => {
    seq += 1;
    unbind();
  });
  return el;
}

export function registerSpecializedDocHistoryRenderer() {
  if (!lookupComponentRenderer(DOC_HISTORY_TAG)) {
    registerComponentRenderer(DOC_HISTORY_TAG, renderDocHistory);
  }
}
