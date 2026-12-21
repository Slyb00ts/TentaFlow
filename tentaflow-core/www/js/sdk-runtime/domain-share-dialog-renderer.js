// ============ File: domain-share-dialog-renderer.js - Bind the dashboard share dialog to a single SDK panel ============

import '../components/tf-share-dialog.js';
import { routeOverlayKey } from '../components/overlay-stack.js';
import { addonItemLink } from '../lib/addon-navigation.js';
import { isolateComponentEvents, lookupComponentRenderer, registerComponentRenderer } from './component-renderer.js';
import { assertOnlyKnownFields, requirePath } from './data-chart-shared.js';

export const SHARE_DIALOG_TAG = 0x070C;
const FIELDS = new Set([0, 1, 2]);

function renderShareDialog(component, ctx) {
  assertOnlyKnownFields(component.fields, FIELDS, 'ShareDialog');
  const field = (index, name) => requirePath(ctx.readField(component.fields, index), 'ShareDialog.' + name);
  const dialog = field(0, 'dialog_path');
  const suggestions = field(1, 'suggestions_path');
  const progress = field(2, 'progress_path');
  const el = document.createElement('tf-share-dialog');
  // The dialog owns focus but the SDK boundary stops keyboard events
  // before the document listener can close it or wrap the tab order.
  el.content.addEventListener('keydown', routeOverlayKey);
  ctx.registerCleanup(() => el.content.removeEventListener('keydown', routeOverlayKey));
  isolateComponentEvents(el.content);
  ctx.effect(() => {
    const sync = () => {
      const value = ctx.store.read(dialog);
      // The addon supplies an item identifier only. It cannot provide a URL,
      // a replacement dashboard origin or the identity of another panel.
      el.itemLink = addonItemLink(ctx.store.addon_id, ctx.store.panel_id, value?.itemId);
      el.model = value;
    };
    const choices = () => { el.suggestions = ctx.store.read(suggestions); };
    const report = () => { el.progress = ctx.store.read(progress); };
    sync();
    choices();
    report();
    const subscriptions = [
      ctx.store.subscribe(dialog, sync),
      ctx.store.subscribe(suggestions, choices),
      ctx.store.subscribe(progress, report),
    ];
    return () => {
      for (const unsubscribe of subscriptions) unsubscribe();
      el.model = null;
    };
  });
  return el;
}

export function registerShareDialogRenderer() {
  if (!lookupComponentRenderer(SHARE_DIALOG_TAG)) registerComponentRenderer(SHARE_DIALOG_TAG, renderShareDialog);
}
