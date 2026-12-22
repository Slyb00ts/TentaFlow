// ============ File: tf-share-dialog.js - Edit direct recipients without mutating inherited permissions ============

import { I18n } from '../i18n.js';
import './tf-alert.js';
import './tf-modal.js';
import './tf-avatar.js';
import './tf-button.js';
import './tf-person-picker.js';
import './tf-select.js';
import './tf-toggle.js';
import './tf-progress-bar.js';

const t = (key, vars) => I18n.t('shareDialog.' + key, vars);
const subjectKey = subject => subject.kind + ':' + subject.id;
const kinds = new Set(['user', 'group', 'project']);
const allowed = (subject, projects) => subject && kinds.has(subject.kind)
  && typeof subject.id === 'string' && subject.id.length > 0
  && typeof subject.name === 'string' && (subject.kind !== 'project' || projects);

function node(parent, tag, className = '') {
  const child = document.createElement(tag);
  if (className) child.className = className;
  parent.append(child);
  return child;
}

function action(parent, variant, label, icon, click) {
  const el = document.createElement('tf-button');
  el.setAttribute('size', 'sm');
  el.setAttribute('variant', variant);
  if (label) el.setAttribute('label', t(label));
  if (icon) el.setAttribute('icon', icon);
  el.addEventListener('click', click);
  parent.append(el);
  return el;
}

// Only the identity, kind and role of a directly assigned subject travel
// back to the caller. A project attachment conveys no permission.
function grants(entries) {
  return Array.from(entries.values(), ({ kind, id, access }) => ({ kind, id, access }));
}

export class TfShareDialog extends HTMLElement {
  constructor() {
    super();
    this._model = null;
    this.content = document.createElement('div');
    this._direct = new Map();
    this._rows = new Map();
  }

  connectedCallback() {
    if (!this.content.isConnected) this.append(this.content);
    this._unsubscribe = I18n.subscribe(() => {
      if (!this._model) return;
      const selection = Array.from(this._direct.values());
      const query = this._picker.query;
      this._mount(selection);
      this._picker.query = query;
      this._search(query);
    });
  }

  disconnectedCallback() {
    this._unsubscribe?.();
    this._unsubscribe = null;
  }

  set model(next) {
    if (!next || typeof next.requestId !== 'string' || !next.requestId) {
      this._clear();
      return;
    }
    const fresh = this._model?.requestId !== next.requestId
      || this._model.revision !== next.revision
      || this._model.target !== next.target || this._model.targetId !== next.targetId
      || this._model.mode !== next.mode || this._model.canProjects !== next.canProjects
      || this._model.canOrg !== next.canOrg;
    this._model = next;
    if (fresh) {
      this._linked = next.mode === 'link';
      const entries = Array.isArray(next.direct) ? next.direct.filter(it =>
        this._linked ? it?.kind === 'project' && allowed(it, next.canProjects)
          : it?.kind === 'org' || allowed(it, next.canProjects)) : [];
      this._initial = new Map(entries.map(it => [subjectKey(it), it.access]));
      this._mount(entries);
    }
    this._syncBusy();
  }

  _clear() {
    if (this._modal) {
      this._modal.open = false;
      this._modal.remove();
    }
    this._model = this._modal = this._picker = null;
    this.itemLink = null;
    this._org = this._save = this._cancel = this._copy = this._feedback = this._progress = null;
    this._body = this._list = this._status = this._initial = null;
    this._direct.clear();
    this._rows.clear();
    this.removeAttribute('open');
  }

