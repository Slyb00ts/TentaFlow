// Sonda K11: service worker z precache paczki edytora.
const CACHE = 'probe-v1';
let served = 0;
self.addEventListener('install', (e) => {
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(['./editor-vendor.js', './app.js', './index.html'])).then(() => self.skipWaiting()));
});
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));
self.addEventListener('fetch', (e) => {
  e.respondWith(caches.match(e.request).then((hit) => {
    if (hit) { if (e.request.url.endsWith('editor-vendor.js')) served++; return hit; }
    return fetch(e.request);
  }));
});
self.addEventListener('message', (e) => e.source.postMessage({ served }));
