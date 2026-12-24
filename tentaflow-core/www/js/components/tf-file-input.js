// =============================================================================
// File: tf-file-input.js
// Description: <tf-file-input> - styled file upload component.
//   Attributes: accept, multiple, label, disabled, capture (user/environment),
//   hint (a line under the label), icon="<sprite-id>" (above the label),
//   no-drop (disables drag-and-drop, click-to-pick only), folder (picks and takes a whole
//   folder; detail.paths then tells for each file its path, beginning with that folder),
//   variant="icon" with
//   icon="<sprite-id>" (an icon-only trigger for a toolbar or composer; `label`
//   becomes its accessible name and tooltip, there is no drop target).
//   Events: change (detail: {files: FileList}).
//   Imperative: clear() forgets the picked files so the same file can be picked again;
//   showFiles(files) is clear() for a screen that keeps its own list (several picks, some
//   removed since): the caption names that list instead of the last pick;
//   open() opens the file picker. picking is true while it can still return a selection.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { setAttr, setText } from '../lib/dom-patch.js';

/** The files of a dropped folder. A browser hands its entries out in batches, so it is asked until none is left. */
async function filesUnder(entry, above = '') {
  const path = above + entry.name;
  if (entry.isFile) return [{ path, file: await new Promise((resolve, reject) => { entry.file(resolve, reject); }) }];
  const reader = entry.createReader();
  const found = [];
  for (;;) {
    const batch = await new Promise((resolve, reject) => { reader.readEntries(resolve, reject); });
    if (!batch.length) return found;
    for (const inner of batch) found.push(...await filesUnder(inner, `${path}/`));
  }
}

class TfFileInput extends HTMLElement {
  static get observedAttributes() {
    return ['accept', 'multiple', 'label', 'hint', 'disabled', 'capture', 'no-drop', 'folder'];
  }

  constructor() {
    super();
    this._wrap = null;
    this._input = null;
    this._picking = false;
    this._display = null;
    this._onClick = this._onClick.bind(this);
    this._onDragOver = this._onDragOver.bind(this);
    this._onDragLeave = this._onDragLeave.bind(this);
    this._onDrop = this._onDrop.bind(this);
  }

