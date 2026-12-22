// ============ File: controls.js - Local search, graph layers, timeline, selection and accessible navigation ============

import { I18n } from '../../i18n.js';
import { setText as text } from '../../lib/dom-patch.js';
import '../tf-button.js';
import '../tf-list.js';
import '../tf-searchbox.js';
import '../tf-select.js';
import '../tf-slider.js';
import '../tf-toggle.js';
import { nodeColor } from './renderer.js';

const t = (key, vars) => I18n.t('relationGraph.' + key, vars);
const DAY_MS = 86_400_000;
export const day = ms => Math.floor(ms / DAY_MS);
const known = new Set([
  'note', 'person', 'organization', 'tag', 'project', 'topic', 'entity',
  'wiki-link', 'mention', 'relation', 'similarity', 'bridge', 'project-link',
]);

function category(key) {
  return known.has(key) ? t('kinds.' + key) : key || t('other');
}

function element(parent, tag, className = '') {
  const el = document.createElement(tag);
  if (className) el.className = className;
  parent.append(el);
  return el;
}

function attr(el, name, value) {
  if (el.getAttribute(name) !== String(value)) el.setAttribute(name, String(value));
}

function caption(el, key) {
  const label = t(key);
  attr(el, 'data-aria-label', label);
  attr(el, 'title', label);
}

function button(parent, icon, key, action, labeled = false) {
  const el = document.createElement('tf-button');
  el.setAttribute('size', 'sm');
  el.setAttribute('variant', 'ghost');
  el.setAttribute('icon', icon);
  if (labeled) el.setAttribute('label', t(key));
  caption(el, key);
  el.addEventListener('click', action);
  parent.append(el);
  return el;
}

// Both the search suggestions and the full list keep keyed rows. The
// active row and its focus survive an incremental change to another label.
class NodeList {
  constructor(parent, host, pick) {
    this.host = host;
    this.list = element(parent, 'tf-list', 'tf-graph-nodes');
    this.items = [];
    this.rows = new Map();
    const self = this;
    this.list.navigable = true;
    this.list.rowSource = {
      get count() { return self.items.length; },
      rowHeight: 36,
      keyAt: i => this.items[i],
      renderRow: (i, key) => {
        const row = document.createElement('div');
        row.className = 'tf-graph-row';
        this.rows.set(key, {
          dot: element(row, 'span', 'tf-graph-dot'),
          title: element(row, 'span', 'tf-graph-title'),
          kind: element(row, 'span', 'tf-graph-type'),
        });
        this.refreshRow(key);
        return row;
      },
      releaseRow: (_, key) => this.rows.delete(key),
    };
    this.list.querySelector('[role=listbox]').setAttribute('aria-label', t('list'));
    this.list.addEventListener('item-click', e => pick(e.detail.key, false));
    this.list.addEventListener('item-activate', e => pick(e.detail.key, true));
  }

  refreshRow(key) {
    const node = this.host.nodeById(key);
    if (!node) return;
    const row = this.rows.get(key);
    const color = 'var(--tf-' + nodeColor(node, this.host.colorBy) + ')';
    if (row.dot.style.backgroundColor !== color) row.dot.style.backgroundColor = color;
    text(row.title, node.label || t('untitled'));
    text(row.kind, category(node.nodeType));
  }

  update(items, selected, resetScroll = false) {
    if (resetScroll) this.list.scrollToTop();
    if (this.items.length !== items.length || items.some((n, i) => n.id !== this.items[i])) {
      this.items = items.map(n => n.id);
      this.list.refresh();
    }
    if (this.list.selectedKey !== selected) this.list.selectedKey = selected;
    for (const key of this.rows.keys()) this.refreshRow(key);
  }
}

