// ===== File: modules/tentabus/node-label.js - how a node is named on every TentaBus screen =====
//
// A node is named by the label the server sends (the display name the app
// knows it by). A node without one has only its id, a 64-character hex string
// that does not belong on a screen: it is shown as its first 8 characters,
// and the full id goes into a `title` where the markup can carry one. A label
// that merely repeats the id counts as no label. Every card, table, sentence
// and toast reads its node names from here, so one node never has two names.
// Two nodes may carry the same label (two processes of one machine): every
// label seen is remembered, and a shared one gets the short id beside it, so
// one name never means two nodes.

/** Characters of an id shown when the node has no label. */
export const SHORT_ID_LENGTH = 8;

/** The first characters of a node id. */
export const shortNodeId = (id) => String(id ?? '').slice(0, SHORT_ID_LENGTH);

/** The label a node really has: not empty, not the id again. */
function realLabel(node) {
  const label = String(node?.label ?? '').trim();
  return label && label !== node?.nodeId ? label : '';
}

const known = new Map();
/** What a node without mesh calls itself. It is this node under another name, never a second one. */
const LOCAL_ALIAS = 'local';

/** Keeps the label a node was seen with: a list of nodes and the labels answers carry. */
export function rememberNodes(nodes) {
  for (const node of nodes || []) {
    const label = realLabel(node);
    if (node?.nodeId && node.nodeId !== LOCAL_ALIAS && label) known.set(node.nodeId, label);
  }
}

/** The name of a node object (`{ nodeId, label }`): its label (with the short id when another node has it too), else the short id. */
export function nodeLabel(node) {
  const id = node?.nodeId;
  const label = realLabel(node) || known.get(id) || '';
  if (!label) return shortNodeId(id);
  if (!id || id === LOCAL_ALIAS) return label;
  known.set(id, label);
  const shared = [...known].some(([other, name]) => other !== id && name === label);
  return shared ? `${label} (${shortNodeId(id)})` : label;
}

/** The name of a node without any part of its id, for a list whose details give the id: its label, or `''` when it has none. */
export const nodeNameOnly = (node) => realLabel(node) || known.get(node?.nodeId) || '';

/** The full id to show as a tooltip beside a node's name, or `''` when the name is a label (or no id is known). */
export const nodeTitle = (node) => (realLabel(node) ? '' : String(node?.nodeId ?? ''));

/**
 * `(id) => name` over a node list: the node's label, else the short id; an
 * id the list does not know is shortened the same way, and no id is `''`.
 */
export function nodeNamer(nodes) {
  rememberNodes(nodes);
  const byId = new Map((nodes || []).map((n) => [n.nodeId, n]));
  return (id) => (id ? nodeLabel(byId.get(id) || { nodeId: id }) : '');
}

/** `(id) => tooltip`: the full id of a node shown by its short id, `''` for a labelled one or no id. */
export function nodeTitler(nodes) {
  const byId = new Map((nodes || []).map((n) => [n.nodeId, n]));
  return (id) => (id ? nodeTitle(byId.get(id) || { nodeId: id }) : '');
}
