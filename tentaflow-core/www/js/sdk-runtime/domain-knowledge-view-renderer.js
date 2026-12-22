// ============ File: domain-knowledge-view-renderer.js - Display a Core view without projecting its data into addon state ============

import { subscribeKnowledgeView } from '/js/lib/knowledge/view-client.js';
import { placeChildren, setAttr, setText as text } from '../lib/dom-patch.js';
import { I18n } from '../i18n.js';
import { Router } from '../router.js';
import '../components/tf-relation-graph.js';
import {
  isolateComponentEvents, isLocalPath, lookupComponentRenderer, registerComponentRenderer,
} from './component-renderer.js';
import { assertOnlyKnownFields, requireBool, requirePath } from './data-chart-shared.js';
import { DisplayError } from './ui-limits.js';

export const KNOWLEDGE_VIEW_TAG = 0x070B;
const FIELDS = new Set([0, 1]);
const ERRORS = new Set(['denied', 'invalid', 'offline', 'unavailable', 'no_model', 'busy']);
const t = (key, vars) => I18n.t('knowledgeView.' + key, vars);

function part(parent, tag, className) {
  const element = document.createElement(tag);
  element.className = className;
  parent.append(element);
  return element;
}

function action(parent, className, click, icon) {
  const button = document.createElement('tf-button');
  button.className = className;
  button.setAttribute('size', 'sm');
  button.setAttribute('variant', 'ghost');
  if (icon) button.setAttribute('icon', icon);
  button.addEventListener('click', click);
  parent.append(button);
  return button;
}

function target(source) {
  if (source.nodeType && !['note', 'project'].includes(source.nodeType)) return null;
  if (source.nodeType === 'project' || (!source.nodeType && (source.projectId || source.fileId || source.projectName))) {
    return typeof source.projectId === 'string' && source.projectId ? 'project' : null;
  }
  return typeof source.docId === 'string' && source.docId ? 'document' : null;
}

function hitKey(hit) {
  if (typeof hit.title !== 'string' || typeof hit.author !== 'string' || typeof hit.text !== 'string'
      || (hit.location != null && typeof hit.location !== 'string')
      || (hit.projectName != null && typeof hit.projectName !== 'string')) {
    throw new DisplayError('invalid knowledge result');
  }
  if (typeof hit.docId === 'string' && hit.docId && hit.projectId == null
      && hit.projectName == null && hit.fileId == null) return 'd:' + hit.docId;
  if (hit.docId == null && typeof hit.projectId === 'string' && hit.projectId
      && typeof hit.fileId === 'string' && hit.fileId) return 'p:' + JSON.stringify([hit.projectId, hit.fileId]);
  throw new DisplayError('invalid knowledge source');
}

// Resolve every reference against the previous ranking before changing
// the DOM. A missing row or a duplicate identity invalidates the stream
// rather than accidentally assigning a citation to a different source.
function rankedChanges(previous, hits, order) {
  if (!(order instanceof Uint32Array) || order.length > 50 || !Array.isArray(hits)
      || hits.length > order.length) throw new DisplayError('invalid knowledge ranking');
  const updates = new Array(order.length);
  for (const hit of hits) {
    const number = hit?.number;
    if (!Number.isSafeInteger(number) || number < 1 || number > order.length
        || order[number - 1] !== 0 || updates[number - 1]) throw new DisplayError('invalid result position');
    updates[number - 1] = hit;
  }
  const ranked = new Map();
  for (let i = 0; i < order.length; i++) {
    const update = updates[i];
    const key = update ? hitKey(update) : previous[order[i] - 1]?.key;
    if (!key || ranked.has(key)) throw new DisplayError('missing or duplicate knowledge source');
    ranked.set(key, update);
  }
  return ranked;
}

class KnowledgeView {
  constructor(controls, bound) {
    this.controls = controls;
    this.bound = bound;
    this.root = document.createElement('section');
    this.root.className = 'tf-knowledge-view';
    this.content = part(this.root, 'div', 'tf-knowledge-content tf-scroll');
    isolateComponentEvents(this.content);
    this.status = part(this.content, 'div', 'tf-knowledge-status');
    this.status.setAttribute('role', 'status');
    this.hits = new Map();
    this.clear();
  }

  clear() {
    this.graph?.remove();
    this.answer?.remove();
    this.sources?.remove();
    this.graph = this.answer = this.sources = this.tail = null;
    this.hits.clear();
    this.ranking = [];
    this.pending = '';
    this.message();
  }

