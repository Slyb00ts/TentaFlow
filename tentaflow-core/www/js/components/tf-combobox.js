// =============================================================================
// File: tf-combobox.js
// Description: <tf-combobox> - autocomplete input with dropdown suggestions.
//   Attributes: placeholder, value, disabled, label, clearable, min-chars,
//   free-input, clear-on-select (for adding several items to a collection),
//   keep-typed (with free-input: the options only suggest. None is preselected,
//   so Enter keeps the typed text until an option is reached with the arrows,
//   and opening the field lists them all, not only those like its value),
//   choice (the value is one of the options, named by a pick or by the page.
//   The page keeps .options complete while nothing is typed: opening the field
//   again lists them all with the held one marked, typing starts a new search,
//   and leaving or pressing Enter without a move keeps what was chosen. An empty
//   field preselects nothing either, so Enter there is not a pick),
//   wrap-selected (with choice: while the list is closed the chosen name is shown
//   whole, on as many lines as it needs, where a text field would cut it. The
//   real input stays the control, also for assistive technology).
//   The open list stays within what is visible around the field, below it or above.
//   Method: clear() - empties the field without a change event, also while it is
//   being typed in, and closes the list.
//   Property: .options (array of {value, label, description, icon, group,
//   disabled}); icon may be a string or a DOM Element (e.g. an SVG node).
//   Events: change (detail: {value, label} - value/label are null on clear,
//   free-input commits on Enter or change carry {value: <raw text>, label: null, free: true}),
//   input (detail: {query}).
// =============================================================================

import { I18n } from '/js/i18n.js';

// In px: between the field and its list, between the list and the edge of what is
// visible, the least worth opening a list to (about two options), and how much more
// room the other side must have before the list moves there.
const GAP = 4;
const EDGE = 8;
const LIST_MIN = 88;
const SIDE_SLACK = 16;

class TfCombobox extends HTMLElement {
  static get observedAttributes() {
    return ['placeholder', 'value', 'disabled', 'label', 'clearable', 'min-chars', 'free-input', 'wrap-selected', 'aria-label'];
  }

  constructor() {
    super();
    this._wrap = null;
    this._input = null;
    this._selectedEl = null;
    this._labelEl = null;
    this._clearBtn = null;
    this._popover = null;
    this._optionEls = [];
    this._options = [];
    this._activeIdx = -1;
    this._isOpen = false;
    this._wantsOpen = false;
    this._above = false;
    this._frame = 0;
    this._committedText = null;
    // Stable per-instance prefix for option element ids (aria-activedescendant).
    this._uid = `tfcb-${Math.random().toString(36).slice(2, 8)}`;
    this._onInput = this._onInput.bind(this);
    this._onKeyDown = this._onKeyDown.bind(this);
    this._onFocus = this._onFocus.bind(this);
    this._onPress = this._onPress.bind(this);
    this._onDocClick = this._onDocClick.bind(this);
  }

  connectedCallback() {
    if (!this._wrap) {
      this._build();
      // Options assigned before the element was connected could not render
      // yet (popover did not exist) - materialize them now.
      if (this._options.length > 0) this._rebuildOptions();
    }
    this._update();
    document.addEventListener('click', this._onDocClick);
  }