  _mount(entries) {
    const model = this._model;
    const modal = document.createElement('tf-modal');
    modal.setAttribute('size', 'md');
    modal.setAttribute('variant', 'modal');
    modal.setAttribute('title', t(this._linked ? 'linkTitle' : 'title'));
    modal.setAttribute('subtitle', model.title || '');
    modal.addEventListener('close', e => {
      e.stopPropagation();
      if (modal === this._modal) this._close();
    });
    this._direct.clear();
    this._rows.clear();
    this._org = this._copy = null;
    const body = this._body = node(modal, 'div', 'tf-share-body');
    body.slot = 'body';

    const picker = this._picker = node(body, 'tf-person-picker');
    picker.setAttribute('autofocus', '');
    picker.setAttribute('remote', '');
    const prompt = t(this._linked ? 'findProject' : model.canProjects ? 'findAll' : 'findPeople');
    picker.setAttribute('placeholder', prompt);
    picker.setAttribute('label', prompt);
    picker.addEventListener('input', e => e.stopPropagation());
    picker.addEventListener('search', e => {
      if (picker === this._picker) this._search(e.detail.value);
    });
    picker.addEventListener('change', e => {
      const item = e.detail?.items?.[0];
      if (!item || this._model?.busy || this._picker !== picker) return;
      if (this._linked) {
        this._direct.clear();
        this._rows.clear();
        this._list.replaceChildren();
      }
      this._add({ ...item.subject, access: 'read' });
      picker.query = '';
      picker.focusSearch();
      this._refresh();
    });
    const kind = this._linked ? 'linkHint' : model.folder ? 'folderHint' : 'hint';
    node(body, 'div', 'tf-share-hint').textContent = t(kind);
    if (!this._linked && model.reconfirm) {
      const notice = node(body, 'tf-alert');
      notice.setAttribute('tone', 'warning');
      notice.setAttribute('message', t('reconfirm'));
    }
    this._list = node(body, 'div', 'tf-share-list');
    this._list.setAttribute('role', 'list');
    this._status = node(body, 'span', 'tf-share-hint');
    this._status.setAttribute('role', 'status');
    this._status.textContent = t(this._linked ? 'noProject' : 'private');
    if (!this._linked && (model.canOrg || entries.some(it => it.kind === 'org'))) {
      const org = this._org = node(body, 'tf-toggle');
      org.label = t('org');
      org.addEventListener('change', () => {
        if (this._org !== org || this._model?.busy) return;
        if (org.checked) this._direct.set('org:', { kind: 'org', id: '', access: 'read' });
        else this._direct.delete('org:');
        this._refresh();
      });
    }
    for (const it of entries) this._add(it);

    const readOnly = !this._linked && Array.isArray(model.inherited)
      ? model.inherited.filter(it => it?.kind === 'org' || allowed(it, model.canProjects)) : [];
    this._hasInherited = readOnly.length !== 0;
    if (this._hasInherited) {
      const inherited = node(body, 'div', 'tf-share-list');
      inherited.setAttribute('role', 'list');
      node(inherited, 'strong', 'tf-share-section').textContent = t('inherited');
      for (const it of readOnly) {
        const row = this._row(inherited, it);
        node(row, 'span', 'tf-share-hint').textContent = t(it.access === 'write' ? 'write' : 'read');
      }
    }

    const footer = node(modal, 'div', 'tf-share-footer');
    footer.slot = 'footer';
    this._feedback = node(footer, 'div', 'tf-share-hint');
    this._feedback.setAttribute('role', 'status');
    this._feedback.hidden = true;
    const progress = this._progress = node(footer, 'tf-progress-bar');
    progress.setAttribute('role', 'progressbar');
    progress.setAttribute('aria-label', t('saving'));
    progress.hidden = true;
    const actions = node(footer, 'div', 'tf-share-actions');
    if (this.itemLink && !this._linked) {
      this._copy = action(actions, 'ghost', 'copy', 'link', e => this._copyLink(e, modal));
      this._copy.classList.add('tf-share-copy');
    }
    this._cancel = action(actions, 'secondary', 'cancel', null, () => {
      if (modal === this._modal) this._close();
    });
    this._save = action(actions, 'primary', 'save', null, e => {
      if (modal !== this._modal || !e.isTrusted || this._model.busy || !this._dirty()) return;
      this.dispatchEvent(new CustomEvent('submit', { detail: {
        requestId: this._model.requestId, entries: grants(this._direct),
      } }));
    });
    this._save.dataset.testid = 'share-save';
    if (this._modal) {
      this._modal.open = false;
      this._modal.remove();
    }
    this._modal = modal;
    this.content.append(modal);
    this._syncBusy();
    this.setAttribute('open', '');
    modal.open = true;
  }

  _search(query) {
    if (!this._model || this._model.busy) return;
    this.dispatchEvent(new CustomEvent('input', {
      detail: { requestId: this._model.requestId, query: String(query).trim() },
    }));
  }

  _close() {
    if (!this._model || this._model.busy) return;
    const { requestId } = this._model;
    this._clear();
    this.dispatchEvent(new CustomEvent('close', { detail: { requestId } }));
  }

  async _copyLink(event, modal) {
    if (modal !== this._modal || !this.itemLink || !event.isTrusted) return;
    let message;
    try {
      await navigator.clipboard.writeText(this.itemLink);
      message = t('copied');
    } catch {
      message = t('copyFailed');
    }
    if (modal !== this._modal) return;
    this._feedback.textContent = message;
    this._feedback.hidden = false;
  }