  message(key = '') {
    this.statusKey = key;
    this.status.toggleAttribute('hidden', !key);
    text(this.status, key ? t(key) : '');
    this.root.classList.toggle('tf-knowledge-active', Boolean(key || this.graph || this.answer || this.sources));
  }

  open(source) {
    const kind = target(source);
    if (kind === 'project') {
      Router.navigate('projekty', { projectId: source.projectId, tab: 'knowledge' });
    } else if (kind === 'document') {
      // A local two-way selection is committed before the associated
      // navigation sequence reads it. Project identifiers never enter it.
      if (this.bound) this.root.dispatchEvent(new CustomEvent('change', { detail: { value: source.docId } }));
      this.root.dispatchEvent(new CustomEvent('node_click', { detail: { node_id: source.docId } }));
    }
  }

  snapshot(frame) {
    if (!this.graph) {
      this.clear();
      const graph = this.graph = document.createElement('tf-relation-graph');
      graph.controls = this.controls;
      graph.openOnClick = !this.controls;
      graph.canOpenNode = node => target(node) != null;
      graph.addEventListener('node_open', e => {
        if (this.graph !== graph) return;
        const node = graph.nodeById(e.detail.node_id);
        if (node) this.open(node);
      });
      // Configure the hidden local view before it starts a layout worker.
      graph.setGraph(frame);
      graph.setNeighborhood(frame.centerId, frame.depth);
      this.content.append(graph);
    } else {
      this.graph.setGraph(frame);
      this.graph.setNeighborhood(frame.centerId, frame.depth);
    }
    this.message();
  }

  replaceHits(hits, order) {
    const ranked = rankedChanges(this.ranking, hits, order);
    if (this.answer) {
      this.answer.remove();
      this.answer = this.tail = null;
      this.pending = '';
      for (const record of this.hits.values()) record.citation = null;
    }
    for (const [key, record] of this.hits) {
      if (ranked.has(key)) continue;
      this.hits.delete(key);
      record.row.remove();
    }
    this.ranking.length = 0;
    if (!ranked.size) {
      this.sources?.remove();
      this.sources = null;
      this.message('empty');
      return;
    }
    if (!this.sources) this.sources = part(this.content, 'ol', 'tf-knowledge-sources');
    for (const [key, update] of ranked) {
      const record = this.hits.get(key) ?? this.createSource(key);
      const number = this.ranking.push(record);
      const renumber = record.number !== number;
      if (update) {
        record.hit = update;
        text(record.title, update.title || t('untitled'));
        text(record.author, [update.projectName, update.author, update.location].filter(Boolean).join(' · '));
        text(record.snippet, update.text);
      }
      if (renumber) {
        record.number = number;
        text(record.badge, '[' + number + ']');
        this.translateSource(record);
      }
    }
    placeChildren(this.sources, this.ranking.map(record => record.row));
    this.message();
  }

  createSource(key) {
    const row = document.createElement('li');
    row.className = 'tf-knowledge-source';
    row.tabIndex = -1;
    const badge = part(row, 'span', 'tf-knowledge-number');
    const body = part(row, 'div', 'tf-knowledge-body');
    const record = {
      key, row, badge,
      title: part(body, 'strong', 'tf-knowledge-title'),
      author: part(body, 'span', 'tf-knowledge-author'),
      snippet: part(body, 'p', 'tf-knowledge-snippet'),
    };
    record.open = action(row, 'tf-knowledge-open', () => {
      if (this.hits.get(key) === record) this.open(record.hit);
    }, 'arrow-right');
    this.hits.set(key, record);
    return record;
  }

  translateSource(record) {
    const key = target(record.hit) === 'project' ? 'openProject' : 'openDocument';
    const label = t(key, { number: record.number });
    setAttr(record.open, 'data-aria-label', label);
    setAttr(record.open, 'title', label);
    if (record.citation) setAttr(record.citation, 'data-aria-label', t('citation', { number: record.number }));
  }