  disconnectedCallback() {
    document.removeEventListener('click', this._onDocClick);
    this._close();
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal) return;
    if (name === 'value') this._committedText = newVal ?? '';
    if (!this._wrap) return;
    this._update();
  }

  get value() {
    return this._input ? this._input.value : (this.getAttribute('value') || '');
  }

  set value(v) {
    const next = v ?? '';
    this._committedText = next;
    this.setAttribute('value', next);
    // Never clobber in-progress typing - mirror only when not focused.
    if (this._input && document.activeElement !== this._input) this._input.value = next;
    this._syncField();
  }

  get disabled() { return this.hasAttribute('disabled'); }

  set disabled(v) {
    if (v) this.setAttribute('disabled', '');
    else this.removeAttribute('disabled');
    if (this._input) this._input.disabled = !!v;
    this._syncField();
  }

  get options() { return this._options; }

  set options(arr) {
    const active = this._options[this._activeIdx];
    const scrolled = this._popover?.scrollTop ?? 0;
    this._options = Array.isArray(arr) ? arr : [];
    this._rebuildOptions();
    if (!this._input) return;
    // The highlight stays with its option, not with a position another one took.
    this._setActive(active ? this._options.findIndex((opt) => opt.value === active.value && !opt.disabled) : -1);
    this._filterOptions(this._query());
    // The whole list told again, better described, stays where the reader has it.
    if (this._isOpen && !this._query()) this._popover.scrollTop = scrolled;
    if (this._wantsOpen && document.activeElement === this._input) this._open();
  }

  focus() { this._input?.focus(); }

  clear() {
    this._committedText = '';
    this.setAttribute('value', '');
    if (!this._input) return;
    this._input.value = '';
    this._close();
    this._syncField();
  }

  _build() {
    this.innerHTML = '';
    const wrap = document.createElement('div');
    wrap.className = 'tf-combobox';

    const labelEl = document.createElement('span');
    labelEl.className = 'tf-combobox-label';
    labelEl.id = `${this._uid}-label`;
    labelEl.style.display = 'none';
    wrap.appendChild(labelEl);

    const input = document.createElement('input');
    input.type = 'text';
    input.className = 'tf-combobox-input';
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-haspopup', 'listbox');
    input.setAttribute('aria-expanded', 'false');
    input.setAttribute('aria-autocomplete', 'list');
    input.addEventListener('input', this._onInput);
    input.addEventListener('change', (event) => {
      event.stopPropagation();
      if (this.hasAttribute('free-input')) this._commitFreeText();
    });
    input.addEventListener('keydown', this._onKeyDown);
    input.addEventListener('focus', this._onFocus);
    input.addEventListener('mousedown', this._onPress);
    wrap.appendChild(input);

    const selectedEl = document.createElement('span');
    selectedEl.className = 'tf-combobox-selected';
    selectedEl.setAttribute('aria-hidden', 'true');
    selectedEl.hidden = true;
    wrap.appendChild(selectedEl);

    const clearBtn = document.createElement('button');
    clearBtn.type = 'button';
    clearBtn.className = 'tf-combobox-clear';
    clearBtn.setAttribute('aria-label', I18n.t('components.clear_selection'));
    clearBtn.textContent = '×';
    clearBtn.hidden = true;
    clearBtn.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (this.hasAttribute('disabled')) return;
      this.clear();
      this.dispatchEvent(new CustomEvent('change', {
        bubbles: true,
        detail: { value: null, label: null },
      }));
    });
    wrap.appendChild(clearBtn);

    const popover = document.createElement('div');
    popover.className = 'tf-combobox-popover';
    popover.hidden = true;
    popover.setAttribute('role', 'listbox');
    wrap.appendChild(popover);

    this.appendChild(wrap);
    this._wrap = wrap;
    this._labelEl = labelEl;
    this._clearBtn = clearBtn;
    this._input = input;
    this._selectedEl = selectedEl;
    this._popover = popover;
  }

  _update() {
    const placeholder = this.getAttribute('placeholder') || '';
    const value = this.getAttribute('value') || '';
    const disabled = this.hasAttribute('disabled');
    const label = this.getAttribute('label') || '';

    this._input.placeholder = placeholder;
    if (document.activeElement !== this._input) this._input.value = value;
    this._input.disabled = disabled;
    this._labelEl.textContent = label;
    this._labelEl.style.display = label ? '' : 'none';
    // The focusable element is the inner <input>; mirror the accessible name
    // onto it (visible label wins over a host aria-label).
    const ariaLabel = this.getAttribute('aria-label') || '';
    if (label) {
      this._input.setAttribute('aria-labelledby', this._labelEl.id);
      this._input.removeAttribute('aria-label');
    } else if (ariaLabel) {
      this._input.setAttribute('aria-label', ariaLabel);
      this._input.removeAttribute('aria-labelledby');
    } else {
      this._input.removeAttribute('aria-labelledby');
      this._input.removeAttribute('aria-label');
    }
    this._syncField();
  }

  _minChars() {
    const raw = parseInt(this.getAttribute('min-chars') || '0', 10);
    return Number.isInteger(raw) && raw > 0 ? raw : 0;
  }

  // The clear button and the whole chosen name follow what the field holds.
  _syncField() {
    if (!this._input) return;
    const show = this.hasAttribute('clearable') && this._input.value.length > 0;
    this._clearBtn.hidden = !show;
    this._clearBtn.disabled = this.hasAttribute('disabled');
    const held = this.hasAttribute('wrap-selected') && this._holdsChoice();
    this._selectedEl.textContent = held ? this._input.value : '';
    this._selectedEl.hidden = !held;
    // An open list needs the input itself, whose selected text typing replaces.
    // The name only turns invisible then, so the list does not jump under the pointer.
    this._wrap.classList.toggle('tf-combobox--shows-selected', held && !this._isOpen);
  }

  _rebuildOptions() {
    if (!this._popover) return;
    this._popover.innerHTML = '';
    this._optionEls = [];
    const groups = new Map();

    for (let i = 0; i < this._options.length; i++) {
      const opt = this._options[i];
      let container = this._popover;

      if (opt.group) {
        if (!groups.has(opt.group)) {
          const groupEl = document.createElement('div');
          groupEl.className = 'tf-combobox-group';
          const header = document.createElement('div');
          header.className = 'tf-combobox-group-header';
          header.textContent = opt.group;
          groupEl.appendChild(header);
          this._popover.appendChild(groupEl);
          groups.set(opt.group, groupEl);
        }
        container = groups.get(opt.group);
      }

      const el = document.createElement('div');
      el.className = 'tf-combobox-option';
      el.setAttribute('role', 'option');
      el.setAttribute('data-idx', String(i));
      el.id = `${this._uid}-opt-${i}`;
      if (opt.disabled) {
        el.classList.add('tf-combobox-option--disabled');
        el.setAttribute('aria-disabled', 'true');
      }

      if (opt.icon) {
        const iconEl = document.createElement('span');
        iconEl.className = 'tf-combobox-option-icon';
        // Icons may arrive as ready DOM nodes (e.g. SVG built by an icon
        // renderer) - append them instead of stringifying.
        if (opt.icon && typeof opt.icon === 'object' && opt.icon.nodeType === 1) {
          iconEl.appendChild(opt.icon);
        } else {
          iconEl.textContent = opt.icon;
        }
        el.appendChild(iconEl);
      }

      const labelEl = document.createElement('span');
      labelEl.className = 'tf-combobox-option-label';
      labelEl.textContent = opt.label || '';
      el.appendChild(labelEl);

      if (opt.description) {
        const descEl = document.createElement('span');
        descEl.className = 'tf-combobox-option-desc';
        descEl.textContent = opt.description;
        el.appendChild(descEl);
      }

      el.addEventListener('mousedown', (e) => {
        e.preventDefault();
        this._commitOption(i);
      });

      container.appendChild(el);
      this._optionEls.push({ el, opt, idx: i, visible: true });
    }
  }

  // Whether the text names what was chosen, as opposed to a search for it.
  _holdsChoice() {
    const text = this._input.value;
    return this.hasAttribute('choice') && text !== '' && text === this._committedText;
  }

  // The option shown as chosen. Of several under one name none is singled out.
  _heldNode() {
    if (!this._holdsChoice()) return null;
    const same = this._optionEls.filter((n) => n.opt.label === this._input.value);
    return same.length === 1 ? same[0] : null;
  }

  // What the options are narrowed by. A committed value is not a search.
  _query() {
    const text = this._input.value;
    const kept = this.hasAttribute('keep-typed') && text === (this._committedText ?? '');
    return kept || this._holdsChoice() ? '' : text;
  }

  // The option Enter takes before the arrows moved, or none.
  _preselect() {
    const visible = this._visibleNodes();
    const none = this.hasAttribute('keep-typed') || (this.hasAttribute('choice') && !this._query());
    this._setActive(visible.length > 0 && !none ? visible[0].idx : -1);
  }

  _filterOptions(query) {
    const q = query.trim().toLowerCase();
    for (const n of this._optionEls) {
      const label = (n.opt.label || '').toLowerCase();
      const desc = (n.opt.description || '').toLowerCase();
      n.visible = q.length === 0 || label.includes(q) || desc.includes(q);
      n.el.hidden = !n.visible;
    }
    for (const group of this._popover.querySelectorAll('.tf-combobox-group')) {
      group.hidden = !group.querySelector('.tf-combobox-option:not([hidden])');
    }
    if (this.hasAttribute('choice')) {
      const held = this._heldNode();
      for (const n of this._optionEls) n.el.setAttribute('aria-selected', String(n === held));
    }
    this._place();
    // Reset active when current becomes hidden.
    const cur = this._optionEls[this._activeIdx];
    if (!cur || !cur.visible) this._preselect();
  }

  _visibleNodes() {
    return this._optionEls.filter(n => n.visible && !n.opt.disabled);
  }

  _setActive(idx) {
    this._activeIdx = idx;
    for (const n of this._optionEls) {
      n.el.classList.toggle('active', n.idx === idx);
    }
    if (idx >= 0) {
      const n = this._optionEls[idx];
      if (n?.el.id) this._input.setAttribute('aria-activedescendant', n.el.id);
      if (n?.el.scrollIntoView) {
        try { n.el.scrollIntoView({ block: 'nearest' }); } catch {}
      }
    } else {
      this._input.removeAttribute('aria-activedescendant');
    }
  }

  _moveActive(dir) {
    const vis = this._visibleNodes();
    if (vis.length === 0) return;
    let curPos = vis.findIndex(n => n.idx === this._activeIdx);
    if (curPos < 0) curPos = vis.indexOf(this._heldNode());
    let nextPos = curPos < 0
      ? (dir > 0 ? 0 : vis.length - 1)
      : (curPos + dir + vis.length) % vis.length;
    this._setActive(vis[nextPos].idx);
  }

  _open() {
    if (this.hasAttribute('disabled')) return;
    // Gate every open path (input, focus, arrow keys): never open with no
    // options, and respect the min-chars search threshold.
    const minChars = this._minChars();
    if (minChars > 0 && this._input.value.length < Math.max(minChars, 1)) return;
    // Remember an eligible query while its remote options are still arriving.
    this._wantsOpen = true;
    // The name of a choice is selected, so typing replaces it with a new search.
    if (!this._isOpen && this._holdsChoice()) this._input.select();
    if (this._isOpen || this._optionEls.length === 0) return;
    this._isOpen = true;
    this._popover.hidden = false;
    this._input.setAttribute('aria-expanded', 'true');
    this._wrap.classList.add('tf-combobox--open');
    this._above = false;
    this._popover.style.cssText = '';
    this._listMax = parseFloat(getComputedStyle(this._popover).maxHeight) || Infinity;
    this._cutters = this._findCutters();
    if (this.hasAttribute('keep-typed') || this.hasAttribute('choice')) this._filterOptions(this._query());
    // Placed before an option is scrolled to, which would else scroll the page to a list reaching out of it.
    this._place();
    this._watchPlace();
    this._preselect();
    try { this._heldNode()?.el.scrollIntoView({ block: 'nearest' }); } catch {}
    this._syncField();
  }

  // The boxes that cut off what reaches out of them. The walk follows the composed
  // tree, as a window scrolls its content in its shadow root, and ends at a box
  // fixed to the screen, which nothing around it cuts.
  _findCutters() {
    const found = [];
    for (let n = this._wrap; n && n !== document.body; n = n.assignedSlot || n.parentNode || n.host) {
      if (!(n instanceof Element)) continue;
      const { overflowY, position } = getComputedStyle(n);
      if (overflowY && overflowY !== 'visible' && n.clientHeight) found.push(n);
      if (position === 'fixed') break;
    }
    return found;
  }

  // Where the field stands in what is visible around it: `[its top, its bottom, top, bottom]`.
  // The on-screen keyboard of a phone shrinks only the visual viewport.
  _sight() {
    const field = this._input.getBoundingClientRect();
    const screen = window.visualViewport;
    let top = screen?.offsetTop ?? 0;
    let bottom = top + (screen?.height ?? window.innerHeight);
    for (const box of this._cutters) {
      const edge = box.getBoundingClientRect().top + box.clientTop;
      top = Math.max(top, edge);
      bottom = Math.min(bottom, edge + box.clientHeight);
    }
    return [field.top, field.bottom, top, bottom];
  }

  // The list hangs on the field, so it travels with it by itself. Here it only gets the
  // side with more room, unless it fits below, and a height that ends within sight.
  _place() {
    if (!this._isOpen) return;
    const list = this._popover;
    // A page may lay the list out in its own flow instead.
    if (getComputedStyle(list).position === 'static') { list.style.cssText = ''; return; }
    const [fieldTop, fieldBottom, top, bottom] = this._sight();
    const above = fieldTop - top - GAP - EDGE;
    const below = bottom - fieldBottom - GAP - EDGE;
    const whole = Math.min(this._listMax, list.scrollHeight + list.offsetHeight - list.clientHeight);
    const [here, there] = this._above ? [above, below] : [below, above];
    if (here < whole && there > here + SIDE_SLACK) this._above = !this._above;
    // What reaches out of a box below can be scrolled to, above its start it cannot.
    if (above < LIST_MIN) this._above = false;
    const room = this._above ? above : below;
    list.style.maxHeight = `${Math.floor(Math.min(this._listMax, Math.max(room, LIST_MIN)))}px`;
    list.style.top = this._above ? 'auto' : '';
    list.style.bottom = this._above ? `calc(100% - ${this._input.offsetTop - GAP}px)` : '';
    // The end of a list in sight must not go on to scroll the page away under the finger.
    list.style.overscrollBehavior = room < LIST_MIN ? '' : 'contain';
  }

  // Follows scrolling, resizing, the on-screen keyboard and the opening move of a window alike.
  _watchPlace() {
    let last = this._sight().join();
    const look = () => {
      const now = this._sight().join();
      if (now !== last) {
        last = now;
        this._place();
      }
      this._frame = requestAnimationFrame(look);
    };
    this._frame = requestAnimationFrame(look);
  }

  _close() {
    this._wantsOpen = false;
    if (!this._isOpen) return;
    this._isOpen = false;
    cancelAnimationFrame(this._frame);
    this._popover.hidden = true;
    this._input.setAttribute('aria-expanded', 'false');
    this._wrap.classList.remove('tf-combobox--open');
    this._activeIdx = -1;
    for (const n of this._optionEls) n.el.classList.remove('active');
    this._syncField();
  }

  _commitOption(idx) {
    if (idx < 0 || idx >= this._options.length) return;
    const opt = this._options[idx];
    if (opt.disabled) return;
    this._input.value = this.hasAttribute('clear-on-select') ? '' : opt.label || '';
    this._committedText = this._input.value;
    this.setAttribute('value', this._input.value);
    this._close();
    this._syncField();
    this.dispatchEvent(new CustomEvent('change', {
      bubbles: true,
      detail: { value: opt.value, label: opt.label },
    }));
  }

  _commitFreeText() {
    if (this.hasAttribute('disabled')) return;
    const text = this._input.value;
    this._close();
    if (text === this._committedText) return;
    this._committedText = text;
    this.setAttribute('value', text);
    this._syncField();
    this.dispatchEvent(new CustomEvent('change', {
      bubbles: true,
      detail: { value: text, label: null, free: true },
    }));
  }

  _onInput(event) {
    // Consumers receive the query event from this component, never an untyped inner-input event.
    event.stopPropagation();
    if (this.hasAttribute('disabled')) return;
    const q = this._input.value;
    const committedText = this._committedText;
    this.setAttribute('value', q);
    // Typing gives a choice up: its name typed again is a search like any other.
    this._committedText = this.hasAttribute('choice') ? null : committedText;
    this._filterOptions(q);
    const minChars = this._minChars();
    if (minChars > 0 && q.length < minChars) {
      // Below the search threshold the popover must stay closed.
      if (this._isOpen) this._close();
    } else if (!this._isOpen && q.length >= Math.max(minChars, 1)) {
      this._open();
    }
    this._syncField();
    this.dispatchEvent(new CustomEvent('input', {
      bubbles: true,
      detail: { query: q },
    }));
  }

  _onKeyDown(e) {
    if (this.hasAttribute('disabled')) return;
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        if (!this._isOpen) this._open();
        else this._moveActive(1);
        return;
      case 'ArrowUp':
        e.preventDefault();
        if (!this._isOpen) this._open();
        else this._moveActive(-1);
        return;
      case 'Home': {
        if (!this._isOpen) return;
        e.preventDefault();
        const vis = this._visibleNodes();
        if (vis.length > 0) this._setActive(vis[0].idx);
        return;
      }
      case 'End': {
        if (!this._isOpen) return;
        e.preventDefault();
        const vis = this._visibleNodes();
        if (vis.length > 0) this._setActive(vis[vis.length - 1].idx);
        return;
      }
      case 'Enter':
        e.preventDefault();
        if (this._isOpen && this._activeIdx >= 0) {
          this._commitOption(this._activeIdx);
        } else if (this.hasAttribute('free-input')) {
          this._commitFreeText();
        } else if (this._holdsChoice()) {
          this._close();
        }
        return;
      case 'Escape':
        if (this._isOpen) e.preventDefault();
        this._close();
        return;
      case 'Tab':
        this._close();
        return;
    }
  }

  _onFocus() {
    if (this.hasAttribute('disabled')) return;
    if (this._input.value.length < this._minChars()) return;
    this._open();
  }

  // Pressing a choice nobody is searching for opens the list and keeps a held name
  // selected, where the browser would put the caret. It also reports no focus when
  // the field has kept it since the last pick. While the list is open a press
  // places the caret.
  _onPress(e) {
    if (e.button !== 0 || this._isOpen || this.hasAttribute('disabled') || !this.hasAttribute('choice') || this._query()) return;
    e.preventDefault();
    this._input.focus();
    this._open();
  }

  _onDocClick(e) {
    if (!this._isOpen && !this._wantsOpen) return;
    if (this.contains(e.target)) return;
    this._close();
  }
}

customElements.define('tf-combobox', TfCombobox);
export { TfCombobox };
