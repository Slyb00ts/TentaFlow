// ===== File: modules/s3/routes.js - the address of "Magazyn danych": which instance, tab and thing the screen shows =====
//
// `#/s3?instance=…&tab=nodes`, `#/s3?instance=…&tab=search&find=…`,
// `#/s3?instance=…&tab=occupancy&of=…`,
// `#/s3?instance=…&tab=keys&access=…`, `#/s3?instance=…&make=units&units=…` and
// `#/s3?instance=…&bucket=…&section=…&prefix=…&key=…&version=…`.
// Written with the router's own `replaceParams`/`pushParams`, read back by
// `mount(params)`, so a reload or a pasted link opens the same view. A link
// of the data catalogue has `write` in place of `version`: it is the one name
// of a version that never passes to another content.

export const TABS = ['buckets', 'search', 'occupancy', 'keys', 'nodes'];
/** Tabs for an administrator of the store; others see one only while they are in it, by a link from their bucket. */
export const ADMIN_TABS = ['occupancy', 'nodes'];
export const SECTIONS = ['files', 'transfers', 'access', 'protection', 'settings'];

const text = (v) => (v == null || v === '' ? null : String(v));

export function parseRoute(params = {}) {
  const bucket = text(params.bucket);
  const instance = text(params.instance);
  if (bucket) {
    const section = SECTIONS.includes(params.section) ? params.section : SECTIONS[0];
    const files = section === 'files';
    const key = files ? text(params.key) : null;
    return {
      instance, tab: 'buckets', bucket, section, key, access: null, find: null, of: null,
      prefix: files && !key ? text(params.prefix) || '' : '',
      version: key ? text(params.version) : null,
      write: key ? text(params.write) : null,
    };
  }
  const access = text(params.access);
  const tab = access ? 'keys' : TABS.includes(params.tab) ? params.tab : TABS[0];
  // What is looked for, as `search-model.js` writes it: back from a file the same results are there.
  const find = tab === 'search' ? text(params.find) : null;
  // Whose room is shown, as `occupancy-model.js` writes it.
  const of = tab === 'occupancy' ? text(params.of) : null;
  // The buckets of units being made, as `units-model.js` writes them: work broken off goes on from there.
  const make = tab === 'buckets' && params.make === 'units' ? 'units' : null;
  return { instance, tab, bucket: null, section: null, prefix: '', key: null, version: null, write: null, access, find, of, make, units: make ? text(params.units) : null };
}

/** Router params of a view; defaults are left out so the address stays short. */
export function routeParams({ instance, tab, bucket, section, prefix, key, version, write, access, find, of, make, units }) {
  const out = {};
  if (instance) out.instance = instance;
  if (bucket) {
    out.bucket = bucket;
    if (section && section !== SECTIONS[0]) { out.section = section; return out; }
    if (key) {
      out.key = key;
      if (write) out.write = write;
      else if (version) out.version = version;
    } else if (prefix) out.prefix = prefix;
    return out;
  }
  if (access) { out.tab = 'keys'; out.access = access; return out; }
  if (tab && tab !== TABS[0]) out.tab = tab;
  if (tab === 'search' && find) out.find = find;
  if (tab === 'occupancy' && of) out.of = of;
  if (make) {
    out.make = make;
    if (units) out.units = units;
  }
  return out;
}

export const href = (view) => `#/s3?${new URLSearchParams(routeParams(view)).toString()}`;
