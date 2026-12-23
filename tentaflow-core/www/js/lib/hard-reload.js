// ============ File: lib/hard-reload.js - Loads the app from the node, not from the copy this browser keeps ============

/**
 * Removes our service worker and what it cached, then reloads. Only ours: other
 * applications may live on the same origin. The worker comes back with the next
 * page that is signed in.
 *
 * Nothing less will do for a node whose certificate ran out or was replaced. To a
 * page from the cache such a node looks like one that is down; only a page asked
 * from the network makes the browser say what is wrong and offer the way in. And
 * a file from the cache, which came with the old, good certificate, makes Chrome
 * forget at once that the user chose to enter.
 */
export async function hardReload({ reload = () => window.location.reload() } = {}) {
  try {
    if ('serviceWorker' in navigator) {
      const registrations = await navigator.serviceWorker.getRegistrations();
      await Promise.all(registrations
        .filter((one) => ((one.active ?? one.installing ?? one.waiting)?.scriptURL ?? '').endsWith('/sw.js'))
        .map((one) => one.unregister()));
    }
    if (globalThis.caches) {
      const names = await caches.keys();
      await Promise.all(names.filter((name) => name.startsWith('tentaflow-')).map((name) => caches.delete(name)));
    }
  } catch { /* the reload still gets what the network has */ }
  reload();
}