  connectedCallback() {
    if (!this._wrap) this._build();
    this._update();
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal || !this._wrap) return;
    this._update();
  }

  _build() {
    this.innerHTML = '';

    const wrap = document.createElement('div');
    wrap.className = 'tf-file-input';

    const dropzone = document.createElement('div');
    dropzone.className = 'tf-file-input-dropzone';
    this._iconOnly = this.getAttribute('variant') === 'icon';
    dropzone.setAttribute('role', 'button');
    dropzone.setAttribute('tabindex', '0');
    dropzone.addEventListener('click', this._onClick);
    dropzone.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        this._onClick();
      }
    });
    dropzone.addEventListener('dragover', this._onDragOver);
    dropzone.addEventListener('dragleave', this._onDragLeave);
    dropzone.addEventListener('drop', this._onDrop);

    if (this._iconOnly) dropzone.classList.add('tf-file-input-icon');
    const icon = (this.getAttribute('icon') || '').replace(/[^a-z0-9_-]/gi, '');
    if (icon) {
      dropzone.innerHTML = `<svg width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-${icon}"/></svg>`;
    }
    const labelEl = document.createElement('span');
    labelEl.className = 'tf-file-input-label';
    dropzone.appendChild(labelEl);

    const hintEl = document.createElement('small');
    hintEl.className = 'tf-file-input-hint';
    dropzone.appendChild(hintEl);

    const display = document.createElement('span');
    display.className = 'tf-file-input-display';
    dropzone.appendChild(display);

    const input = document.createElement('input');
    input.type = 'file';
    input.className = 'tf-file-input-native';
    input.style.display = 'none';
    input.addEventListener('click', () => { this._picking = true; });
    input.addEventListener('cancel', () => { this._picking = false; });
    input.addEventListener('change', (e) => {
      this._picking = false;
      // Native change bubbles up to this host too; without stopping it, listeners
      // on <tf-file-input> receive a second detail-less `change` right after our
      // CustomEvent and would treat it as an empty selection.
      e.stopPropagation();
      this._picked(input.files, [...input.files].map((file) => file.webkitRelativePath || file.name));
    });

    wrap.appendChild(input);
    wrap.appendChild(dropzone);

    this.appendChild(wrap);
    this._wrap = wrap;
    this._input = input;
    this._dropzone = dropzone;
    this._labelEl = labelEl;
    this._hintEl = hintEl;
    this._display = display;
  }

  _update() {
    const accept = this.getAttribute('accept') || '';
    const multiple = this.hasAttribute('multiple');
    const label = this.getAttribute('label') || (multiple ? I18n.t('components.file_choose_many') : I18n.t('components.file_choose_one'));
    const disabled = this.hasAttribute('disabled');

    setAttr(this._input, 'accept', accept);
    setAttr(this._input, 'multiple', multiple);
    setAttr(this._input, 'capture', this.getAttribute('capture'));
    setAttr(this._input, 'webkitdirectory', this.hasAttribute('folder'));
    setText(this._labelEl, label);
    const hint = this.getAttribute('hint') || '';
    setText(this._hintEl, hint);
    this._hintEl.hidden = !hint;
    setAttr(this._input, 'aria-label', label);
    if (this._iconOnly) {
      setAttr(this._dropzone, 'aria-label', label);
      setAttr(this._dropzone, 'title', label);
    }
    this._dropzone.classList.toggle('tf-file-input-disabled', disabled);
    setAttr(this._dropzone, 'tabindex', disabled ? null : '0');
    setAttr(this._dropzone, 'aria-disabled', disabled ? 'true' : null);
  }

  _onClick() {
    if (this.hasAttribute('disabled')) return;
    this._input.click();
  }

  /// Opens the file picker, as a click on the control would (a menu entry
  /// that picks files, e.g. the editor's `/` menu).
  open() {
    this._onClick();
  }

  get picking() {
    return this._picking;
  }

  clear() {
    this.showFiles([]);
  }

  showFiles(files) {
    if (this._input) this._input.value = '';
    this._showFiles(files);
  }

  _onDragOver(e) {
    if (this.hasAttribute('disabled') || this.hasAttribute('no-drop') || this._iconOnly) return;
    e.preventDefault();
    this._dropzone.classList.add('tf-file-input-over');
  }

  _onDragLeave() {
    this._dropzone.classList.remove('tf-file-input-over');
  }

  _onDrop(e) {
    if (this.hasAttribute('disabled') || this.hasAttribute('no-drop') || this._iconOnly) return;
    e.preventDefault();
    this._dropzone.classList.remove('tf-file-input-over');
    if (this.hasAttribute('folder')) {
      // The entries are gone once this handler returns, the files under them are not.
      const entries = [...(e.dataTransfer?.items ?? [])].map((item) => item.webkitGetAsEntry?.()).filter(Boolean);
      Promise.all(entries.map((entry) => filesUnder(entry)))
        .then((found) => found.flat(), () => [])
        .then((found) => this._picked(found.map(({ file }) => file), found.map(({ path }) => path)));
    } else if (e.dataTransfer?.files) {
      this._picked(e.dataTransfer.files);
    }
  }

  _picked(files, paths) {
    this._showFiles(files);
    const detail = this.hasAttribute('folder') ? { files, paths } : { files };
    this.dispatchEvent(new CustomEvent('change', { bubbles: true, detail }));
  }

  _showFiles(files) {
    if (!files || files.length === 0) {
      this._display.textContent = '';
      return;
    }
    if (files.length === 1) {
      this._display.textContent = files[0].name;
    } else {
      this._display.textContent = I18n.t('components.files_selected', { count: files.length });
    }
  }
}

customElements.define('tf-file-input', TfFileInput);
export { TfFileInput };
