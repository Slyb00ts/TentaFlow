// =============================================================================
// File: components/icon-name.js - an icon name as a page sprite id
// Purpose: one rule for every control that draws `#i-<name>`: SDK wire names
// (`arrow_left`) use underscores, sprite ids are kebab-case (`i-arrow-left`),
// and anything else is no icon rather than markup.
// Example: `<use href="#i-${safeIconName(name)}">`
// =============================================================================

export function safeIconName(value) {
  const text = String(value || '').trim();
  return /^[a-z0-9_-]{1,64}$/i.test(text) ? text.replace(/_/g, '-') : '';
}
