// ===== File: lib/intl-cache.js - one Intl.DateTimeFormat per locale and options =====
//
// Building a DateTimeFormat costs far more than formatting with one (locale
// data is resolved each time); a list of dates re-rendered on every panel
// update spent milliseconds there. Formatters are immutable, so one per
// (locale, options) serves every caller.

const formatters = new Map();

/** The shared `Intl.DateTimeFormat` for `locale` and `options`. */
export function dateTimeFormat(locale, options) {
  const key = `${locale ?? ''}|${JSON.stringify(options)}`;
  let f = formatters.get(key);
  if (!f) {
    f = new Intl.DateTimeFormat(locale, options);
    formatters.set(key, f);
  }
  return f;
}