export class GraphControls {
  constructor(host) {
    this.host = host;
    this.root = element(host, 'div', 'tf-graph-tools');
    if (!host.controls) return;
    this.bar = element(this.root, 'div', 'tf-graph-bar');
    const box = element(this.bar, 'div', 'tf-graph-search');
    this.search = element(box, 'tf-searchbox');
    this.search.setAttribute('placeholder', t('search'));
    this.search.setAttribute('shortcut', '/');
    this.search.setAttribute('size', 'sm');
    this.search.setAttribute('debounce', '0');
    this.search.value = host._query;
    this.suggestions = element(box, 'div', 'tf-graph-suggestions tf-graph-card');
    this.suggestions.hidden = true;
    this.results = new NodeList(this.suggestions, host, id => {
      this.suggestions.hidden = true;
      host._select(id, true);
      host._canvas.focus();
    });
    this.noResults = element(this.suggestions, 'span', 'tf-graph-message');
    text(this.noResults, t('noResults'));
    this.search.addEventListener('search', e => {
      e.stopPropagation();
      host.search(e.detail.value);
    });
    this.search.addEventListener('focusin', () => this.updateSearch());
    this.search.addEventListener('keydown', e => {
      if (e.key === 'Enter' && host._results.length) {
        this.suggestions.hidden = true;
        const id = host._results[0].id;
        host._select(id, !host.listMode);
        if (host.listMode) this.full.list.querySelector('[role=listbox]').focus();
        else host._canvas.focus();
      } else if (e.key === 'ArrowDown' && !this.suggestions.hidden && host._results.length) {
        e.preventDefault();
        this.results.list.querySelector('[role=listbox]').focus();
        this.results.list.selectedKey = host._results[0].id;
      }
    });
    box.addEventListener('focusout', e => {
      if (!box.contains(e.relatedTarget)) this.suggestions.hidden = true;
    });
    const actions = element(this.bar, 'div', 'tf-graph-actions tf-graph-card');
    this.canvasActions = element(actions, 'div', 'tf-graph-actions');
    button(this.canvasActions, 'zoom-in', 'zoomIn', () => host.zoomBy(1.3));
    button(this.canvasActions, 'zoom-out', 'zoomOut', () => host.zoomBy(1 / 1.3));
    button(this.canvasActions, 'fit', 'fit', () => host.fitView());
    this.pause = button(this.canvasActions, 'pause', 'pause', () => { host.paused = !host.paused; });
    this.filterButton = button(actions, 'filter', 'filters', () => this.toggleFilters(this.panel.hidden));
    this.switchView = this.viewButton(actions);

    this.panel = element(this.root, 'section', 'tf-graph-filters tf-graph-card tf-scroll');
    this.panel.hidden = true;
    this.panel.setAttribute('aria-label', t('filters'));
    this.legend = element(this.root, 'div', 'tf-graph-legend tf-graph-card tf-scroll');
    this.counts = element(this.legend, 'span', 'tf-graph-counts');
    this.keys = element(this.legend, 'span', 'tf-graph-keys');
    this.status = element(this.root, 'div', 'tf-graph-status tf-graph-card');
    this.status.setAttribute('role', 'status');
    this.status.hidden = true;
    this.summary = element(this.status, 'span', 'tf-graph-title');
    button(this.status, 'close', 'cancelPath', () => this.clearPath());
    this.card = element(this.root, 'section', 'tf-graph-detail tf-graph-card');
    this.card.hidden = true;
    const header = element(this.card, 'div', 'tf-graph-header');
    this.cardTitle = element(header, 'strong', 'tf-graph-title');
    button(header, 'close', 'close', () => host._select(null));
    this.meta = element(this.card, 'div', 'tf-graph-type');
    const tools = element(this.card, 'div', 'tf-graph-actions');
    this.pin = button(tools, 'pin', 'pin', () => {
      const i = host._sim.get(host.selectedNodeId);
      host.pinNode(host.selectedNodeId, !host._graph.pinned[i]);
    });
    button(tools, 'link', 'path', () => {
      this.clearPath();
      this.pathStart = host.selectedNodeId;
      this.status.hidden = false;
      text(this.summary, t('pathNext'));
    });
    this.open = button(tools, 'arrow-right', 'open', () => host._open(host.selectedNodeId), true);
    this.root.addEventListener('keydown', e => {
      if (e.key !== 'Escape') return;
      if (!this.panel.hidden) this.toggleFilters(false);
      else if (!this.status.hidden) this.clearPath();
      else if (host.listMode) host.listMode = false;
      else host._select(null);
      e.stopPropagation();
    });
  }

  destroy() { this.root.remove(); }

  viewButton(actions) {
    const host = this.host;
    return button(actions, 'list', 'list', () => {
      host.listMode = !host.listMode;
      if (host.listMode) this.full.list.querySelector('[role=listbox]').focus();
      else host._canvas.focus();
    });
  }