  append(delta, flush = false) {
    if (!this.ranking.length || this.ranking.length > 12 || typeof delta !== 'string') {
      throw new DisplayError('invalid knowledge answer');
    }
    if (!this.answer) {
      this.answer = document.createElement('article');
      this.answer.className = 'tf-knowledge-answer';
      this.answer.setAttribute('aria-label', t('answer'));
      this.answer.setAttribute('aria-busy', 'true');
      this.status.after(this.answer);
      this.tail = document.createTextNode('');
      this.answer.append(this.tail);
      this.message();
    }
    // A reference can span deltas. Only hold its incomplete suffix and
    // append user/model text literally, never as HTML, URLs or markdown.
    let chunk = this.pending + delta;
    this.pending = flush ? '' : /\[\d{0,6}$/.exec(chunk)?.[0] ?? '';
    if (this.pending) chunk = chunk.slice(0, -this.pending.length);
    let at = 0;
    for (const match of chunk.matchAll(/\[(\d{1,6})\]/g)) {
      const number = Number(match[1]);
      const record = this.ranking[number - 1];
      // One focus stop per source bounds the number of controls even
      // when a model repeats the same reference thousands of times.
      if (record?.citation) continue;
      this.tail.appendData(chunk.slice(at, match.index));
      at = match.index + match[0].length;
      // Hits arrive before the first delta. A generated reference outside
      // that numbered set has no source and must never be shown as evidence.
      if (!record) continue;
      const button = record.citation = action(this.answer, 'tf-knowledge-citation', () => {
        if (record.citation !== button || this.ranking[number - 1] !== record) return;
        record.row.focus({ preventScroll: true });
        record.row.scrollIntoView({ block: 'nearest' });
      });
      button.setAttribute('label', match[0]);
      button.setAttribute('data-aria-label', t('citation', { number }));
      this.tail = document.createTextNode('');
      this.answer.append(this.tail);
    }
    this.tail.appendData(chunk.slice(at));
  }

  translate() {
    this.message(this.statusKey);
    this.answer?.setAttribute('aria-label', t('answer'));
    for (const record of this.hits.values()) this.translateSource(record);
  }

  receive(frame) {
    switch (frame.kind) {
      case 'graph': this.snapshot(frame); break;
      case 'patch':
        if (!this.graph) throw new DisplayError('graph patch without a snapshot');
        this.graph.patchGraph(frame);
        this.graph.setNeighborhood(frame.centerId, frame.depth);
        break;
      case 'hits': this.replaceHits(frame.hits, frame.hitOrder); break;
      case 'answer': this.append(frame.delta); break;
      case 'finish':
        if (this.pending) this.append('', true);
        this.answer?.removeAttribute('aria-busy');
        if (!this.graph && !this.answer && !this.sources) this.message(frame.pending ? 'pending' : 'empty');
        else this.message(frame.noModel ? 'no_model' : frame.pending ? 'pending' : '');
        break;
      case 'clear': this.clear(); break;
      case 'error':
        this.clear();
        this.message(ERRORS.has(frame.code) ? frame.code : 'unavailable');
        break;
      default: throw new DisplayError('unknown knowledge frame');
    }
  }
}

function renderKnowledgeView(component, ctx) {
  assertOnlyKnownFields(component.fields, FIELDS, 'KnowledgeView');
  const path = requirePath(ctx.readField(component.fields, 0), 'KnowledgeView.handle_path');
  const controls = requireBool(ctx.readField(component.fields, 1), 'KnowledgeView.controls');
  if ((component.bind && (component.bind.kind !== 'two_way' || !isLocalPath(component.bind.path)))
      || component.handlers?.some(([kind]) => kind !== 'node_click')) {
    throw new TypeError('KnowledgeView only exposes document navigation');
  }
  const view = new KnowledgeView(controls, Boolean(component.bind));
  ctx.effect(() => {
    let current;
    let unbind;
    const sync = () => {
      const handle = ctx.store.read(path);
      if (handle === current) return;
      unbind?.();
      unbind = null;
      view.clear();
      current = handle;
      if (handle == null || handle === '') return;
      view.message('loading');
      try {
        unbind = subscribeKnowledgeView(handle, frame => view.receive(frame));
      } catch {
        view.message('invalid');
      }
    };
    sync();
    const unsubscribe = ctx.store.subscribe(path, sync);
    const language = I18n.subscribe(() => view.translate());
    return () => {
      unsubscribe();
      language();
      unbind?.();
      view.clear();
    };
  });
  return view.root;
}

export function registerKnowledgeViewRenderer() {
  if (!lookupComponentRenderer(KNOWLEDGE_VIEW_TAG)) {
    registerComponentRenderer(KNOWLEDGE_VIEW_TAG, renderKnowledgeView);
  }
}
