// ============ File: sdk-runtime/row-drag.js - Move collection rows between controls of one panel. ============

// Each panel lifetime owns a renderer, including all its template scopes.
// Matching addon and panel names in another tab or mount confer no access.
const active = new WeakMap();
const MIME = 'application/x-tf-sdk-row';

function clearTarget(drag) {
  const hit = drag.target;
  if (!hit) return;
  hit.row.classList.remove(hit.mark);
  drag.target = null;
}

function enabled(host, row) {
  return row?.isConnected && host.contains(row) && !row.closest('[hidden], [inert], [aria-disabled="true"]');
}

// The component's normal SDK handlers listen on the wrapper, using the same
// DOM event names as native drags. Only the events emitted here carry a row
// identity. Neither a native file drop nor a descendant's event is a command.
export function bindRowDrag(component, ctx, host, { rowAt, mark, list, collectionId }) {
  const handles = kind => component.handlers?.some(entry => entry[0] === kind);
  const source = list && handles('drag_start');
  const destination = handles('drop');
  const end = handles('drag_end');
  if (!source && !destination && !end) return null;

  const panel = ctx.engine;
  let emitted = null;
  let pressed;
  function emit(type, detail) {
    const previous = emitted;
    emitted = new CustomEvent(type, { detail, bubbles: false });
    try { host.dispatchEvent(emitted); }
    finally { emitted = previous; }
  }

  function start(event) {
    if (!source || !collectionId()) return;
    const hit = rowAt(event.target);
    const allowed = pressed === undefined || pressed === hit?.id;
    pressed = undefined;
    const transfer = event.dataTransfer;
    if (!hit || !allowed || !enabled(host, hit.row) || !transfer || event.defaultPrevented) {
      event.preventDefault();
      return;
    }

    active.get(panel)?.release();
    const token = crypto.getRandomValues(new Uint32Array(4)).join('-');
    // The browser may have populated the store with selected text or an
    // image URL. The only transferable value is a single-use random token.
    transfer.clearData();
    transfer.setData(MIME, token);
    transfer.effectAllowed = 'move';
    const epoch = panel.store.panel_epoch;
    const collection = collectionId();
    const drag = {
      host, collection, id: hit.id, token, target: null,
      valid() {
        return panel.store.panel_epoch === epoch && collectionId() === collection
          && enabled(host, hit.row) && rowAt(hit.row)?.id === hit.id;
      },
      finish(destination = null) {
        if (end && host.isConnected && panel.store.panel_epoch === epoch) {
          emit('dragend', { source_id: hit.id, destination_id: destination });
        }
      },
      release(notify = true) {
        if (active.get(panel) !== drag) return;
        active.delete(panel);
        clearTarget(drag);
        list.draggedKey = null;
        if (notify) drag.finish();
      },
    };
    active.set(panel, drag);
    list.draggedKey = hit.id;
    emit('dragstart', { source_id: hit.id, data: null });
  }

  function receive(event, drop) {
    const drag = active.get(panel);
    const transfer = event.dataTransfer;
    if (!destination || !drag || !transfer?.types || !Array.from(transfer.types).includes(MIME)) return;
    // The data store is protected during dragover. Verify the token at
    // drop, when the browser actually lets the receiving control read it.
    if (drop && transfer.getData(MIME) !== drag.token) return;
    if (!drag.valid()) {
      drag.release();
      return;
    }
    const hit = rowAt(event.target);
    const prior = drag.target;
    if (!hit || !enabled(host, hit.row) || (collectionId?.() === drag.collection && drag.id === hit.id)) {
      clearTarget(drag);
      if (drop) drag.release();
      return;
    }
    const retained = prior?.row === hit.row && prior.id === hit.id && prior.host === host;
    if (drop) {
      // Scrolling can replace the hovered virtual row before the final
      // event. Never silently route that drop to its replacement.
      if (!retained) {
        drag.release();
        return;
      }
      event.preventDefault();
      drag.release(false);
      try { emit('drop', { source_id: drag.id, target_id: hit.id, position: 'inside' }); }
      finally { drag.finish(hit.id); }
    } else {
      event.preventDefault();
      event.stopPropagation();
      transfer.dropEffect = 'move';
      if (!retained) {
        clearTarget(drag);
        hit.row.classList.add(mark);
        drag.target = { host, row: hit.row, id: hit.id, mark };
      }
    }
  }

  function handle(event) {
    if (event === emitted) return;
    event.stopImmediatePropagation();
    if (event.type === 'dragstart') start(event);
    else if (event.type === 'drop') receive(event, true);
    else {
      const drag = active.get(panel);
      if (drag?.host === host) drag.release();
    }
  }
  const over = event => receive(event, false);
  const leave = event => {
    const drag = active.get(panel);
    const hit = drag?.target;
    if (hit?.host === host && hit.row.contains(event.target) && !hit.row.contains(event.relatedTarget)) {
      clearTarget(drag);
    }
  };
  // dragstart targets the draggable ancestor even for a press on a nested
  // button. Record the original hit so controls can keep their own gesture.
  const down = event => { pressed = rowAt(event.target)?.id ?? null; };
  if (source) host.addEventListener('pointerdown', down, true);
  host.addEventListener('dragstart', handle);
  host.addEventListener('dragend', handle);
  host.addEventListener('drop', handle);
  if (destination) {
    host.addEventListener('dragover', over);
    host.addEventListener('dragleave', leave);
  }
  function invalidate(key) {
    const drag = active.get(panel);
    if (!drag) return;
    if (drag.host === host && (key == null || key === drag.id)) drag.release(false);
    else if (drag.target?.host === host && (key == null || key === drag.target.id)) clearTarget(drag);
  }
  ctx.registerCleanup(() => {
    invalidate();
    host.removeEventListener('pointerdown', down, true);
    host.removeEventListener('dragstart', handle);
    host.removeEventListener('dragend', handle);
    host.removeEventListener('drop', handle);
    host.removeEventListener('dragover', over);
    host.removeEventListener('dragleave', leave);
  });
  function verify() {
    const drag = active.get(panel);
    if (!drag) return;
    if (drag.host === host && !drag.valid()) drag.release(false);
    const target = drag.target;
    if (target?.host === host && (!enabled(host, target.row) || rowAt(target.row)?.id !== target.id)) {
      clearTarget(drag);
    }
  }
  return { source, destination, invalidate, verify };
}
