// =============================================================================
// File: components/tf-modal.test.js
// Description: tf-modal open/close classes. The backdrop blur (a full-viewport
// backdrop-filter pass) joins two frames after the modal opens, so the frame
// answering the click is drawn without it; it stays through the fade-out and
// is dropped again on the next open. An attribute change on an open modal
// leaves the card's classes alone. Dialog semantics: labelled by its heading,
// focus in on open, Tab kept inside the topmost modal, focus back on close,
// Escape closing only the topmost one.
// =============================================================================

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.MutationObserver !== 'function') {
  globalThis.MutationObserver = window.MutationObserver;
}
await import('./tf-modal.js');

const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));

function mount(attrs = {}) {
  const modal = document.createElement('tf-modal');
  for (const [k, v] of Object.entries(attrs)) modal.setAttribute(k, v);
  document.body.appendChild(modal);
  return {
    modal,
    backdrop: modal.querySelector('.tf-modal-backdrop'),
    card: modal.querySelector('.tf-modal-card'),
  };
}

test('closing or removing the modal before the blur frame never adds it', async () => {
  const closed = mount();
  closed.modal.setAttribute('open', '');
  closed.modal.removeAttribute('open');
  const removed = mount();
  removed.modal.setAttribute('open', '');
  removed.modal.remove();
  await frame();
  await frame();
  await frame();
  assert.equal(closed.backdrop.classList.contains('tf-modal-backdrop--blur'), false);
  assert.equal(removed.backdrop.classList.contains('tf-modal-backdrop--blur'), false);
  closed.modal.remove();
});

// The browser restyles the card for every class that leaves and comes back,
// so no intermediate value of its class attribute may lack a kept class.
test('an attribute change on an open modal never takes a kept class off the card', () => {
  const { modal, card } = mount({ variant: 'modal', size: 'md' });
  modal.setAttribute('open', '');
  const kept = ['tf-modal-card--modal', 'tf-modal--size-md', 'tf-modal-card--open'];
  const before = card.className;
  const observer = new MutationObserver(() => {});
  observer.observe(card, { attributes: true, attributeFilter: ['class'], attributeOldValue: true });
  modal.setAttribute('title', 'Renamed');
  const states = [...observer.takeRecords().map((r) => r.oldValue), card.className];
  observer.disconnect();
  for (const value of states) {
    const classes = value.split(/\s+/);
    for (const c of kept) assert.ok(classes.includes(c), `"${value}" lacks ${c}`);
  }
  assert.equal(card.className, before);
  assert.equal(modal.querySelector('.tf-modal-title').textContent, 'Renamed');
  modal.remove();
});

// ----- dialog semantics -----

function tab(shift = false) {
  const e = new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey: shift, bubbles: true, cancelable: true });
  (document.activeElement ?? document.body).dispatchEvent(e);
  return e;
}

function withBody(html) {
  const modal = document.createElement('tf-modal');
  modal.setAttribute('title', 'Usuń notatkę');
  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.innerHTML = html;
  modal.appendChild(body);
  document.body.appendChild(modal);
  return modal;
}

test('a closed dialog keeps no live control (round 19 #3)', async () => {
  const modal = withBody('<input id="inert-a">');
  const field = document.getElementById('inert-a');
  assert.ok(field.closest('[inert]'), 'never opened');
  modal.setAttribute('open', '');
  assert.equal(field.closest('[inert]'), null, 'open');
  modal.removeAttribute('open');
  assert.ok(field.closest('[inert]'), 'closed, still fading out');
  modal.remove();
  await Promise.resolve();
});

test('the replacing dialog keeps the opener when the closed one loses its focused field after the opening (round 16 #4)', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const a = withBody('<input id="sa-b">');
  a.setAttribute('open', '');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('sa-b'));
  const b = withBody('<input id="sb-b">');
  // One task: A closes, B opens while A's field still holds focus, then the field goes.
  a.removeAttribute('open');
  b.setAttribute('open', '');
  document.getElementById('sa-b').remove();
  await Promise.resolve();
  b.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener, 'back to where the user was, not the body');
  document.body.innerHTML = '';
});

