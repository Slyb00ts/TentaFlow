// =============================================================================
// File: sdk-runtime/specialized-rich-editor-renderer.js
// Purpose: Renderer for RichEditor (0x0613) - a collaborative note editor. The
//          document never travels in panel state: the addon opens a collab
//          handle and puts `{note_id, handle}` under `doc_path`; the content,
//          presence and saving go over the collab room channel
//          (lib/collab/*). A new handle under `doc_path` opens the note anew.
//          The renderer writes only `__ui` paths: `status_path` receives the
//          save state ("connecting" | "saving" | "saved" | "offline" |
//          "closed" | "outdated") and the editor's mode switch writes
//          `mode_path` ("visual" | "source" | "reading"). `[[` suggestions
//          read the panel collection `link_collection_id` in the tab. A
//          clicked wiki link whose title names exactly one note of that
//          collection opens locally: its id goes to `link_target_path` and the
//          component's `item_click` handler runs; any other link goes to the
//          addon's `link_action_id` with the title. `aside_slot` (right of
//          the title) and `meta_slot` (the row under it) are panel slots the
//          addon fills with SlotContent. `version_path` (`__ui`) holds the
//          id of a version picked in the note's DocHistory: while it is set
//          the editor shows that version compared with the current text, and
//          leaving the comparison clears it. `dictation_disabled_reason`
//          shows the mic disabled with that text as its tooltip, and
//          `focus_path` (`__ui`) holds whether the note's text has focus
//          (a phone shows the editor toolbar instead of the mode bar).
//          With `doc_id` (SPEC §2.4-§2.6) the browser opens the document
//          itself: the panel's PanelDocs (`ctx.docs`) asks Core with `Open`
//          when `writable` (a collection field) says the collection holds
//          it, or the addon's `reissue_action_id` otherwise, and reads the
//          answers of the latter from `handles_path`; `doc_path` is not read
//          then. `access_path` (`__ui`) receives the handle's access,
//          `pending_title` stands in for the title until the note's state
//          came, `version_map_path` keys the picked version by document and
//          `creating_path` names the document the addon's `create_action_id`
//          is creating, which is not asked for meanwhile.
// Spec ref: tentaflow-sdk-spec/src/protocol/ui/specialized/text_io.rs (RichEditor),
//           docs/ADDON_UI_COMPONENT_CATALOG_v1.md §8 (0x0613).
// =============================================================================

import { registerComponentRenderer, lookupComponentRenderer, localSetState } from './component-renderer.js';
import { resolveBindRef, subscribeBindRef } from './bind-resolver.js';
import { noteByTitle } from '../lib/editor/wikilinks.js';
import { checkLimits, DisplayError } from './ui-limits.js';

export const RICH_EDITOR_TAG = 0x0613;
const RE_FIELD_KEYS = new Set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25]);

function assertOnlyKnownFields(fields, allowedKeys, name) {
  for (const [k] of fields) {
    if (!allowedKeys.has(k)) {
      throw new TypeError(`${name}: unknown field key ${k} (allowed: ${[...allowedKeys].join(',')})`);
    }
  }
}

export function optionalPath(v, ctx) {
  if (v == null) return null;
  if (!Array.isArray(v)) throw new TypeError(`${ctx}: expected StatePath`);
  return v;
}

export function uiPath(v, ctx) {
  const path = optionalPath(v, ctx);
  if (path === null) return null;
  const root = path[0];
  if (path.length < 2 || !root || root.kind !== 'key' || root.value !== '__ui') {
    throw new TypeError(`${ctx} must be a client-owned path (__ui)`);
  }
  return path;
}

function optionalBool(v, fallback, ctx) {
  if (v == null) return fallback;
  if (typeof v !== 'boolean') throw new TypeError(`${ctx}: expected bool`);
  return v;
}

function optionalString(v, ctx) {
  if (v == null) return null;
  if (typeof v !== 'string') throw new TypeError(`${ctx}: expected string`);
  return v;
}

/// The `__ui` path of document `d` under a `version_map_path` root.
export function versionPathOf(root, d) {
  return [...root, { kind: 'key', value: d }];
}

/// A document id from a bound value: a non-empty string, else null.
export function docIdOf(value) {
  return typeof value === 'string' && value ? value : null;
}

/// `writable` of document `d` and its permission token (SPEC §2.6 rule 7):
/// for a `collection_field` reference the item object of `d` in that
/// collection (replaced on every delta of the item), so any document of the
/// panel can be judged, not only the shown one. Null value = not held.
export function writableReader(bind, ctx, shownId) {
  if (bind && bind.kind === 'collection_field') {
    return (d) => {
      const item = ctx.collections?.get(bind.collection_id)?.item(d) ?? null;
      if (!item) return { value: null, token: null };
      const v = Object.prototype.hasOwnProperty.call(item, bind.field) ? item[bind.field] : null;
      return { value: typeof v === 'boolean' ? v : null, token: item };
    };
  }
  return (d) => {
    if (d !== shownId()) return { value: null, token: null };
    const v = resolveBindRef(bind, ctx.store);
    return { value: typeof v === 'boolean' ? v : null, token: null };
  };
}

