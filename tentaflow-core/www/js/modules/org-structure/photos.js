// =============================================================================
// File: modules/org-structure/photos.js
// Description: Photos of people for the structure screen: read in batches the
//   first time a card asks, kept for the page's lifetime under the photo's
//   revision, and a chosen picture turned into the small square the server keeps.
// =============================================================================

const BATCH = 100;
const SIDE = 192;
// What the server keeps for one photo.
const MAX_BYTES = 32 * 1024;
const cache = new Map();

const urlOf = (bytes) => URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));

/** `send` is the transport; `loaded` is called when photos somebody asked for have arrived. */
export function createPhotos({ send, loaded }) {
  let revs = new Map();
  let wanted = new Map();
  let timer = 0;

  async function read() {
    timer = 0;
    const list = [...wanted.values()];
    wanted = new Map();
    for (let i = 0; i < list.length; i += BATCH) {
      const body = await send('orgPhotoListRequest', { subjects: list.slice(i, i + BATCH) });
      for (const photo of body.photos ?? []) cache.set(`${photo.subject.kind}:${photo.subject.id}@${photo.rev}`, urlOf(photo.image));
    }
    loaded();
  }

  return {
    /** The photos the structure answer names: `[{ subject, rev }]`. */
    know(list) { revs = new Map((list ?? []).map((x) => [`${x.subject.kind}:${x.subject.id}`, x])); },

    has(key) { return revs.has(key); },

    url(key) {
      const known = revs.get(key);
      if (!known) return null;
      const at = `${key}@${known.rev}`;
      if (cache.has(at)) return cache.get(at);
      // Asked once; a photo that cannot be read leaves the initials on the card.
      cache.set(at, null);
      wanted.set(key, known.subject);
      if (!timer) timer = setTimeout(() => read().catch(() => {}), 30);
      return null;
    },
  };
}

/** The middle of a picture file as a small square JPEG. Throws when the file is not a picture. */
export async function squareJpeg(file) {
  const picture = await createImageBitmap(file);
  const side = Math.min(picture.width, picture.height);
  const canvas = document.createElement('canvas');
  canvas.width = SIDE;
  canvas.height = SIDE;
  canvas.getContext('2d').drawImage(picture, (picture.width - side) / 2, (picture.height - side) / 2, side, side, 0, 0, SIDE, SIDE);
  picture.close();
  for (let quality = 0.86; ; quality -= 0.12) {
    const blob = await new Promise((resolve) => { canvas.toBlob(resolve, 'image/jpeg', quality); });
    if (blob.size <= MAX_BYTES || quality < 0.3) return new Uint8Array(await blob.arrayBuffer());
  }
}
