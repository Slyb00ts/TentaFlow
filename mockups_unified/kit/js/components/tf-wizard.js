// =============================================================================
// File: js/components/tf-wizard.js
// Description: <tf-wizard> - one way through a longer task: numbered circles at
//              the top, the title of the step, its content, and always the same
//              three buttons at the bottom (cancel, back, next). The shape comes
//              from deploying a service. All steps share one height, so the
//              buttons stay where they are from the first step to the last.
// Attributes:  step - name of the open step; finish-label - the button of the
//              last step; busy - the button waits; no-cancel.
//
// <tf-wizard-step>
//   Attributes: name, label (beside the circle), heading and hint (over the
//     content), blocked - why the next step cannot be opened yet; the sentence
//     stands beside the buttons and "next" is off.
//
// Events (all bubble):
//   `step`   { from, to, until } - before a move, cancelable; going forward waits
//            for `until(promise)` and stays where it was when that fails.
//   `finish` { until } - "next" of the last step, waits the same way.
//   `cancel` - cancel was pressed.
// Methods:   next(), back(), go(name).
// TfWizard.open({ title, icon, width, finishLabel, steps, step, onStep, onFinish })
//   opens it in a window and resolves with what `onFinish` returned, or with
//   null when it was closed. A step is { name, label, heading, hint, blocked,
//   body }, `body` a string of HTML, a node, or `(stepElement) => node|string`
//   called when the step is first opened. An error thrown by onStep / onFinish
//   leaves the step open; the caller says what is wrong inside the step.
// Example:   <tf-wizard finish-label="Utwórz">
//              <tf-wizard-step name="kind" label="Rodzaj" heading="Co podłączasz?"></tf-wizard-step>
//              <tf-wizard-step name="check" label="Sprawdź" heading="Sprawdź i utwórz"></tf-wizard-step>
//            </tf-wizard>
// =============================================================================

import { I18n } from '/js/i18n.js';
import './tf-button.js';
import { TfWindow } from './tf-window.js';

const t = (key, vars) => I18n.t('components.wizard_' + key, vars);

const button = (variant, label, attrs = {}) => {
  const b = document.createElement('tf-button');
  b.setAttribute('variant', variant);
  for (const [name, value] of Object.entries(attrs)) b.setAttribute(name, value);
  b.textContent = label;
  return b;
};

class TfWizardStep extends HTMLElement {
  static get observedAttributes() { return ['label', 'heading', 'hint', 'blocked', 'name']; }
  attributeChangedCallback() { this.closest('tf-wizard')?._later?.(); }
  connectedCallback() { this.closest('tf-wizard')?._later?.(); }
}
customElements.define('tf-wizard-step', TfWizardStep);

class TfWizard extends HTMLElement {
  static get observedAttributes() { return ['step', 'finish-label', 'busy', 'no-cancel']; }

  connectedCallback() {
    if (!this._foot) this._build();
    this._draw();
  }

  attributeChangedCallback() { if (this._foot) this._draw(); }

  get steps() { return [...this.children].filter((c) => c.localName === 'tf-wizard-step'); }
  get step() { return this.getAttribute('step') || this.steps[0]?.getAttribute('name') || ''; }
  set step(name) { this.setAttribute('step', name); }

  _later() {
    if (this._pending || !this._foot) return;
    this._pending = true;
    queueMicrotask(() => { this._pending = false; if (this.isConnected) this._draw(); });
  }

  _build() {
    this._bar = document.createElement('ol');
    this._bar.className = 'tf-steps tf-wizard__bar';
    this._bar.addEventListener('click', (event) => {
      const name = event.target.closest('button')?.dataset.step;
      if (name) this.go(name);
    });
    this._head = document.createElement('header');
    this._head.className = 'tf-wizard__head';
    this._title = document.createElement('h3');
    this._title.tabIndex = -1;
    this._hint = document.createElement('p');
    this._head.append(this._title, this._hint);
    this._foot = document.createElement('footer');
    this._foot.className = 'tf-wizard__foot';
    this._cancel = button('ghost', t('cancel'));
    this._why = document.createElement('span');
    this._why.className = 'tf-wizard__why';
    this._why.setAttribute('role', 'status');
    this._back = button('secondary', t('back'), { icon: 'chevron-left' });
    this._next = button('primary', t('next'), { 'trailing-icon': 'chevron-right' });
    this._foot.append(this._cancel, this._why, this._back, this._next);
    this._cancel.addEventListener('click', () => this.dispatchEvent(new CustomEvent('cancel', { bubbles: true })));
    this._back.addEventListener('click', () => this.back());
    this._next.addEventListener('click', () => this.next());
    this.prepend(this._bar, this._head);
    this.append(this._foot);
  }

