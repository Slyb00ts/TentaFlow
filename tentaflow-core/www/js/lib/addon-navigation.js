// ============ File: addon-navigation.js - Scoped links into the current dashboard's addon panels ============

const validKey = (value) => typeof value === 'string' && /^[a-zA-Z0-9._-]{1,256}$/.test(value);

export function addonItemLink(addonId, panelId, itemId) {
  if (![addonId, panelId, itemId].every(validKey)) return null;
  const url = new URL(window.location.href);
  if (!['https:', 'http:'].includes(url.protocol)) return null;
  // A share link carries only public identifiers. Never copy a token, a
  // search query, or the route of the view that opened the panel.
  url.username = '';
  url.password = '';
  url.search = '';
  url.hash = `/addon-app?${new URLSearchParams({ addonId, panelId, itemId })}`;
  return url.href;
}

export function setPanelItem(ui, itemId) {
  if (!validKey(itemId)) return;
  // A navigation intent lives for this session only. It is consumed by the
  // addon's client module before it asks its server to authorize the item.
  ui.write([{ kind: 'key', value: '__ui' }, { kind: 'key', value: '__panel_item' }], itemId);
}