test('a chain survives a field removed and a dialog opened over nothing, also replaced (round 19 #5, round 22 #2)', async () => {
  for (const reopen of [true, false]) {
    const opener = document.createElement('button');
    document.body.appendChild(opener);
    opener.focus();
    const a = withBody('<input id="sa-e">');
    a.setAttribute('open', '');
    await Promise.resolve();
    const b = withBody('<input id="sb-e">');
    b.setAttribute('open', '');
    await Promise.resolve();
    const c = withBody('<input id="sc-e">');
    // One task: A closes and its field goes, then B and its field.
    a.removeAttribute('open');
    document.getElementById('sa-e').remove();
    b.removeAttribute('open');
    document.getElementById('sb-e').remove();
    if (reopen) {
      c.setAttribute('open', '');
      await Promise.resolve();
      c.removeAttribute('open');
    }
    await Promise.resolve();
    assert.ok(document.activeElement === opener, reopen ? 'after C, back to the opener' : 'back to the opener');
    document.body.innerHTML = '';
  }
  // A's focused field goes, B opens over nothing, both close in one task.
  for (const replaced of [false, true]) {
    const opener = document.createElement('button');
    document.body.appendChild(opener);
    opener.focus();
    const a = withBody('<input id="sa-f">');
    a.setAttribute('open', '');
    await Promise.resolve();
    document.getElementById('sa-f').remove();
    const b = withBody('<input id="sb-f">');
    b.setAttribute('open', '');
    await Promise.resolve();
    const d = withBody('<input id="sd-f">');
    a.removeAttribute('open');
    b.removeAttribute('open');
    document.getElementById('sb-f').remove();
    if (replaced) {
      d.setAttribute('open', '');
      await Promise.resolve();
      d.removeAttribute('open');
    }
    await Promise.resolve();
    assert.ok(document.activeElement === opener, replaced ? 'after a replacement, back to the opener' : 'back to the opener');
    document.body.innerHTML = '';
  }
});

test('dialogs replaced again and again keep their return lists short (round 22 #7)', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  // Two dialogs replaced by two others, each taking both lists: without the
  // dedup the list doubles every round.
  let pair = [withBody('<input>'), withBody('<input>')];
  for (const m of pair) m.setAttribute('open', '');
  await Promise.resolve();
  for (let i = 0; i < 8; i += 1) {
    const next = [withBody('<input>'), withBody('<input>')];
    for (const m of pair) m.remove();
    for (const m of next) m.setAttribute('open', '');
    await Promise.resolve();
    pair = next;
  }
  assert.ok(pair.every((m) => m._returnList.length === 1));
  for (const m of pair) m.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener);
  document.body.innerHTML = '';
});

test('a dialog inside a closed dialog is not shown (round 22 #6)', async () => {
  const { topBlocker } = await import('./overlay-stack.js');
  const blocked = () => topBlocker() !== null;
  const outer = withBody('<tf-modal id="inner"><div slot="body"><input></div></tf-modal>');
  const inner = document.getElementById('inner');
  inner.setAttribute('open', '');
  outer.setAttribute('open', '');
  assert.equal(blocked(), true);
  outer.removeAttribute('open');
  assert.equal(blocked(), false, 'the closed outer dialog is inert, and so is the one inside it');
  document.body.innerHTML = '';
  await Promise.resolve();
});

test('a dialog moved in one task keeps its place in the open order (round 21 #2)', async () => {
  const a = withBody('<input id="sa-i">');
  a.setAttribute('open', '');
  await Promise.resolve();
  const b = withBody('<input id="sb-i">');
  b.setAttribute('open', '');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('sb-i'));
  a.remove();
  document.body.appendChild(a);
  await Promise.resolve();
  // Round 22 #5: the one on top by the open order also paints on top.
  const layer = (m) => Number(m.querySelector('.tf-modal-backdrop').style.zIndex);
  assert.ok(layer(b) > layer(a), 'B paints above A, now later in the page');
  document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  assert.equal(b.hasAttribute('open'), false, 'Escape closes B, the one opened last');
  assert.equal(a.hasAttribute('open'), true);
  document.body.innerHTML = '';
});

test('a removed dialog losing its fields later keeps the chain (round 21 #3)', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const a = withBody('<input id="sa-j">');
  a.setAttribute('open', '');
  await Promise.resolve();
  const b = withBody('<input id="sb-j">');
  b.setAttribute('open', '');
  await Promise.resolve();
  // One task: A goes, then its field goes from the detached A, then B closes.
  a.remove();
  a.querySelector('#sa-j').remove();
  b.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener);
  document.body.innerHTML = '';
});

