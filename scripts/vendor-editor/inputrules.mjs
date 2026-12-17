// =============================================================================
// File: scripts/vendor-editor/inputrules.mjs
// Purpose: The part of prosemirror-inputrules the editor uses. The package's
//          ready-made typography rules are left out of the bundle on purpose:
//          `emDash` carries U+2014, a character this repository bans.
// =============================================================================
export {
  InputRule,
  inputRules,
  textblockTypeInputRule,
  undoInputRule,
  wrappingInputRule,
} from 'prosemirror-inputrules';
