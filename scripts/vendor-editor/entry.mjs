// =============================================================================
// File: scripts/vendor-editor/entry.mjs
// Purpose: Entry of the editor vendor bundle. One ESM module exposes every
//          library the rich editor and the collab client use, so the browser
//          loads one file with one copy of yjs (y-prosemirror and y-protocols
//          must share the yjs instance of the document, or `instanceof` checks
//          inside them fail).
// =============================================================================
export * as model from 'prosemirror-model';
export * as state from 'prosemirror-state';
export * as view from 'prosemirror-view';
export * as transform from 'prosemirror-transform';
export * as commands from 'prosemirror-commands';
export * as keymap from 'prosemirror-keymap';
export * as inputrules from './inputrules.mjs';
export * as schemaList from 'prosemirror-schema-list';
export * as dropcursor from 'prosemirror-dropcursor';
export * as gapcursor from 'prosemirror-gapcursor';
export * as tables from 'prosemirror-tables';
export { simpleDiffStringWithCursor } from 'lib0/diff';
export * as Y from 'yjs';
export * as yPm from 'y-prosemirror';
export * as awareness from 'y-protocols/awareness';