test('a dialog replacing two that left returns to the same place whatever order they left in (round 21 #4)', async () => {
  for (const order of ['ab', 'ba']) {
    const first = document.createElement('button');
    const second = document.createElement('button');
    document.body.append(first, second);
    first.focus();
    const a = withBody('<input id="sa-k">');
    a.setAttribute('open', '');
    await Promise.resolve();
    // B opens from a control outside A (A does not trap a programmatic focus).
    second.focus();
    const b = withBody('<input id="sb-k">');
    b.setAttribute('open', '');
    await Promise.resolve();
    const c = withBody('<input id="sc-k">');
    for (const m of order === 'ab' ? [a, b] : [b, a]) m.remove();
    c.setAttribute('open', '');
    await Promise.resolve();
    c.removeAttribute('open');
    await Promise.resolve();
    assert.ok(document.activeElement === second, `${order}: back to where the last opened one came from`);
    document.body.innerHTML = '';
  }
});

test('a dialog connected again after its removal settled opens afresh (round 21 #5)', async () => {
  const { topBlocker } = await import('./overlay-stack.js');
  const blocked = () => topBlocker() !== null;
  const a = withBody('<input id="sa-l">');
  a.setAttribute('open', '');
  await Promise.resolve();
  a.remove();
  await Promise.resolve();
  assert.equal(blocked(), false);
  // An attribute changed while it is out of the page does not count as open.
  a.setAttribute('title', 'Changed');
  await Promise.resolve();
  assert.equal(blocked(), false);
  document.body.appendChild(a);
  await Promise.resolve();
  assert.equal(blocked(), true);
  assert.ok(document.activeElement === document.getElementById('sa-l'), 'focus moves in');
  document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  assert.equal(a.hasAttribute('open'), false, 'and it takes Escape');
  document.body.innerHTML = '';
});

test('a dialog closed and opened again in one task still returns focus to its opener, also with its focused control replaced (round 13 #5, round 14 #4)', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const modal = withBody('<input id="r-a">');
  modal.setAttribute('open', '');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('r-a'));
  modal.removeAttribute('open');
  modal.setAttribute('open', '');
  await Promise.resolve();
  modal.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener, 'back to the opener, not the body');

  // The focused field is replaced while the dialog is closed and opened
  // again: focus falls to the body, the opener still stays.
  opener.focus();
  modal.setAttribute('open', '');
  await Promise.resolve();
  const field = document.getElementById('r-a');
  assert.ok(document.activeElement === field);
  modal.removeAttribute('open');
  const fresh = document.createElement('input');
  field.replaceWith(fresh);
  modal.setAttribute('open', '');
  await Promise.resolve();
  modal.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener, 'a removed control does not lose the opener');

  // Focus moved elsewhere on purpose while it was closed: that is the opener now.
  const other = document.createElement('button');
  document.body.appendChild(other);
  opener.focus();
  modal.setAttribute('open', '');
  await Promise.resolve();
  modal.removeAttribute('open');
  other.focus();
  modal.setAttribute('open', '');
  await Promise.resolve();
  modal.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === other, 'a deliberate move is respected');
  document.body.innerHTML = '';
});

test('focus moves in, Tab stays inside, focus returns to the opener on close', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const modal = withBody('<input id="m-a"><button id="m-b">OK</button>');
  modal.setAttribute('open', '');
  await Promise.resolve();
  const a = document.getElementById('m-a');
  const b = document.getElementById('m-b');
  const close = modal.querySelector('.tf-modal-close');
  assert.ok(document.activeElement === a, 'the first control of the body, not the close button');
  b.focus();
  assert.equal(tab().defaultPrevented, true);
  assert.ok(document.activeElement === close, 'wraps to the first control of the card');
  assert.equal(tab(true).defaultPrevented, true);
  assert.ok(document.activeElement === b, 'Shift+Tab wraps to the last');
  // Focus that escaped (a click outside) is brought back.
  opener.focus();
  tab();
  assert.ok(document.activeElement === close);
  modal.removeAttribute('open');
  // Returns are settled once the task that closed or removed dialogs ends.
  await Promise.resolve();
  assert.ok(document.activeElement === opener);
  // Focus moved elsewhere on purpose while the dialog closed stays there.
  const elsewhere = document.createElement('button');
  document.body.appendChild(elsewhere);
  modal.setAttribute('open', '');
  await Promise.resolve();
  modal.removeAttribute('open');
  elsewhere.focus();
  await Promise.resolve();
  assert.ok(document.activeElement === elsewhere);
  document.body.innerHTML = '';
});