/// `{note_id, handle}` from the addon's state, or null while there is none.
export function docRef(value) {
  if (!value || typeof value !== 'object') return null;
  const noteId = value.note_id;
  let handle = value.handle;
  if (typeof handle === 'bigint') handle = handle <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(handle) : null;
  if (typeof noteId !== 'string' || !noteId || !Number.isSafeInteger(handle)) return null;
  return { noteId, handle };
}

function renderRichEditor(component, ctx) {
  assertOnlyKnownFields(component.fields, RE_FIELD_KEYS, 'RichEditor');

  const docPath = optionalPath(ctx.readField(component.fields, 0), 'RichEditor.doc_path');
  if (docPath === null) throw new TypeError('RichEditor.doc_path is required');
  const readOnlyBind = ctx.readField(component.fields, 1) ?? null;
  const placeholderBind = ctx.readField(component.fields, 2) ?? null;
  const toolbar = optionalBool(ctx.readField(component.fields, 3), true, 'RichEditor.toolbar');
  const modePath = uiPath(ctx.readField(component.fields, 4), 'RichEditor.mode_path');
  const statusPath = uiPath(ctx.readField(component.fields, 5), 'RichEditor.status_path');
  const dictation = optionalBool(ctx.readField(component.fields, 6), false, 'RichEditor.dictation');
  const linkActionId = optionalString(ctx.readField(component.fields, 7), 'RichEditor.link_action_id');
  const linkCollectionId = optionalString(ctx.readField(component.fields, 8), 'RichEditor.link_collection_id');
  const linkTitleField = optionalString(ctx.readField(component.fields, 9), 'RichEditor.link_title_field');
  const linkTargetPath = uiPath(ctx.readField(component.fields, 10), 'RichEditor.link_target_path');
  const asideSlot = optionalString(ctx.readField(component.fields, 11), 'RichEditor.aside_slot');
  const metaSlot = optionalString(ctx.readField(component.fields, 12), 'RichEditor.meta_slot');
  checkLimits('RichEditor', { aside_slot: asideSlot, meta_slot: metaSlot });
  const versionPath = uiPath(ctx.readField(component.fields, 13), 'RichEditor.version_path');
  const dictationReasonBind = ctx.readField(component.fields, 14) ?? null;
  const focusPath = uiPath(ctx.readField(component.fields, 15), 'RichEditor.focus_path');
  const docIdBind = ctx.readField(component.fields, 16) ?? null;
  const writableBind = ctx.readField(component.fields, 17) ?? null;
  const handlesPath = optionalPath(ctx.readField(component.fields, 18), 'RichEditor.handles_path');
  const versionMapPath = uiPath(ctx.readField(component.fields, 19), 'RichEditor.version_map_path');
  const pendingTitleBind = ctx.readField(component.fields, 20) ?? null;
  const accessPath = uiPath(ctx.readField(component.fields, 21), 'RichEditor.access_path');
  const reissueActionId = optionalString(ctx.readField(component.fields, 22), 'RichEditor.reissue_action_id');
  const creatingPath = uiPath(ctx.readField(component.fields, 23), 'RichEditor.creating_path');
  const createActionId = optionalString(ctx.readField(component.fields, 24), 'RichEditor.create_action_id');
  const promptPath = uiPath(ctx.readField(component.fields, 25), 'RichEditor.dictation_prompt_path');
  const docMode = docIdBind != null;
  if (promptPath && (!dictation || !docMode || promptPath.length < 2)) {
    throw new DisplayError('RichEditor.dictation_prompt_path requires __ui, dictation and doc_id');
  }
  if (docMode && (writableBind == null || handlesPath === null || !reissueActionId)) {
    throw new TypeError('RichEditor.doc_id requires writable, handles_path and reissue_action_id');
  }
  if (docMode && !ctx.docs) throw new TypeError('RichEditor.doc_id needs the panel host (ctx.docs)');
  if ((creatingPath === null) !== (createActionId === null)) {
    throw new TypeError('RichEditor.creating_path and create_action_id go together');
  }

  const el = document.createElement('tf-rich-editor');
  el.toggleAttribute('dictation', dictation);
  el.setSlots({ aside: asideSlot, meta: metaSlot });
  // The actual focus targets include a title, body, source and toolbar.
  // Let the owner's Focus handler activate the pane on keyboard entry too.
  if (component.handlers?.some(([kind]) => kind === 'focus')) {
    const entered = (event) => {
      if (event.relatedTarget instanceof Node && el.contains(event.relatedTarget)) return;
      el.dispatchEvent(new CustomEvent('focus'));
    };
    el.addEventListener('focusin', entered);
    ctx.registerCleanup(() => el.removeEventListener('focusin', entered));
  }
  // Read when `[[` is typed: the collection may still be loading then.
  const linkCollection = linkCollectionId && linkTitleField
    ? () => ctx.collections?.get(linkCollectionId) ?? null
    : null;

  const readValue = (path) => {
    try {
      return ctx.store.read(path);
    } catch {
      return null;
    }
  };

  let lastStatus = null;
  const onStatus = (status) => {
    if (!statusPath || status === lastStatus) return;
    lastStatus = status;
    ctx.runLocal(localSetState(statusPath, status), null);
  };

  const openLocally = (title) => {
    if (!linkTargetPath || !linkCollection) return false;
    const id = noteByTitle(linkCollection(), linkTitleField, title);
    if (id === null) return false;
    ctx.runLocal(localSetState(linkTargetPath, id), null);
    el.dispatchEvent(new CustomEvent('item_click', { detail: { id } }));
    return true;
  };

  const onWikiLink = linkActionId || linkTargetPath
    ? (title) => {
      if (openLocally(title) || !linkActionId) return;
      ctx.eventDispatcher.emit({
        addon_id: ctx.store.addon_id,
        panel_id: ctx.store.panel_id,
        panel_epoch: ctx.store.panel_epoch,
        source_id: component.id,
        event_kind: 'click',
        handler: { kind: 'backend', action_id: linkActionId, params: {} },
        dom_event: { detail: { title } },
      });
    }
    : null;

  const onMode = modePath
    ? (mode) => ctx.runLocal(localSetState(modePath, mode), null)
    : null;

  const shownId = () => (docMode ? docIdOf(resolveBindRef(docIdBind, ctx.store)) : null);
  const writableOf = docMode ? writableReader(writableBind, ctx, shownId) : null;
  // The picked version's path: per document under `version_map_path`.
  const currentVersionPath = () => {
    if (versionMapPath !== null) {
      const d = shownId();
      return d ? versionPathOf(versionMapPath, d) : null;
    }
    return versionPath;
  };
  const onVersion = versionPath || versionMapPath
    ? (id) => {
      const path = currentVersionPath();
      if (path) ctx.runLocal(localSetState(path, id), null);
    }
    : null;

  let focused = false;
  const onFocus = focusPath
    ? (on) => {
      if (on === focused) return;
      focused = on;
      ctx.runLocal(localSetState(focusPath, on), null);
    }
    : null;
  // An editor taken away while its text had focus leaves no stale `true`.
  if (onFocus) ctx.registerCleanup(() => onFocus(false));

  let binding = null;
  const applyOptions = () => {
    const writableNow = writableOf ? writableOf(shownId()).value : null;
    const readOnly = (readOnlyBind != null && resolveBindRef(readOnlyBind, ctx.store) === true)
      || (docMode && writableNow === false);
    const mode = modePath != null ? readValue(modePath) : null;
    const vPath = currentVersionPath();
    const versionId = vPath != null ? readValue(vPath) : null;
    const placeholder = placeholderBind != null ? resolveBindRef(placeholderBind, ctx.store) : '';
    const reason = dictationReasonBind != null ? resolveBindRef(dictationReasonBind, ctx.store) : null;
    el.configure({
      addonId: ctx.store.addon_id,
      readOnly,
      placeholder: typeof placeholder === 'string' ? placeholder : '',
      toolbar,
      mode: typeof mode === 'string' ? mode : 'visual',
      onMode,
      onStatus,
      onWikiLink,
      linkCollection,
      linkTitleField,
      versionId: typeof versionId === 'string' && versionId ? versionId : null,
      versionDoc: docMode ? shownId() : null,
      onVersion,
      dictationBlocked: typeof reason === 'string' && reason.trim() ? reason : null,
      dictationPrompt: promptPath ? docIdOf(readValue(promptPath)) : null,
      dismissDictation: promptPath ? (docId) => {
        if (docIdOf(readValue(promptPath)) === docId) ctx.runLocal(localSetState(promptPath, null), null);
      } : null,
      onFocus,
      onReopen: docMode ? () => binding?.retry() : ctx.resyncPanel,
    });
  };
  applyOptions();
  if (readOnlyBind != null) ctx.registerCleanup(subscribeBindRef(readOnlyBind, ctx.store, applyOptions));
  if (placeholderBind != null) ctx.registerCleanup(subscribeBindRef(placeholderBind, ctx.store, applyOptions));
  if (dictationReasonBind != null) ctx.registerCleanup(subscribeBindRef(dictationReasonBind, ctx.store, applyOptions));
  if (promptPath) ctx.registerCleanup(ctx.store.subscribe(promptPath, applyOptions));
  if (modePath != null) ctx.registerCleanup(ctx.store.subscribe(modePath, applyOptions));
  if (versionPath != null) ctx.registerCleanup(ctx.store.subscribe(versionPath, applyOptions));
  if (versionMapPath != null) ctx.registerCleanup(ctx.store.subscribe(versionMapPath, applyOptions));

  if (docMode) {
    bindDocument(el, ctx, {
      shownId, docIdBind, writableBind, writableOf, handlesPath, pendingTitleBind, accessPath, reissueActionId,
      creatingPath, createActionId, readValue, applyOptions,
      setBinding: (b) => { binding = b; },
    });
    return el;
  }

  const applyDoc = () => el.setDocument(docRef(readValue(docPath)));
  applyDoc();
  ctx.registerCleanup(ctx.store.subscribe(docPath, applyDoc));
  ctx.registerCleanup(() => el.setDocument(null));

  return el;
}