  _draw() {
    const steps = this.steps;
    const at = Math.max(0, steps.findIndex((s) => s.getAttribute('name') === this.step));
    const busy = this.hasAttribute('busy') || !!this._waiting;
    this._bar.setAttribute('aria-label', t('steps'));
    this._bar.replaceChildren(...steps.map((step, i) => {
      const li = document.createElement('li');
      const label = step.getAttribute('label') || step.getAttribute('heading') || '';
      if (i < at) li.className = 'is-done';
      if (i === at) { li.className = 'is-current'; li.setAttribute('aria-current', 'step'); }
      const b = document.createElement(i < at ? 'button' : 'b');
      if (i < at) { b.type = 'button'; b.dataset.step = step.getAttribute('name'); b.title = t('return_to', { step: label }); b.disabled = busy; }
      b.textContent = label;
      li.append(b);
      return li;
    }));
    steps.forEach((step, i) => { step.toggleAttribute('data-open', i === at); step.inert = i !== at; });
    const step = steps[at];
    if (!step) return;
    this._title.textContent = step.getAttribute('heading') || step.getAttribute('label') || '';
    this._hint.textContent = step.getAttribute('hint') || '';
    this._hint.hidden = !this._hint.textContent;
    const last = at === steps.length - 1;
    const blocked = step.getAttribute('blocked');
    this._why.textContent = blocked || '';
    this._cancel.hidden = this.hasAttribute('no-cancel');
    this._back.hidden = at === 0;
    this._back.toggleAttribute('disabled', busy);
    const go = last ? (this.getAttribute('finish-label') || t('finish')) : t('next');
    if (this._next.textContent.trim() !== go) this._next.textContent = go;
    if (last && !busy) this._next.removeAttribute('trailing-icon');
    else this._next.setAttribute('trailing-icon', busy ? 'refresh' : 'chevron-right');
    this._next.toggleAttribute('disabled', busy || blocked !== null);
    this._next.toggleAttribute('data-busy', busy);
  }

  /// Opens a step; going back needs no permission, going forward asks first.
  async go(name) {
    const steps = this.steps;
    const from = this.step;
    const forward = steps.findIndex((s) => s.getAttribute('name') === name) > steps.findIndex((s) => s.getAttribute('name') === from);
    if (this._waiting || name === from) return false;
    if (!(await this._ask('step', { from, to: name }, forward))) return false;
    this.setAttribute('step', name);
    // The next step is announced and read from its title on.
    this._title.focus({ preventScroll: true });
    const open = this.steps.find((s) => s.getAttribute('name') === name);
    if (open) open.scrollTop = 0;
    return true;
  }

  back() {
    const steps = this.steps;
    const at = steps.findIndex((s) => s.getAttribute('name') === this.step);
    return at > 0 ? this.go(steps[at - 1].getAttribute('name')) : Promise.resolve(false);
  }

  next() {
    const steps = this.steps;
    const at = Math.max(0, steps.findIndex((s) => s.getAttribute('name') === this.step));
    if (steps[at]?.hasAttribute('blocked')) return Promise.resolve(false);
    return at < steps.length - 1 ? this.go(steps[at + 1].getAttribute('name')) : this._ask('finish', {}, true);
  }

  async _ask(name, detail, waits) {
    let wait = null;
    const event = new CustomEvent(name, { bubbles: true, cancelable: true, detail: { ...detail, until: (promise) => { wait = promise; } } });
    if (!this.dispatchEvent(event)) return false;
    if (!wait || !waits) return true;
    this._waiting = true;
    this._draw();
    try { await wait; return true; } catch { return false; } finally { this._waiting = false; this._draw(); }
  }
}

customElements.define('tf-wizard', TfWizard);

TfWizard.open = function openWizard({ title = '', icon = null, width = 640, finishLabel = '', steps = [], step = '', cls = '', onStep = null, onFinish = null } = {}) {
  return new Promise((resolve) => {
    const win = document.createElement('tf-window');
    if (cls) win.className = cls;
    for (const [name, value] of Object.entries({ title, buttons: 'close', draggable: '', modal: '', flush: '', width: String(width), 'initial-x': 'center', 'initial-y': 'center' })) win.setAttribute(name, value);
    if (icon) win.setAttribute('icon', icon);
    const wizard = document.createElement('tf-wizard');
    wizard.slot = 'body';
    if (finishLabel) wizard.setAttribute('finish-label', finishLabel);
    if (step) wizard.setAttribute('step', step);
    const bodies = new Map();
    for (const one of steps) {
      const s = document.createElement('tf-wizard-step');
      for (const name of ['name', 'label', 'heading', 'hint', 'blocked']) if (one[name]) s.setAttribute(name, one[name]);
      bodies.set(one.name, () => {
        bodies.delete(one.name);
        const body = typeof one.body === 'function' ? one.body(s) : one.body;
        if (typeof body === 'string') s.innerHTML = body; else if (body) s.append(body);
      });
      // A body that is only text or markup counts for the common height at once.
      if (typeof one.body !== 'function') bodies.get(one.name)();
      wizard.append(s);
    }
    bodies.get(step || steps[0]?.name)?.();
    let result = null;
    wizard.addEventListener('step', (event) => {
      const { from, to, until } = event.detail;
      bodies.get(to)?.();
      if (onStep) until(Promise.resolve().then(() => onStep({ from, to, wizard })));
    });
    wizard.addEventListener('finish', (event) => {
      event.detail.until(Promise.resolve().then(() => onFinish?.({ wizard })).then((value) => { result = value ?? true; win.close(true); }));
    });
    wizard.addEventListener('cancel', () => win.close());
    win.addEventListener('closed', () => resolve(result));
    win.append(wizard);
    document.body.append(win);
  });
};

export { TfWizard, TfWizardStep };
