// =============================================================================
// File: modules/audit/requests/words.js
// Purpose: What a request to the API was, in words. The server records the route
//          it served ('/v1/bus/topics/:topic/records'); this names it. A route
//          that is not here is shown by its method and path.
// Example: requestName({ method: 'POST', route: '/v1/chat/completions' }) -> 'Rozmowa z modelem'
// =============================================================================

import { I18n } from '/js/i18n.js';

const t = (key, vars) => I18n.t(`audit.requests.${key}`, vars);

/** `[method, route, name]`; an empty method fits every one, a route that ends with '/' stands for all under it. */
const NAMES = [
  ['', '/v1/chat/completions', 'chat'],
  ['', '/v1/messages/count_tokens', 'count_tokens'],
  ['', '/v1/messages', 'chat'],
  ['', '/v1/embeddings', 'embeddings'],
  ['', '/v1/rerank', 'rerank'],
  ['', '/v1/ranking', 'rerank'],
  ['', '/v1/infer', 'read_image'],
  ['', '/v1/depth', 'depth'],
  ['', '/v1/images/generations', 'make_image'],
  ['', '/v1/audio/speech', 'speak'],
  ['', '/v1/audio/speech/', 'speak'],
  ['', '/v1/audio/transcriptions', 'transcribe'],
  ['', '/v1/models', 'models'],
  ['', '/v1/flows/', 'flow'],
  ['', '/v1/callbacks/', 'callback'],
  ['POST', '/v1/bus/topics/:topic/records', 'bus_send'],
  ['GET', '/v1/bus/topics/:topic/records', 'bus_read'],
  ['', '/v1/bus/topics/:topic/commit', 'bus_done'],
  ['', '/v1/bus/topics/:topic/schemas/', 'bus_schemas'],
  ['', '/v1/bus/instances/:instance/schemas/', 'bus_schemas'],
  ['', '/v1/metrics/', 'metrics'],
  ['', '/v1/health', 'health'],
  ['', '/v1/ready', 'health'],
  ['', '/health', 'health'],
  ['', '/ready', 'health'],
  ['', '/openapi.json', 'docs'],
  ['', '/docs', 'docs'],
  ['', '/docs/', 'docs'],
  ['', '/api/sso/', 'sso'],
  ['', '/ws/', 'console'],
  ['', '/models/', 'model_files'],
  ['', '/ml-studio/', 'exports'],
  ['', '/project-studio/', 'exports'],
];

/** The route of a topic named with its TentaBus reads like the short one. */
const SHORT = '/v1/bus/topics/';
const LONG = '/v1/bus/instances/:instance/topics/';

function nameOf(method, route) {
  const served = String(route ?? '').replace(LONG, SHORT);
  const fits = (start) => (start.endsWith('/') ? served.startsWith(start) : served === start);
  return NAMES.find(([m, start]) => (!m || m === method) && fits(start))?.[2];
}

export function requestName({ method, route, path }) {
  const name = nameOf(method, route);
  return name ? t(`name.${name}`) : `${method} ${path}`;
}

/** The routes whose name has `text` in it, for the search: the server knows no names. */
export function routesNamed(text) {
  const wanted = String(text ?? '').trim().toLowerCase();
  if (!wanted) return [];
  return NAMES.filter(([, , name]) => t(`name.${name}`).toLowerCase().includes(wanted))
    .flatMap(([method, start]) => (start.startsWith(SHORT) ? [start, start.replace(SHORT, LONG)] : [start])
      .map((route) => ({ method: method || null, start: route })));
}

/** `[tone, word]` of how a request ended. */
export function outcome(status) {
  if (Number(status) < 400) return ['ok', t('ok')];
  if ([401, 403, 429].includes(Number(status))) return ['warn', t('refused')];
  return ['err', t('failed')];
}

/** Who sent it: the key they used, or the person signed in. */
export function sender({ who, keyName }, full = false) {
  if (!keyName) return who || t('nobody');
  if (!full) return keyName;
  return who ? t('key_of', { name: keyName, who }) : t('key', { name: keyName });
}

export function lasted(ms) {
  const n = Number(ms);
  if (n < 1000) return `${Math.round(n)} ms`;
  const number = (value, digits) => value.toLocaleString(I18n.getLanguage(), { maximumFractionDigits: digits });
  return n < 60_000 ? `${number(n / 1000, 1)} s` : `${number(n / 60_000, 1)} min`;
}

export const moment = (ms) => new Date(Number(ms)).toLocaleString(I18n.getLanguage(), {
  year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit',
});