// Doc mode: the editor shows what the panel's PanelDocs decides for the
// bound document; every value the decision reads re-evaluates it.
function bindDocument(el, ctx, o) {
  const { writableOf } = o;
  let lastAccess;
  let published = null;
  const onView = (view) => {
    // The editor subscribes to its entry and the shelf directly. A
    // status change in a different pane must not refresh this view.
    const pending = view.doc && o.pendingTitleBind != null ? resolveBindRef(o.pendingTitleBind, ctx.store) : null;
    const pendingTitle = typeof pending === 'string' ? pending : null;
    if (published?.doc === view.doc && published.entry === view.entry
      && published.phase === view.phase && published.pendingTitle === pendingTitle) return;
    published = {
      ...view,
      pendingTitle,
      retry: () => binding.retry(),
    };
    el.showView(published);
  };
  const binding = ctx.docs.bindEditor({
    channel: JSON.stringify([o.handlesPath, o.creatingPath].map((path) =>
      path?.map((segment) => [segment.kind, String(segment.value)]))),
    docId: o.shownId,
    writableOf,
    handles: () => o.readValue(o.handlesPath),
    creatingId: () => (o.creatingPath ? docIdOf(o.readValue(o.creatingPath)) : null),
    clearCreating: () => {
      if (o.creatingPath && o.readValue(o.creatingPath) != null) ctx.runLocal(localSetState(o.creatingPath, null), null);
    },
    setAccess: (value) => {
      if (!o.accessPath || value === lastAccess) return;
      lastAccess = value;
      ctx.runLocal(localSetState(o.accessPath, value ?? null), null);
    },
    reissueActionId: o.reissueActionId,
    createActionId: o.createActionId,
    onView,
  });
  o.setBinding(binding);
  let permission = writableOf(o.shownId());
  const update = () => {
    permission = writableOf(o.shownId());
    o.applyOptions();
    binding.update();
  };
  const subscribe = (bind, callback) => ctx.registerCleanup(subscribeBindRef(bind, ctx.store, callback));
  if (o.writableBind.kind === 'collection_field') {
    // The collection's selected row can differ from a pinned document.
    // Observe the same item as writableOf, including a new grant token
    // after a previous upgrade was denied.
    const collection = ctx.collections?.get(o.writableBind.collection_id);
    if (collection) ctx.registerCleanup(collection.subscribe(() => {
      const next = writableOf(o.shownId());
      if (permission.token === next.token) return binding.resumePending();
      const changed = permission.value !== next.value;
      permission = next;
      if (changed) o.applyOptions();
      binding.update();
    }));
  } else {
    subscribe(o.writableBind, update);
  }
  subscribe(o.docIdBind, update);
  ctx.registerCleanup(ctx.store.subscribe(o.handlesPath, binding.update));
  if (o.creatingPath) ctx.registerCleanup(ctx.store.subscribe(o.creatingPath, binding.update));
  // A title from the list only labels the waiting view. Re-evaluating
  // all documents here would repeat the switch on the very same patch.
  if (o.pendingTitleBind != null) subscribe(o.pendingTitleBind, () => {
    if (published?.doc && published.doc === o.shownId()) onView(published);
  });
  ctx.registerCleanup(() => {
    binding.dispose();
    el.showView(null);
  });
}

export function registerSpecializedRichEditorRenderer() {
  if (!lookupComponentRenderer(RICH_EDITOR_TAG)) {
    registerComponentRenderer(RICH_EDITOR_TAG, renderRichEditor);
  }
}