  // Only a centred graph has hop controls. Ordinary SDK graphs without a
  // toolbar keep their entire canvas free for the embedding application.
  updateLocalDepth() {
    const host = this.host;
    if (host._filters.centerId == null) {
      this.compact?.remove();
      this.compact = this.switchView = this.localDepth = null;
      return;
    }
    if (!this.compact) {
      this.compact = element(this.root, 'div', 'tf-graph-compact tf-graph-card tf-graph-actions');
      this.localDepth = element(this.compact, 'tf-select');
      this.localDepth.setAttribute('prefix', t('localDepth'));
      this.localDepth.setAttribute('aria-label', t('localDepth'));
      this.depthLimit = null;
      this.localDepth.addEventListener('change', e => {
        host.setFilters({ ...host._filters, depth: Number(e.detail.value) });
        host.fitView();
      });
      this.switchView = this.viewButton(this.compact);
    }
    const limit = host._filters.maxDepth ?? 3;
    if (limit !== this.depthLimit) {
      this.depthLimit = limit;
      this.localDepth.hidden = limit === 0;
      this.localDepth.setOptions(['1', '2', '3'].slice(0, limit).map(value => ({ value, label: value })));
    }
    const depth = String(host._filters.depth ?? 1);
    if (this.localDepth.value !== depth) this.localDepth.value = depth;
  }

  reset() {
    this.clearPath();
    if (this.search) this.search.value = '';
  }

  clearPath() {
    this.pathStart = null;
    if (this.status) this.status.hidden = true;
    if (this.host._path) this.host.showPath(null, null);
  }

  select(id) {
    if (!this.pathStart || !id) {
      this.clearPath();
      return;
    }
    const path = this.host.showPath(this.pathStart, id);
    this.pathStart = null;
    text(this.summary, path.length ? t('steps', { count: path.length - 1 }) : t('noPath'));
  }

  focusSearch() { this.search?.focus(); }

  updateMode() {
    const host = this.host;
    if (this.bar) {
      this.canvasActions.hidden = host.listMode;
      this.pause.hidden = host.layout !== 'force_directed';
      this.pause.setAttribute('icon', host.paused ? 'play' : 'pause');
      caption(this.pause, host.paused ? 'resume' : 'pause');
    }
    if (this.switchView) {
      this.switchView.setAttribute('icon', host.listMode ? 'network' : 'list');
      caption(this.switchView, host.listMode ? 'canvas' : 'list');
      this.switchView.hidden = Boolean(host._unavailable);
    }
    if (host.listMode && !this.listPanel) {
      this.listPanel = element(this.root, 'div', 'tf-graph-list');
      this.notice = element(this.listPanel, 'div', 'tf-graph-message');
      text(this.notice, t('unavailable'));
      this.full = new NodeList(this.listPanel, host, (id, activate) => {
        host._select(id);
        if (activate || !this.bar) host._open(id);
      });
      this.full.list.addEventListener('keydown', e => {
        if (e.key === 'Escape' && !this.bar && !host._unavailable) {
          host.listMode = false;
          host._canvas.focus();
        }
      });
      this.empty = element(this.listPanel, 'div', 'tf-graph-message');
      text(this.empty, t('noResults'));
    }
    if (this.listPanel) {
      this.listPanel.hidden = !host.listMode;
      this.notice.hidden = !host._unavailable;
      this.updateList();
    }
    this.updateSelection();
  }

  updateList() {
    if (!this.full) return;
    const host = this.host;
    if (!host.listMode) {
      if (this.full.items.length) this.full.update([], null);
      return;
    }
    const g = host._graph;
    const rows = g.nodes.filter((_, i) => g.visible[i] && (!host._query || g.matches[i]));
    this.empty.hidden = rows.length > 0;
    this.full.update(rows, host.selectedNodeId, this.lastQuery !== host._query);
    this.lastQuery = host._query;
  }

  updateSearch() {
    const host = this.host;
    if (this.search) {
      const open = !host.listMode && Boolean(host._query) && this.search.matches(':focus-within');
      this.suggestions.toggleAttribute('hidden', !open);
      this.noResults.toggleAttribute('hidden', host._results.length > 0);
      this.results.update(open ? host._results : [], null, true);
    }
    this.updateList();
  }

  updateData() {
    if (this.panel) {
      if (!this.panel.hidden) this.buildFilters();
      this.updateColors(false);
      this.pause.hidden = this.host.layout !== 'force_directed';
    }
    this.updateFilters();
  }

  updateNode(id) {
    if (this.host.selectedNodeId === id) this.updateSelection();
    if (this.full?.rows.has(id)) this.full.refreshRow(id);
  }

