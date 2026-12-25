// =============================================================================
// File: modules/flows-builder/message-fields.js
// Description: The fields a block can really read at its place in the flow:
//       what the flow starts from, what the blocks before it did to the message
//       and, for a TentaBus topic, the fields of its messages. A field is a path
//       of names (`['payload', 'pacjent', 'wiek']`), written with dots in a form
//       field and as CEL in an expression.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';

// Blocks that hand the message on as they got it.
const PASS_ON = new Set(['condition', 'bus_publish', 'send_email', 'platform_switch', 'document_router']);
const SAMPLE_MESSAGES = 5;
const MAX_FIELDS = 200;
const MAX_DEPTH = 6;

/**
 * `{ shaper, entry }` of the block `nodeId`: the block whose output is the
 * message it receives, and the block the flow starts from (`null` when an add-on
 * block stands between: it answers with metadata of its own).
 */
export function messageOrigin(nodeId, nodes, edges) {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const before = (id) => byId.get(edges.find((edge) => edge.to_node === id && edge.kind !== 'loop_back')?.from_node);
  const seen = new Set([nodeId]);
  let shaper = null;
  let entry = null;
  for (let node = before(nodeId); node && !seen.has(node.id); node = before(node.id)) {
    seen.add(node.id);
    if (!shaper && !PASS_ON.has(node.type)) shaper = node;
    if (String(node.type).startsWith('addon.')) return { shaper, entry: null };
    entry = node;
  }
  return { shaper, entry };
}

const isBatch = (consume) => Number(consume.config?.batch_size ?? 1) > 1;

/** What a block read from an HL7 message, under the author's names; variables when the message itself goes on. */
function readFromMessage({ action = 'read', pass, fields = [], lists = [] } = {}) {
  if (action !== 'read') return [];
  const from = pass === 'message' ? 'vars' : 'payload';
  return [...fields, ...lists].filter(({ name }) => name).map(({ name }) => ({ path: [from, name], note: from === 'vars' ? 'variable' : '' }));
}

/** What a block read from a FHIR resource, under the author's names; variables when the resource itself goes on. */
function readFromResource({ action = 'check', pass, fields = [] } = {}) {
  if (action !== 'read') return [];
  const from = pass === 'resource' ? 'vars' : 'payload';
  return fields.filter(({ name }) => name).map(({ name }) => ({ path: [from, name], note: from === 'vars' ? 'variable' : '' }));
}

/**
 * The fields to suggest: `[{ path, note }]`, `note` being a
 * `flows_config.message_fields.note_*` suffix. `known` holds what the topic's
 * messages are known to carry (`knownFields`); `variables` the names of the
 * flow's declared variables. A service call that was picked from the description
 * of the service knows the fields of its answer, one document the names of its own,
 * a block that reads HL7 messages or FHIR resources the names of what it reads.
 */
export function messageFields({ shaper, entry }, known = null, variables = []) {
  if (!shaper) return [];
  const fields = [];
  if (shaper.type === 'bus_consume' && isBatch(shaper)) {
    fields.push({ path: ['payload'], note: 'batch' });
  } else {
    fields.push({ path: ['payload'], note: 'whole' });
    const inside = shaper.type === 'bus_consume' ? known?.paths ?? []
      : shaper.type === 'bus_transform' ? literalKeys(shaper.config?.expression).map((key) => [key])
        : shaper.type === 'combine' && shaper.config?.result === 'fields' ? (shaper.config.fields ?? []).filter(({ name }) => name).map(({ name }) => [name])
          : (shaper.config?.operation?.answer ?? []).map(({ name }) => name.split('.'));
    fields.push(...inside.map((path) => ({ path: ['payload', ...path], note: '' })));
    if (shaper.type === 'hl7_message') fields.push(...readFromMessage(shaper.config));
    if (shaper.type === 'fhir_resource') fields.push(...readFromResource(shaper.config));
  }
  if (entry?.type === 'bus_consume') {
    if (isBatch(entry)) {
      fields.push({ path: ['meta', 'bus_batch_count'], note: 'batch_count' });
    } else {
      fields.push({ path: ['meta', 'bus_key'], note: 'key' });
      fields.push(...(known?.headers ?? []).map((name) => ({ path: ['meta', 'bus_headers', name], note: 'header' })));
    }
    fields.push({ path: ['meta', 'bus_topic'], note: 'topic' });
  }
  fields.push(...variables.map((name) => ({ path: ['vars', name], note: 'variable' })));
  return fields;
}

/** A path as an expression writes it: `payload['kod-badania'][0].opis`. */
export function celPath(path) {
  return path.map((part, index) => {
    if (index === 0) return part;
    if (/^\d+$/.test(part)) return `[${part}]`;
    if (/^[A-Za-z_]\w*$/.test(part)) return `.${part}`;
    return `['${part.replace(/[\\']/g, '\\$&')}']`;
  }).join('');
}

/** The keys an expression such as `{'kod': payload.kod}` gives the new message. */
export function literalKeys(expression) {
  const text = String(expression ?? '').trim();
  if (text[0] !== '{') return [];
  const keys = [];
  let depth = 0;
  let keyNext = false;
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i];
    if (c === "'" || c === '"') {
      let end = i + 1;
      while (end < text.length && text[end] !== c) end += text[end] === '\\' ? 2 : 1;
      if (depth === 1 && keyNext && /^\s*:/.test(text.slice(end + 1))) keys.push(text.slice(i + 1, end));
      keyNext = false;
      i = end;
    } else if ('{[('.includes(c)) {
      depth += 1;
      keyNext = depth === 1;
    } else if ('}])'.includes(c)) {
      depth -= 1;
    } else if (c === ',' && depth === 1) {
      keyNext = true;
    } else if (/\S/.test(c)) {
      keyNext = false;
    }
  }
  return keys;
}

const isObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

/** Every field of a JSON message, objects and lists included; a list shows its first element. */
export function jsonPaths(value, prefix = []) {
  if (prefix.length >= MAX_DEPTH) return [];
  const entries = isObject(value) ? Object.entries(value) : isObject(value?.[0]) ? [['0', value[0]]] : [];
  return entries.flatMap(([key, inner]) => {
    const path = [...prefix, key];
    return [...(Array.isArray(value) ? [] : [path]), ...jsonPaths(inner, path)];
  });
}

/** The same for a JSON Schema: its properties, through `allOf`-like branches and local `$ref`s. */
export function schemaPaths(root) {
  const walk = (node, prefix, depth) => {
    if (!isObject(node) || depth > MAX_DEPTH * 2 || prefix.length >= MAX_DEPTH) return [];
    const ref = typeof node.$ref === 'string' && node.$ref.startsWith('#/')
      ? node.$ref.slice(2).split('/').reduce((at, part) => at?.[part.replace(/~1/g, '/').replace(/~0/g, '~')], root) : null;
    return [
      ...Object.entries(isObject(node.properties) ? node.properties : {})
        .flatMap(([key, inner]) => [[...prefix, key], ...walk(inner, [...prefix, key], depth + 1)]),
      ...walk(ref, prefix, depth + 1),
      ...['allOf', 'anyOf', 'oneOf'].flatMap((key) => (Array.isArray(node[key]) ? node[key] : []))
        .flatMap((branch) => walk(branch, prefix, depth + 1)),
      ...(prefix.length ? walk(node.items, [...prefix, '0'], depth + 1) : []),
    ];
  };
  return walk(root, [], 0);
}

function uniquePaths(paths) {
  return [...new Map(paths.map((path) => [JSON.stringify(path), path])).values()].slice(0, MAX_FIELDS);
}

// What each topic's messages are known to carry, by instance and topic, for as
// long as the console stays open: a second visit to the block asks nothing.
const topics = new Map();

function topicOf(consume) {
  const instanceId = String(consume?.config?.instance_id || '');
  const topic = String(consume?.config?.topic || '');
  return instanceId && topic ? { instanceId, topic, key: `${instanceId}|${topic}` } : null;
}

/** `{ paths, headers, read }` known so far, or `null`; `read` = messages were looked at. */
export function knownFields(consume) {
  return topics.get(topicOf(consume)?.key) ?? null;
}

async function busReply(kind, request) {
  const body = await ApiBinary.action(kind, request);
  return body.payload?.[kind.slice('bus'.length).replace(/Request$/, 'Response')] ?? {};
}

function remember(key, paths, headers, read) {
  const before = topics.get(key);
  const known = {
    paths: uniquePaths([...(before?.paths ?? []), ...paths]),
    headers: [...new Set([...(before?.headers ?? []), ...headers])],
    read: read || Boolean(before?.read),
  };
  topics.set(key, known);
  return known;
}

/** Learns the fields from the pattern the topic checks its messages with, when it has one in JSON. */
export async function loadPatternFields(consume) {
  const at = topicOf(consume);
  if (!at || topics.has(at.key)) return;
  const { topic } = await busReply('busTopicDetailRequest', { instanceId: at.instanceId, name: at.topic });
  let paths = [];
  if (topic?.schemaId) {
    const { schemaText } = await busReply('busSchemaGetRequest', { instanceId: at.instanceId, subject: topic.schemaId });
    try {
      paths = schemaPaths(JSON.parse(schemaText));
    } catch {
      // An Avro, Protobuf or XSD pattern: the messages themselves still tell.
    }
  }
  remember(at.key, paths, [], false);
}

/**
 * Learns the fields from the newest messages of the topic. The server writes the
 * read to its audit log, so it only happens when the author asks. Answers how
 * many messages there were and how many were JSON objects or lists.
 */
export async function readMessageFields(consume) {
  const at = topicOf(consume);
  if (!at) return { messages: 0, readable: 0 };
  const { partitions = [] } = await busReply('busTopicDetailRequest', { instanceId: at.instanceId, name: at.topic });
  const filled = partitions
    .map((p) => ({ partition: Number(p.partition), from: Number(p.earliestOffset) || 0, next: Number(p.highWatermark) || 0 }))
    .filter((p) => p.next > p.from)
    .sort((a, b) => (b.next - b.from) - (a.next - a.from))[0];
  if (!filled) return { messages: 0, readable: 0 };
  const { result } = await busReply('busMessagesBrowseRequest', {
    instanceId: at.instanceId,
    topic: at.topic,
    partition: filled.partition,
    fromOffsets: [{ partition: filled.partition, offset: Math.max(filled.from, filled.next - SAMPLE_MESSAGES) }],
    limit: SAMPLE_MESSAGES,
  });
  const records = result?.records ?? [];
  const paths = [];
  let readable = 0;
  for (const record of records) {
    try {
      const value = JSON.parse(new TextDecoder().decode(new Uint8Array(record.payloadPreview)));
      if (value === null || typeof value !== 'object') continue;
      readable += 1;
      paths.push(...jsonPaths(value));
    } catch {
      // Not JSON, or cut by the preview limit: another message may be whole.
    }
  }
  const headers = records.flatMap((record) => (record.headers ?? []).map((h) => h.key)).filter((name) => !name.startsWith('tf.'));
  remember(at.key, paths, headers, true);
  return { messages: records.length, readable };
}
