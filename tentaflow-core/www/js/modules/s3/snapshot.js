// ===== File: modules/s3/snapshot.js - what a window works on, and which answer still counts =====
//
// Two people use one bucket at once, and the page under an open window reads
// it again every few seconds. A window therefore keeps a copy of what it
// showed, with the mark of that state (`versionId`, `etag`, `revision`), and
// builds its save from the copy. A page takes an answer only while it is the
// newest one it asked for and the page is still the open one.

function freeze(value) {
  if (value && typeof value === 'object' && !ArrayBuffer.isView(value)) {
    for (const v of Object.values(value)) freeze(v);
    Object.freeze(value);
  }
  return value;
}

/** A copy of server data that nothing changes any more. */
export const snapshot = (value) => freeze(structuredClone(value));

/** The readings of one page or window. */
export function createReadings() {
  let newest = 0;
  let open = true;
  return {
    get open() { return open; },
    /**
     * Asks, and gives the answer to `use` only when no newer reading began and
     * the page was not left; a refusal of such a reading is dropped the same
     * way. Answers whether the answer was used.
     */
    async read(ask, use) {
      newest += 1;
      const mine = newest;
      const wanted = () => open && mine === newest;
      let answer;
      try {
        answer = await ask();
      } catch (err) {
        if (wanted()) throw err;
        return false;
      }
      if (!wanted()) return false;
      use(answer);
      return true;
    },
    stop() { open = false; },
  };
}