  updateColors(updateList = true) {
    if (!this.keys) return;
    const host = this.host;
    const g = host._graph;
    const key = host.colorBy;
    const byColor = new Map();
    for (const n of g.nodes) {
      const value = n[key];
      if (!byColor.has(value)) byColor.set(value, nodeColor(n, key));
      if (byColor.size === 12) break;
    }
    const entries = Array.from(byColor);
    const signature = JSON.stringify([key, entries]);
    if (this.legendKey !== signature) {
      this.legendKey = signature;
      for (let i = 0; i < entries.length; i++) {
        const [value, token] = entries[i];
        const item = this.keys.children[i] ?? element(this.keys, 'span', 'tf-graph-key');
        const dot = item.children[0] ?? element(item, 'span', 'tf-graph-dot');
        const color = 'var(--tf-' + token + ')';
        if (dot.style.backgroundColor !== color) dot.style.backgroundColor = color;
        const label = key === 'nodeType' ? category(value) : String(value ?? t('other'));
        text(item.children[1] ?? element(item, 'span', 'tf-graph-title'), label);
      }
      while (this.keys.children.length > entries.length) this.keys.lastElementChild.remove();
    }
    if (updateList) this.updateList();
  }

  updateFilters() {
    const host = this.host;
    const g = host._graph;
    if (this.counts) {
      this.clearPath();
      text(this.counts, t('counts', { nodes: g.nodeCount, edges: g.edgeCount }));
      attr(this.filterButton, 'data-pressed', Object.keys(host._filters).length > 0);
    } else this.updateLocalDepth();
    this.updateSearch();
    this.updateSelection();
  }

  updateSelection() {
    const host = this.host;
    if (this.full && this.full.list.selectedKey !== host.selectedNodeId) this.full.list.selectedKey = host.selectedNodeId;
    if (!this.card) return;
    const g = host._graph;
    const i = g.ids.get(host.selectedNodeId);
    this.card.toggleAttribute('hidden', !g.visible[i]);
    if (this.depth) this.depth.toggleAttribute('disabled', !g.visible[i] && !host._filters.centerId);
    if (this.card.hidden) {
      text(this.cardTitle, '');
      text(this.meta, '');
      return;
    }
    const n = g.nodes[i];
    text(this.cardTitle, n.label || t('untitled'));
    const facts = [category(n.nodeType), n.folder, n.owner, n.project];
    if (Number.isFinite(n.date)) {
      this.dateFormat ??= new Intl.DateTimeFormat(I18n.getLanguage(), { timeZone: 'UTC' });
      facts.push(this.dateFormat.format(n.date));
    }
    text(this.meta, facts.filter(Boolean).join(' · '));
    this.pin.toggleAttribute('hidden', host.listMode);
    attr(this.pin, 'data-pressed', Boolean(g.pinned[i]));
    caption(this.pin, g.pinned[i] ? 'unpin' : 'pin');
    this.open.toggleAttribute('hidden', host.canOpenNode ? !host.canOpenNode(n) : !['note', 'project'].includes(n.nodeType));
  }

  toggleFilters(open) {
    this.panel.hidden = !open;
    this.filterButton.setAttribute('data-expanded', String(open));
    if (open) this.buildFilters();
    else {
      this.panel.replaceChildren();
      this.fields = null;
      this.depth = null;
    }
  }

  // Only edits that move a timeline endpoint can change the controls.
  // A save within the same day must not rescan all authors, tags and folders.
  changesTimeline(before, after) {
    if (!this.panel || this.panel.hidden) return false;
    const old = day(before), next = day(after);
    return old !== next && (next < this.first || next > this.last || old === this.first || old === this.last);
  }