  _row(parent, it) {
    const row = node(parent, 'div', 'tf-share-row');
    row.dataset.subject = it.kind;
    row.setAttribute('role', 'listitem');
    const name = it.kind === 'org' ? t('org') : it.name;
    const avatar = node(row, 'tf-avatar');
    avatar.setAttribute('size', 'sm');
    avatar.setAttribute('initials', Array.from(name).slice(0, 2).join('').toUpperCase());
    const info = node(row, 'span', 'tf-share-person');
    node(info, 'strong').textContent = name;
    if (it.kind !== 'org') node(info, 'span', 'tf-share-hint').textContent = t(it.kind);
    return row;
  }

  _add(it) {
    if (it.kind === 'org' && this._org) {
      this._org.checked = true;
      this._direct.set('org:', { kind: 'org', id: '', access: 'read' });
      return;
    }
    if (!allowed(it, this._model.canProjects) || (this._linked && it.kind !== 'project')) return;
    const key = subjectKey(it);
    if (this._direct.has(key)) return;
    const entry = { ...it, access: it.access === 'write' ? 'write' : 'read' };
    this._direct.set(key, entry);
    const row = this._row(this._list, entry);
    this._rows.set(key, row);
    if (!this._linked) {
      const role = node(row, 'tf-select');
      role.setAttribute('aria-label', t('role', { name: entry.name }));
      role.setOptions(['read', 'write'].map(value => ({ value, label: t(value) })), entry.access);
      role.addEventListener('change', e => {
        if (!e.detail || this._direct.get(key) !== entry || this._model?.busy) return;
        entry.access = e.detail.value === 'write' ? 'write' : 'read';
        this._refresh();
      });
    }
    const remove = action(row, 'ghost', null, 'x', () => {
      if (this._direct.get(key) !== entry || this._model?.busy) return;
      this._direct.delete(key);
      this._rows.delete(key);
      row.remove();
      this._refresh();
      this._picker.focusSearch();
    });
    remove.setAttribute('data-aria-label', t(this._linked ? 'unlink' : 'remove', { name: entry.name }));
    remove.classList.add('tf-share-remove');
    remove.setAttribute('title', remove.getAttribute('data-aria-label'));
  }

  _dirty() {
    if (!this._linked && this._model.reconfirm) return true;
    if (this._initial.size !== this._direct.size) return true;
    for (const [key, { access }] of this._direct) {
      if (this._initial.get(key) !== access) return true;
    }
    return false;
  }

  _refresh() {
    this._status.hidden = this._direct.size > 0 || this._hasInherited;
    this._list.hidden = this._rows.size === 0;
    this._save.toggleAttribute('disabled', Boolean(this._model.busy) || !this._dirty());
    if (this._org) this._org.toggleAttribute('disabled', !this._model.canOrg && !this._org.checked);
  }

  _syncBusy() {
    const busy = Boolean(this._model.busy);
    this._modal.toggleAttribute('no-close', busy);
    this._modal.toggleAttribute('no-dismiss', busy);
    this._body.inert = busy;
    this._save.setAttribute('label', t(busy ? 'saving' : 'save'));
    this._cancel.toggleAttribute('disabled', busy);
    if (this._copy) this._copy.toggleAttribute('disabled', busy);
    if (!busy) this._progress.hidden = true;
    this._refresh();
  }

  set suggestions(result) {
    if (!this._model) return;
    if (result == null) {
      this._picker.items = [];
      return;
    }
    if (result.requestId !== this._model.requestId
        || result.query !== this._picker.query.trim() || !Array.isArray(result.items)) return;
    this._picker.items = result.items
      .filter(it => allowed(it, this._model.canProjects) && !this._direct.has(subjectKey(it))
        && (!this._linked || it.kind === 'project'))
      .map(subject => ({
        id: subjectKey(subject),
        kind: subject.kind === 'user' ? 'person' : subject.kind,
        name: subject.name,
        role: subject.description || t(subject.kind),
        subject,
      }));
  }

  set progress(value) {
    if (!this._model?.busy || value?.requestId !== this._model.requestId) return;
    const done = Number(value.done);
    const total = Number(value.total);
    if (!Number.isSafeInteger(done) || !Number.isSafeInteger(total) || total < 1 || done < 0 || done > total) return;
    const percent = Math.round(100 * done / total);
    this._progress.setAttribute('label', t('progress', { done, total }));
    this._progress.setAttribute('value', String(percent));
    this._progress.setAttribute('aria-valuenow', String(percent));
    this._progress.hidden = false;
  }
}

customElements.define('tf-share-dialog', TfShareDialog);
