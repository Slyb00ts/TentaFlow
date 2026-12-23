// ===== File: lib/prompt-fields.js - the `{name}` places of a prompt =====
//
// A field is `{name}`, where the name starts with a letter or `_` and holds only
// letters, digits and `_`. Anything else in braces (JSON, an empty pair) is plain
// text, and `{{name}}` writes `{name}` itself. The server fills a prompt in by the
// same rules (`src/prompts/fields.rs`); both sides are held to
// `__fixtures__/prompt-fields.json`.

const NAME = String.raw`[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*`;
const PLACES = new RegExp(String.raw`\{\{(${NAME})\}\}|\{(${NAME})\}`, 'gu');

/** Names of the fields of `content`, each once, in the order they appear. */
export function fieldNames(content) {
  return [...new Set([...content.matchAll(PLACES)].map(([, , name]) => name).filter(Boolean))];
}

/** `content` with every field replaced by its value; a field without one stays as it is written. */
export function fillFields(content, values) {
  return content.replace(PLACES, (whole, literal, name) => (literal ? `{${literal}}` : values[name] ?? whole));
}
