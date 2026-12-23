// =============================================================================
// File: modules/org-structure/user-id.js
// Description: The two forms of a user's id: the session hands it over as 16 raw
//   bytes, the structure names people by the canonical UUID text.
// =============================================================================

/** The id as 32 lower-case hex digits, from bytes or text. */
function userIdHex(userId) {
  if (!userId) return '';
  if (typeof userId === 'string') return userId.toLowerCase().replace(/-/g, '');
  return Array.from(userId, (b) => (b & 0xff).toString(16).padStart(2, '0')).join('');
}

/** The id as the dashed UUID text; an id that is not 32 hex digits comes back as it is. */
export function userIdText(userId) {
  const hex = userIdHex(userId);
  if (!/^[0-9a-f]{32}$/.test(hex)) return typeof userId === 'string' ? userId : '';
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}