test('a card without controls takes focus itself; Escape closes only the topmost modal', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const lower = withBody('<button id="lower-ok">OK</button>');
  lower.setAttribute('open', '');
  await Promise.resolve();
  const upper = withBody('<p>Tekst</p>');
  upper.setAttribute('no-close', '');
  upper.setAttribute('open', '');
  await Promise.resolve();
  const upperCard = upper.querySelector('.tf-modal-card');
  assert.ok(document.activeElement === upperCard);
  assert.equal(tab().defaultPrevented, true);
  assert.ok(document.activeElement === upperCard);
  const esc = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  document.body.dispatchEvent(esc);
  assert.equal(esc.defaultPrevented, true);
  assert.equal(upper.hasAttribute('open'), false);
  assert.equal(lower.hasAttribute('open'), true, 'the lower modal stays');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('lower-ok'), 'focus back where the upper one found it');
  // An Escape an inner control already handled closes nothing.
  const handled = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  handled.preventDefault();
  document.body.dispatchEvent(handled);
  assert.equal(lower.hasAttribute('open'), true);
  document.body.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  assert.equal(lower.hasAttribute('open'), false);
  await Promise.resolve();
  assert.ok(document.activeElement === opener);
  document.body.innerHTML = '';
});

test('dialogs removed together keep the return chain: closing the one left returns to the first opener', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const open = async (id) => {
    const modal = withBody(`<button id="${id}">OK</button>`);
    modal.setAttribute('open', '');
    await Promise.resolve();
    return modal;
  };
  // A, then B over A, then C over B: each returns to a control of the one below.
  const a = await open('in-a');
  const b = await open('in-b');
  const c = await open('in-c');
  // A and B leave in one task: the hand-off of A must reach C through B,
  // whose own return is still pending.
  a.remove();
  b.remove();
  await Promise.resolve();
  await Promise.resolve();
  document.getElementById('in-c').focus();
  c.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener, 'focus goes back where A would have sent it');
  document.body.innerHTML = '';
});

// Round 11 B8: removing A and C (C over B over A) in one task left focus on
// the page opener or inside B depending on which was removed first.
test('dialogs removed together settle focus once, whatever the order, inside the topmost dialog left open', async () => {
  const stack = async () => {
    const opener = document.createElement('button');
    document.body.appendChild(opener);
    opener.focus();
    const open = async (html) => {
      const modal = withBody(html);
      modal.setAttribute('open', '');
      await Promise.resolve();
      return modal;
    };
    const a = await open('<button id="in-a">OK</button>');
    const b = await open('<button id="b1">One</button><button id="b2">Two</button>');
    document.getElementById('b2').focus();
    const c = await open('<button id="in-c">OK</button>');
    return { opener, a, b, c };
  };
  const settle = async () => {
    await Promise.resolve();
    await Promise.resolve();
  };
  for (const order of [['a', 'c'], ['c', 'a']]) {
    const dialogs = await stack();
    for (const id of order) dialogs[id].remove();
    await settle();
    assert.ok(document.activeElement === document.getElementById('b2'), `removed ${order.join(', ')}: back where C was opened from`);
    dialogs.b.removeAttribute('open');
    await settle();
    assert.ok(document.activeElement === dialogs.opener, `removed ${order.join(', ')}: B then returns where A would have`);
    document.body.innerHTML = '';
  }
  // C goes with the control it was opened from: focus stays in B.
  let dialogs = await stack();
  document.getElementById('b2').remove();
  dialogs.c.remove();
  await settle();
  assert.ok(document.activeElement === document.getElementById('b1'), 'nothing to return to: into the dialog left open');
  document.body.innerHTML = '';
  // A control of A focused under B, and A removed: its return lies under B.
  dialogs = await stack();
  dialogs.c.remove();
  await settle();
  document.getElementById('in-a').focus();
  dialogs.a.remove();
  await settle();
  assert.ok(dialogs.b.contains(document.activeElement), 'never behind the dialog still open');
  document.body.innerHTML = '';
});

