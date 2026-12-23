// ============ File: domain-process-records-renderer.js - The records of the addon's own process form inside its panel ============

import { RecordsScreen } from '/js/modules/process-records/index.js';
import { routeOverlayKey } from '../components/overlay-stack.js';
import { isolateComponentEvents, lookupComponentRenderer, registerComponentRenderer } from './component-renderer.js';
import { assertOnlyKnownFields, requirePath } from './data-chart-shared.js';

export const PROCESS_RECORDS_TAG = 0x070D;
const FIELDS = new Set([0, 1]);

function renderProcessRecords(component, ctx) {
  assertOnlyKnownFields(component.fields, FIELDS, 'ProcessRecords');
  const formId = ctx.readField(component.fields, 0);
  if (typeof formId !== 'string' || !formId) throw new Error('ProcessRecords.form_id: expected text');
  const open = ctx.readField(component.fields, 1);
  const openPath = open === undefined || open === null ? null : requirePath(open, 'ProcessRecords.open_path');
  const el = document.createElement('div');
  el.className = 'pr-host';
  // Its windows close on Escape although the panel keeps keyboard events to itself.
  el.addEventListener('keydown', routeOverlayKey);
  isolateComponentEvents(el);
  ctx.effect(() => {
    // The addon says which of its forms; whose records and what of them is seen is between the host and Core.
    const screen = new RecordsScreen(el, { addonId: ctx.store.addon_id, formId });
    const follow = () => { const id = ctx.store.read(openPath); if (typeof id === 'string' && id) screen.open(id); };
    const unsubscribe = openPath ? ctx.store.subscribe(openPath, follow) : null;
    if (openPath) follow();
    return () => { unsubscribe?.(); screen.destroy(); };
  });
  return el;
}

export function registerProcessRecordsRenderer() {
  if (!lookupComponentRenderer(PROCESS_RECORDS_TAG)) registerComponentRenderer(PROCESS_RECORDS_TAG, renderProcessRecords);
}