  buildFilters() {
    const host = this.host;
    const g = host._graph;
    const filters = host._filters;
    const panel = this.panel;
    // Patches can arrive while a reader is adjusting a slider or selecting
    // a folder. Keep each field mounted unless its dimension disappears.
    const previous = this.fields;
    const fields = this.fields = new Map();
    const field = (key, tag, className = '') => {
      const item = previous?.get(key) ?? { el: element(panel, tag, className) };
      fields.set(key, item);
      return item;
    };
    const header = field('header', 'div', 'tf-graph-header').el;
    if (!header.firstChild) {
      text(element(header, 'strong'), t('filters'));
      button(header, 'refresh', 'reset', () => {
        host.setFilters();
        this.buildFilters();
      });
      button(header, 'close', 'close', () => this.toggleFilters(false));
    }
    const change = patch => {
      const next = { ...host._filters, ...patch };
      for (const key of Object.keys(next)) if (next[key] == null) delete next[key];
      host.setFilters(next);
    };
    const dropdown = (title, items, selected, action) => {
      const record = field(title, 'tf-select');
      const select = record.el;
      if (!record.action) {
        select.setAttribute('label', t(title));
        select.setAttribute('aria-label', t(title));
        select.setAttribute('wrap-selected', '');
        select.addEventListener('change', e => record.action(e.detail.value));
      }
      record.action = action;
      if (!record.options || record.options.length !== items.length
          || items.some((item, i) => item.value !== record.options[i].value)) {
        record.options = items;
        select.setOptions(items, selected);
      } else if (select.value !== selected) select.value = selected;
      return select;
    };
    const colors = ['nodeType', 'group', 'owner', 'project'].filter(key =>
      key === 'nodeType' || g.nodes.some(n => n[key] != null));
    if (colors.length > 1) {
      dropdown('color', colors.map(value => ({ value, label: t(value) })), host.colorBy,
        value => { host.colorBy = value; });
    }
    const all = { label: t('all'), value: '' };
    this.depth = dropdown('depth', [all, ...[1, 2, 3].map(d => ({ value: String(d), label: String(d) }))],
      String(filters.depth ?? ''), value => {
        const center = host.selectedNodeId ?? host._filters.centerId;
        change({ centerId: value ? center : null, depth: value && center ? Number(value) : null });
        host.fitView();
      });
    this.depth.toggleAttribute('disabled', !host.selectedNodeId && !filters.centerId);
    for (const [key, values] of [['nodeTypes', g.nodeTypes], ['edgeTypes', g.edgeTypes]]) {
      if (values.size === 0) continue;
      text(field(key, 'strong').el, t(key));
      for (const value of values) {
        const toggle = field(JSON.stringify([key, value]), 'tf-toggle').el;
        if (!toggle.label) {
          toggle.label = category(value);
          toggle.addEventListener('change', () => {
            const all = host._graph[key];
            const subset = new Set(host._filters[key] ?? all);
            if (toggle.checked) subset.add(value);
            else subset.delete(value);
            change({ [key]: subset.size === all.size ? null : Array.from(subset) });
          });
        }
        toggle.toggleAttribute('checked', !filters[key] || filters[key].includes(value));
      }
    }
    for (const [key, field] of [['tags', 'tags'], ['folders', 'folder'], ['owners', 'owner'], ['projects', 'project']]) {
      const options = new Set();
      for (const n of g.nodes) {
        if (field === 'tags') {
          for (const value of n.tags ?? []) if (value) options.add(value);
        } else if (n[field]) options.add(n[field]);
      }
      if (!options.size) continue;
      const values = Array.from(options).sort();
      dropdown(field, [all, ...values.map(value => ({ label: value, value }))],
        filters[key]?.[0] ?? '', value => change({ [key]: value ? [value] : null }));
    }
    const slider = (key, min, max, step, initial, format, action) => {
      const row = field(key + '-heading', 'div', 'tf-graph-header').el;
      const record = field(key, 'tf-slider');
      const control = record.el;
      if (!record.output) {
        text(element(row, 'span'), t(key));
        record.output = element(row, 'span', 'tf-graph-type');
        control.addEventListener('input', e => {
          if (!e.detail) return;
          const value = Number(e.detail.value);
          text(record.output, record.format(value));
          record.action(value);
        });
      }
      record.action = action;
      record.format = format;
      text(record.output, format(initial));
      for (const [name, value] of Object.entries({ min, max, step, value: initial, 'aria-label': t(key) })) {
        attr(control, name, value);
      }
    };
    const maxWeight = g.maxWeight;
    if (maxWeight > 0) {
      slider('weight', 0, maxWeight, maxWeight / 100, filters.minWeight ?? 0, n => n.toFixed(2),
        minWeight => change({ minWeight: minWeight || null }));
    }
    let first = Infinity, last = -Infinity;
    for (const n of g.nodes) {
      if (!Number.isFinite(n.date)) continue;
      first = Math.min(first, n.date);
      last = Math.max(last, n.date);
    }
    this.first = first = day(first);
    this.last = last = day(last);
    if (first < last) {
      this.dateFormat ??= new Intl.DateTimeFormat(I18n.getLanguage(), { timeZone: 'UTC' });
      const format = d => this.dateFormat.format(d * DAY_MS);
      slider('from', first, last, 1, filters.from == null ? first : day(filters.from), format, value => {
        change({ from: value <= first ? null : value * DAY_MS });
      });
      slider('through', first, last, 1, filters.to == null ? last : day(filters.to), format, value => {
        change({ to: value >= last ? null : (value + 1) * DAY_MS - 1 });
      });
    }
    if (previous) {
      for (const [key, { el }] of previous) if (!fields.has(key)) el.remove();
      let next = panel.firstElementChild;
      for (const { el } of fields.values()) {
        if (el !== next) panel.insertBefore(el, next);
        next = el.nextElementSibling;
      }
    }
  }
}
