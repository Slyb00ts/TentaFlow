// ===== File: modules/project-service/parts.js - controls shared by the screens of service reports =====

import { escapeAttr, escapeHtml, formatBytes } from '/js/utils.js';
import { acknowledgeAttachmentUploads, uploadProjectAttachment } from '../project-studio-media.js';
import { T, errorText } from './words.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-choice-card.js';
import '/js/components/tf-file-input.js';

export const CATEGORIES = ['critical', 'serious', 'low'];
const CATEGORY_TONE = { critical: 'err', serious: 'warn', low: 'info' };

export const icon = (name) => `<svg class="sr-icon" aria-hidden="true"><use href="#i-${name}"></use></svg>`;

export const categoryChip = (category) => `<tf-chip variant="soft" status="${CATEGORY_TONE[category] ?? 'neutral'}" label="${escapeAttr(T(`category.${category ?? 'none'}`))}"></tf-chip>`;

/** The categories as cards with what they mean; `unknown` adds a card for whoever cannot tell yet. */
export function categoryChoice({ value = '', unknown = false, exclude = null, columns = 1 } = {}) {
  const group = document.createElement('tf-choice-group');
  group.setAttribute('marked', '');
  group.setAttribute('columns', String(columns));
  group.setAttribute('aria-label', T('category.label'));
  const cards = CATEGORIES.filter((category) => category !== exclude).map((category) => [category, T(`category.${category}_name`), T(`category.${category}_means`)]);
  if (unknown) cards.push(['', T('category.unknown_name'), T('category.unknown_means')]);
  for (const [id, heading, description] of cards) {
    const card = document.createElement('tf-choice-card');
    card.setAttribute('value', id);
    card.setAttribute('heading', heading);
    card.setAttribute('description', description);
    group.append(card);
  }
  group.setAttribute('value', value);
  return group;
}

/**
 * Files for a report or a step. They are sent as soon as they are picked; `read()` answers those
 * that arrived, `busy()` whether some are still on their way, `sent()` is called once they are saved.
 */
export function createFiles({ projectId, userId }) {
  const el = document.createElement('div');
  el.className = 'sr-attach';
  const input = document.createElement('tf-file-input');
  input.setAttribute('multiple', '');
  input.setAttribute('icon', 'paperclip');
  input.setAttribute('label', T('files.add'));
  const list = document.createElement('div');
  list.className = 'sr-files';
  el.append(input, list);
  let items = [];

  const draw = () => {
    list.replaceChildren(...items.map((item) => {
      const row = document.createElement('div');
      row.className = 'sr-file';
      row.classList.toggle('is-failed', Boolean(item.error));
      const state = item.error || (item.ready ? formatBytes(item.ready.size_bytes) : `${item.percent}%`);
      row.innerHTML = `${icon('file-text')}<span>${escapeHtml(item.name)}</span><em>${escapeHtml(state)}</em>`;
      const remove = document.createElement('tf-button');
      remove.setAttribute('variant', 'ghost');
      remove.setAttribute('size', 'sm');
      remove.setAttribute('icon', 'x');
      remove.setAttribute('aria-label', T('files.remove', { name: item.name }));
      remove.addEventListener('click', () => {
        item.stop.abort();
        items = items.filter((other) => other !== item);
        changed();
      });
      row.append(remove);
      return row;
    }));
  };
  const changed = () => {
    draw();
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };

  async function add(file) {
    const item = { name: file.name, percent: 0, ready: null, error: '', stop: new AbortController() };
    items.push(item);
    changed();
    try {
      item.ready = await uploadProjectAttachment(file, {
        projectId, userId, signal: item.stop.signal,
        onProgress: ({ offset, total }) => {
          item.percent = total ? Math.floor((offset / total) * 100) : 100;
          draw();
        },
      });
    } catch (error) {
      if (item.stop.signal.aborted) return;
      item.error = errorText(error);
    }
    changed();
  }

  input.addEventListener('change', (event) => {
    const files = [...(event.detail?.files ?? [])];
    event.stopPropagation();
    input.clear();
    files.forEach(add);
  });

  return {
    el,
    read: () => items.filter((item) => item.ready).map((item) => item.ready),
    busy: () => items.some((item) => !item.ready && !item.error),
    sent() { acknowledgeAttachmentUploads(projectId, userId, this.read()); items = []; draw(); },
    stop() { items.forEach((item) => item.stop.abort()); },
    /** A picture pasted into a text joins the files. */
    takePasted(event) {
      const files = [...(event.clipboardData?.files ?? [])];
      if (!files.length) return;
      event.preventDefault();
      files.forEach(add);
    },
  };
}
