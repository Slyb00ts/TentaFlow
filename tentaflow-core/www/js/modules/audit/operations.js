// =============================================================================
// File: modules/audit/operations.js
// Purpose: Words for what the log keeps under a name of the program: a refused
//          operation of the protocol and an event nobody gave words of its own.
//          They are put together from the place, what was done and to what; a
//          name that says nothing of it is shown as it is.
// Example: operationName('ServiceListRequest') -> 'Serwisy: podgląd'
//          eventName('s3.bucket.create')       -> 'Magazyn danych: dodanie (bucket)'
// =============================================================================

import { I18n } from '/js/i18n.js';
import { aboutOperation } from '/js/lib/operations.js';

const t = (key, vars) => I18n.t(`audit.${key}`, vars);

export function operationName(request) {
  const { place, tried } = aboutOperation(request);
  const asked = String(request).replace(/Request$/, '');
  if (!place) return asked;
  const name = I18n.t(place);
  const verb = verbOf((asked.match(/[A-Z][a-z]+/g) ?? []).map((word) => word.toLowerCase()));
  const did = DONE.get(verb) ?? tried;
  return did ? t('done_in', { place: name, did: t(`did.${did}`) }) : name;
}

/** How the operations of a place begin, for events that begin differently. The first match wins. */
const BEGINS = [
  [/^user\./, 'Iam'],
  [/^skill\./, 'Skills'],
  [/^(document|collab)\./, 'Documents'],
  [/^(nas|tentanas)\./, 'TentaNas'],
  [/^tentavm\./, 'TentaVm'],
  [/^tentaquant\./, 'TentaQuant'],
  [/^recording\./, 'Camera'],
  [/^job\./, 'Scheduler'],
  [/^llm\./, 'Model'],
  [/^(compliance|privacy)\./, 'Governance'],
  // What an application asks the server for.
  [/^storage\.(?!migrate)/, 'Addon'],
  [/^(app|config|directory|event|file|http|image|ingest|lidar|net|oauth|policy|secret|sensor|sql|state|stt|tool|ui|vector|web_research|webrtc)\./, 'Addon'],
];

/** What was done, by the word that says it. */
const DID = {
  refuse: 'denied refused rejected reject exceeded deny',
  fail: 'failed error conflict blocked',
  test: 'test connection discover health verify check sudo',
  add: 'create created add added register adopt import imported install autocreate pair paired',
  remove: 'delete deleted remove removed purge purged clear cleared cleanup discard discarded uninstall dropped teardown',
  allow: 'approve approved authorized',
  grant: 'grant',
  revoke: 'revoke',
  start: 'start started deploy redeploy resume',
  stop: 'stop stopped cancel pause quiesce',
  open: 'open',
  close: 'close',
  export: 'export exported download',
  view: 'get list browse preview previewed search read',
  change: 'set update updated save settings rotate restore restored assign unassign changed change put reset migrate archive toggle toggled resize apply retry '
    + 'merge merged configure link unlink upsert pin quota enable disable submit withdraw resolve moved',
};
const DONE = new Map(Object.entries(DID).flatMap(([did, words]) => words.split(' ').map((word) => [word, did])));

/** The word that says what was done: the last of a name, or the one before it. The place stands first. */
const verbOf = (words) => words.slice(1).reverse().slice(0, 2).find((word) => DONE.has(word));

/** What it was done to, where the console has a word for it. */
const THINGS = new Set([
  'bridge', 'bucket', 'certificate', 'credential', 'file', 'group', 'instance', 'key', 'link', 'member', 'model', 'node',
  'policy', 'project', 'schema', 'session', 'share', 'topic', 'version', 'workspace',
]);

const pascal = (words) => words.map((word) => word.charAt(0).toUpperCase() + word.slice(1)).join('');

/** The name of an event; `''` when its place is not known. */
export function eventName(action) {
  const words = String(action).split(/[._]+/);
  const begins = BEGINS.find(([starts]) => starts.test(action))?.[1];
  const { place } = aboutOperation(begins ?? pascal(words));
  if (!place) return '';
  const name = I18n.t(place);
  const verb = verbOf(words);
  if (!verb) return name;
  const said = t('done_in', { place: name, did: t(`did.${DONE.get(verb)}`) });
  const thing = words.slice(1).reverse().find((word) => word !== verb && THINGS.has(word));
  return thing ? t('done_to', { said, thing: t(`thing.${thing}`) }) : said;
}
