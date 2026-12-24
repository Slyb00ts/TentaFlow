// ===== File: modules/tables/api.js - the questions "Tabele i zapytania" asks the server =====
//
// The app works on one node. The node this page talks to says `elsewhere` and names
// it; from then on every request goes there (`targetNodeId`), the way the console
// reaches a bucket of another node.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';

/** Turning on and changing the memory start programs: an answer may take a while. */
const SLOW = 60_000;

export function createApi() {
  let node = '';
  const options = (timeoutMs) => ({ ...(node && { targetNodeId: node }), ...(timeoutMs && { timeoutMs }) });
  const ask = (name, fields = {}, timeoutMs = 0) => ApiBinary.action(`tables${name}Request`, fields, options(timeoutMs));

  return {
    ask,
    /** The status, from the node that has the tables. */
    async status() {
      let { status } = await ask('Status');
      if (status.state === 'elsewhere' && status.nodeId && status.nodeId !== node) {
        node = status.nodeId;
        ({ status } = await ask('Status'));
      }
      return status;
    },
    enable: (storeInstanceId) => ask('Enable', { storeInstanceId: storeInstanceId || null }, SLOW),
    disable: () => ask('Disable', {}, SLOW),
    collections: async () => (await ask('CollectionList')).collections,
    addCollection: async (about, schema = null) => (await ask('CollectionAdd', { schema, about })).collectionId,
    changeCollection: (collectionId, about) => ask('CollectionChange', { collectionId, about }),
    removeCollection: (collectionId) => ask('CollectionRemove', { collectionId }),
    access: async (collectionId) => (await ask('AccessList', { collectionId })).grants,
    give: (collectionId, subjectType, subjectId, level) => ask('AccessSet', { collectionId, subjectType, subjectId, level: level || null }),
    findWho: (text) => ask('WhoFind', { text }),
    tables: async (collectionId) => (await ask('TableList', { collectionId })).tables,
    table: async (collectionId, table) => (await ask('Table', { collectionId, table })).table,
    /** `{ runId, sql }`. */
    query: (ask_, csv = false) => ask('Query', { ask: ask_, csv }),
    part: async (runId) => (await ask('QueryPart', { runId })).part,
    stop: (runId) => ask('QueryStop', { runId }),
    saved: async () => (await ask('SavedList')).queries,
    save: async (query) => (await ask('SavedPut', { query })).queryId,
    forget: (queryId) => ask('SavedRemove', { queryId }),
    journal: (filters, after, limit) => ask('Journal', { filters, after: after || null, limit }),
    limits: async () => (await ask('Limits')).limits,
    setLimits: (limits) => ask('LimitsSet', { limits }, SLOW),
    copies: async () => (await ask('CopyList')).copies,
    copyNow: () => ask('Copy', {}, SLOW),
    restore: (copyId) => ask('Restore', { copyId }),
    takeNewer: (schema, table) => ask('TakeNewer', { schema, table }, SLOW),
    leaveNewer: () => ask('LeaveNewer'),
  };
}