// Round 12 B5: a dialog closed by its attribute restored focus at once while
// one removed in the same task waited, so the result depended on the order;
// and a return to the page ignored a dialog still open over it.
test('dialogs closed and removed in one task settle together, never behind a dialog still open', async () => {
  const settle = async () => {
    await Promise.resolve();
    await Promise.resolve();
  };
  const open = async (html) => {
    const modal = withBody(html);
    modal.setAttribute('open', '');
    await Promise.resolve();
    return modal;
  };
  for (const closeFirst of [false, true]) {
    const opener = document.createElement('button');
    document.body.appendChild(opener);
    opener.focus();
    const a = await open('<button id="in-a">OK</button>');
    const b = await open('<button id="b1">One</button><button id="b2">Two</button>');
    document.getElementById('b2').focus();
    const c = await open('<button id="in-c">OK</button>');
    if (closeFirst) a.removeAttribute('open');
    c.remove();
    if (!closeFirst) a.removeAttribute('open');
    await settle();
    assert.ok(document.activeElement === document.getElementById('b2'), `A closed ${closeFirst ? 'before' : 'after'} C left: back in B`);
    document.body.innerHTML = '';
    await settle();
  }
  // Two dialogs opened in one task both found the page focused: closing the
  // upper one goes into the lower one, not to the page behind it.
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const lower = withBody('<button id="low">OK</button>');
  const upper = withBody('<button id="up">OK</button>');
  lower.setAttribute('open', '');
  upper.setAttribute('open', '');
  await settle();
  upper.removeAttribute('open');
  await settle();
  assert.ok(document.activeElement === document.getElementById('low'));
  document.body.innerHTML = '';
});

test('dialog layers follow the stack, never a counter, and stay under the toasts (round 23 #4)', async () => {
  const layer = (m) => Number(m.querySelector('.tf-modal-backdrop').style.zIndex);
  const one = withBody('<input>');
  for (let i = 0; i < 12; i += 1) {
    one.setAttribute('open', '');
    one.removeAttribute('open');
  }
  one.setAttribute('open', '');
  assert.equal(layer(one), 9990, 'reopening does not climb');
  const two = withBody('<input>');
  one.removeAttribute('open');
  two.setAttribute('open', '');
  assert.equal(layer(two), 9990, 'a closed dialog gives its layer up at once');
  two.removeAttribute('open');
  one.setAttribute('open', '');
  await Promise.resolve();
  const pile = Array.from({ length: 11 }, () => withBody('<input>'));
  for (const m of pile) m.setAttribute('open', '');
  const layers = [one, ...pile].map(layer);
  assert.ok(layers.every((z) => z < 9998), 'below the update overlay, toasts and connection overlay');
  assert.ok(layers[1] > layers[0], 'the later one paints above');
  document.body.innerHTML = '';
  await Promise.resolve();
});

test('with focus in a dialog nested in one opened later, Escape closes the inner one (round 23 #5)', async () => {
  const outer = withBody('<tf-modal id="nested-in"><div slot="body"><input id="nested-field"></div></tf-modal>');
  const inner = document.getElementById('nested-in');
  inner.setAttribute('open', '');
  outer.setAttribute('open', '');
  await Promise.resolve();
  document.getElementById('nested-field').focus();
  document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  assert.equal(inner.hasAttribute('open'), false, 'the inner dialog paints on top');
  assert.equal(outer.hasAttribute('open'), true);
  document.body.innerHTML = '';
  await Promise.resolve();
});

test('a dialog opened over nothing keeps the chain of the one under it across tasks (round 23 #6)', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const a = withBody('<input id="sa-23">');
  a.setAttribute('open', '');
  await Promise.resolve();
  document.getElementById('sa-23').remove();
  const b = withBody('<input id="sb-23">');
  b.setAttribute('open', '');
  await Promise.resolve();
  a.removeAttribute('open');
  await Promise.resolve();
  b.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === opener);
  document.body.innerHTML = '';
});
