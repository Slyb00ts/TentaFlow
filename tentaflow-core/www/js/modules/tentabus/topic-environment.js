// ===== File: modules/tentabus/topic-environment.js - a topic of another environment (Dev, Test, Prod) than this node =====
//
// A topic keeps the environment it was created in, and a node reads and writes
// only the topics of its own. The list still shows the others, so every place
// that shows or offers a topic says when this node cannot serve it. An
// environment that is not known is never guessed: nothing is claimed then.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { T } from '/js/modules/tentabus/format.js';

/** This node's environment as it is now, '' when it could not be read. */
export async function nodeEnvironment() {
  try {
    return String((await ApiBinary.one('environmentGetKindRequest'))?.kind || '');
  } catch {
    return '';
  }
}

const word = (environment) => T(`environment.${environment}`);

/** Both environments in words, `{ topic, node }`, when `topic` is not of this node's; `null` when it is, or when either is not known. */
export function otherEnvironment(topic, node) {
  const own = String(topic?.environment || '').toLowerCase();
  const here = String(node || '').toLowerCase();
  return own && here && own !== here ? { topic: word(own), node: word(here) } : null;
}
