// =============================================================================
// File: lib/external-image.js
// Purpose: The rule for images whose address points at another host: the
//          browser never requests them by itself (the foreign host would learn
//          who reads the document and when; the dashboard CSP `img-src 'self'
//          blob: data:` blocks such a request anyway). Renderers draw a
//          placeholder naming the host; only the note editor offers to load
//          the image through Core (`FetchImage`) into a `blob:` URL of this tab.
//          Displayable bytes are limited to raster types: an SVG in a `blob:`
//          URL of this origin would run its scripts when opened as a page.
// Example: const host = foreignImageHost(src);
//          if (host !== null) parent.append(placeholder(host));
// =============================================================================

/// Image types the editor turns into `blob:` URLs.
export const RASTER_IMAGE_TYPES = Object.freeze([
  'image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/avif', 'image/bmp',
]);

const RASTER = new Set(RASTER_IMAGE_TYPES);

/// Whether `mime` may become a displayable `blob:` URL.
export function isRasterImage(mime) {
  return RASTER.has(String(mime || '').split(';')[0].trim().toLowerCase());
}

/// The host of an `http(s)` image address outside this page's origin, or null
/// (own origin, another scheme, not an address).
export function foreignImageHost(src) {
  if (typeof src !== 'string' || !/^https?:/i.test(src.trim())) return null;
  let url;
  try { url = new URL(src.trim()); } catch { return null; }
  const own = typeof location !== 'undefined' ? location.origin : null;
  return url.origin === own ? null : url.host;
}
